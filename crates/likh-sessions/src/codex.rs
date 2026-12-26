//! A Codex app-server Likh starts on demand (`codex app-server`, JSON-RPC over
//! stdio). It serves three things:
//!
//! - metadata and history reads of standalone Codex threads,
//! - turns on threads this server started itself ("owned"), which it can
//!   steer and interrupt by turn id,
//! - the MCP tool proxy (`mcpServer/tool/call`) that reaches T3 through the
//!   T3 MCP server the user connected in Codex with Codex's own OAuth sign-in.
//!
//! Nothing runs while idle: one reader thread blocks on the server's stdout and
//! only wakes when the server writes. Streaming deltas are opted out of at
//! initialize so a long owned turn doesn't flood the pipe.

use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

pub const CALL_TIMEOUT: Duration = Duration::from_secs(20);

type Parked = Mutex<Vec<Server>>;

/// A Live call can end while a user-approved standalone Codex job is
/// running. Hold just that app-server until completion or the next call.
/// The server reader releases it on the final turn event, without polling.
#[derive(Clone, Default)]
pub struct Jobs(Arc<Parked>);
impl Jobs {
    pub(crate) fn park(&self, server: Server) {
        let mut servers = self.0.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut state = server.shared.lock().unwrap_or_else(|e| e.into_inner());
            if !server.owned.iter().any(|id| state.active.contains_key(id)) {
                return;
            }
            state.parked = Some(Arc::downgrade(&self.0));
        }
        servers.push(server);
    }
    pub(crate) fn take(&self) -> Option<Server> {
        let mut servers = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let server = servers.pop()?;
        server.shared.lock().unwrap_or_else(|e| e.into_inner()).parked = None;
        Some(server)
    }
    pub fn running(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

#[derive(Default)]
struct Shared {
    /// threadId -> active turn id, from turn/started and turn/completed.
    active: HashMap<String, String>,
    completed: HashMap<String, String>,
    parked: Option<Weak<Parked>>,
}

pub struct Server {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    responses: Receiver<Value>,
    shared: Arc<Mutex<Shared>>,
    next_id: u64,
    /// Threads this server started; only these take turns, steers and interrupts.
    owned: HashSet<String>,
    /// An ephemeral, turn-less thread used only as the MCP proxy's context.
    proxy_thread: Option<String>,
}

impl Server {
    pub fn start(program: &Path) -> Result<Server, String> {
        let mut command = Command::new(program);
        command.arg("app-server").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        crate::proc::no_window(&mut command);
        let mut child = command.spawn().map_err(|e| format!("Could not start the Codex app-server: {e}"))?;
        let stdin = child.stdin.take().ok_or("The Codex app-server has no input pipe.")?;
        let stdout = child.stdout.take().ok_or("The Codex app-server has no output pipe.")?;
        let stdin = Arc::new(Mutex::new(stdin));
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (tx, rx) = channel();
        {
            let stdin = Arc::clone(&stdin);
            let shared = Arc::clone(&shared);
            std::thread::spawn(move || read_loop(BufReader::new(stdout), &tx, &stdin, &shared));
        }
        let mut server =
            Server { child, stdin, responses: rx, shared, next_id: 1, owned: HashSet::new(), proxy_thread: None };
        server.call(
            "initialize",
            json!({
                "clientInfo": { "name": "likh", "title": "Likh", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": {
                    "experimentalApi": true,
                    "optOutNotificationMethods": [
                        "item/agentMessage/delta", "item/plan/delta", "item/reasoning/summaryTextDelta",
                        "item/reasoning/textDelta", "item/commandExecution/outputDelta",
                        "item/fileChange/outputDelta", "command/exec/outputDelta", "process/outputDelta",
                        "thread/sample/textDelta", "turn/diff/updated"
                    ]
                }
            }),
            CALL_TIMEOUT,
        )?;
        server.notify("initialized", json!({}))?;
        Ok(server)
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn write(&mut self, message: &Value) -> Result<(), String> {
        let mut line = message.to_string();
        line.push('\n');
        let mut stdin = self.stdin.lock().map_err(|_| "The Codex app-server pipe is unusable.".to_string())?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|e| format!("The Codex app-server stopped listening: {e}"))
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.write(&json!({ "method": method, "params": params }))
    }

    pub fn call(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&json!({ "id": id, "method": method, "params": params }))?;
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.responses.recv_timeout(left) {
                Ok(message) if message.get("id").and_then(Value::as_u64) == Some(id) => {
                    if let Some(error) = message.get("error") {
                        let text = error.get("message").and_then(Value::as_str).unwrap_or("unknown error");
                        return Err(format!("Codex refused {method}: {}", crate::util::clip(text, 400)));
                    }
                    return Ok(message.get("result").cloned().unwrap_or(Value::Null));
                }
                // A late answer to an earlier call that timed out.
                Ok(_) => continue,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!("Codex did not answer {method} within {}s.", timeout.as_secs()));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("The Codex app-server exited.".into());
                }
            }
        }
    }

    pub fn is_owned(&self, thread_id: &str) -> bool {
        self.owned.contains(thread_id)
    }

    pub fn own(&mut self, thread_id: &str) {
        self.owned.insert(thread_id.to_string());
    }

    pub fn any_owned_turn_running(&self) -> bool {
        self.shared.lock().map(|s| self.owned.iter().any(|t| s.active.contains_key(t))).unwrap_or(false)
    }

    pub fn mark_active(&self, thread_id: &str, turn_id: &str) {
        if let Ok(mut s) = self.shared.lock()
            && s.completed.get(thread_id).is_none_or(|done| done != turn_id)
        {
            s.active.insert(thread_id.to_string(), turn_id.to_string());
        }
    }

    /// A turn-less, ephemeral, read-only thread that only gives
    /// `mcpServer/tool/call` and `mcpServerStatus/list` a context.
    pub fn proxy_thread(&mut self) -> Result<String, String> {
        if let Some(id) = &self.proxy_thread {
            return Ok(id.clone());
        }
        let result = self.call(
            "thread/start",
            json!({
                "ephemeral": true,
                "cwd": std::env::temp_dir(),
                "sandbox": "read-only",
                "approvalPolicy": "never",
                "serviceName": "likh-sessions-proxy"
            }),
            CALL_TIMEOUT,
        )?;
        let id = result
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .ok_or("Codex started the proxy thread without an id.")?
            .to_string();
        self.proxy_thread = Some(id.clone());
        Ok(id)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_loop(
    reader: impl BufRead,
    responses: &Sender<Value>,
    stdin: &Arc<Mutex<ChildStdin>>,
    shared: &Arc<Mutex<Shared>>,
) {
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        match (method, id) {
            (None, Some(_)) => {
                if responses.send(message).is_err() {
                    break;
                }
            }
            (Some(method), Some(id)) => {
                // Codex asks the client to approve commands, answer questions
                // and the like. Likh has no one to ask here, so it declines.
                let answer = json!({
                    "id": id,
                    "error": { "code": -32601, "message": format!("Likh does not handle {method} here.") }
                });
                if let Ok(mut pipe) = stdin.lock() {
                    let _ = writeln!(pipe, "{answer}");
                    let _ = pipe.flush();
                }
            }
            (Some(method), None) => note(method, &message, shared),
            (None, None) => {}
        }
    }
    if let Ok(mut state) = shared.lock() {
        state.active.clear();
    }
    release_finished(shared);
}

fn release_finished(shared: &Arc<Mutex<Shared>>) {
    // Never lock the pool while holding the notification-state lock.
    let owner = shared.lock().ok().and_then(|s| s.parked.as_ref()?.upgrade());
    if let Some(pool) = owner {
        pool.lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|s| !Arc::ptr_eq(&s.shared, shared) || s.any_owned_turn_running());
    }
}

fn note(method: &str, message: &Value, shared: &Arc<Mutex<Shared>>) {
    let params = message.get("params").unwrap_or(&Value::Null);
    let thread = params.get("threadId").and_then(Value::as_str);
    let turn = params.pointer("/turn/id").and_then(Value::as_str);
    let (Some(thread), Some(turn)) = (thread, turn) else {
        return;
    };
    let Ok(mut s) = shared.lock() else { return };
    match method {
        "turn/started" => {
            s.active.insert(thread.to_string(), turn.to_string());
        }
        "turn/completed" => {
            s.completed.insert(thread.to_string(), turn.to_string());
            if s.active.get(thread).is_some_and(|t| t == turn) {
                s.active.remove(thread);
            }
            drop(s);
            release_finished(shared);
        }
        _ => {}
    }
}
