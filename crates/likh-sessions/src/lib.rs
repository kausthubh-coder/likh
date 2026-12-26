//! Likh's tools for coding sessions: T3 Code threads (the owner of record
//! whatever provider runs them), standalone Codex sessions and standalone
//! Claude Code sessions.
//!
//! The live voice session registers [`Sessions::tools`] as Codex dynamic
//! tools. For each call the parent first asks [`Sessions::approval`]: `None`
//! means a read that can run now; `Some(text)` is the exact card to show the
//! person, naming the target and the prompt. Only after they approve does it
//! call [`Sessions::execute`] with the same name and arguments. Execute
//! refuses a write that wasn't approved, whose approval is older than two
//! minutes, or whose target changed since (a new run, a newly asked question,
//! a regrouped thread): the person approved what they saw, nothing else.
//!
//! Every action is typed and bounded. There is no shell and no free-form
//! command: each tool maps to one supported CLI subcommand, app-server method
//! or T3 MCP tool, with arguments validated in `util`.

mod claude;
mod codex;
mod codex_tools;
pub mod connection;
mod locate;
mod proc;
mod t3;
mod util;

pub use codex::Jobs;
pub use locate::Programs;

use serde_json::{Value, json};
use std::cell::RefCell;
use std::time::{Duration, Instant};

const APPROVAL_TTL: Duration = Duration::from_secs(120);
const MAX_PENDING: usize = 16;

/// One planned write: what the person sees, the state it was planned against,
/// and the exact values execute will use.
pub(crate) struct Plan {
    pub text: String,
    pub fingerprint: String,
    pub resolved: Value,
}

struct Pending {
    key: String,
    fingerprint: String,
    resolved: Value,
    at: Instant,
}

pub(crate) struct Inner {
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub programs: Programs,
    codex: Option<codex::Server>,
    jobs: Option<Jobs>,
    pub t3_proxy: Option<String>,
    native: Option<connection::Route>,
    pending: Vec<Pending>,
}

impl Inner {
    fn check_live(&self) -> Result<(), String> {
        if self.cancelled.load(std::sync::atomic::Ordering::Acquire) { Err("Live stopped.".into()) } else { Ok(()) }
    }
    /// The app-server, started on first use and restarted if it died. A
    /// restart forgets which threads Likh owns, so those become read-only.
    pub fn codex(&mut self) -> Result<&mut codex::Server, String> {
        if self.codex.is_none() {
            self.codex = self.jobs.as_ref().and_then(Jobs::take);
        }
        if self.codex.as_mut().is_some_and(|s| !s.alive()) {
            self.codex = None;
            self.t3_proxy = None;
        }
        if self.codex.is_none() {
            let program = self.programs.codex.clone().ok_or("Codex isn't installed on this computer.")?;
            self.codex = Some(codex::Server::start(&program)?);
        }
        self.codex.as_mut().ok_or_else(|| "The Codex app-server isn't running.".to_string())
    }
}

type ReadFn = fn(&mut Inner, &Value) -> Result<String, String>;
type PlanFn = fn(&mut Inner, &Value) -> Result<Plan, String>;
type RunFn = fn(&mut Inner, &Value) -> Result<String, String>;

enum Kind {
    Read(ReadFn),
    Write(PlanFn, RunFn),
}

struct Tool {
    name: &'static str,
    description: &'static str,
    schema: fn() -> Value,
    kind: Kind,
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

const THREAD_ID: &str = "T3 thread id, from t3_threads.";

fn registry() -> Vec<Tool> {
    vec![
        Tool {
            name: "t3_status",
            description: "Check how Likh reaches T3 Code on this computer: the native T3 connection, local CLI or Codex MCP. Call this when a T3 tool says something is missing.",
            schema: || object(json!({}), &[]),
            kind: Kind::Read(t3::status),
        },
        Tool {
            name: "t3_projects",
            description: "List T3 Code projects on this computer (id, title, folder). Connect T3 from Live settings.",
            schema: || object(json!({}), &[]),
            kind: Kind::Read(t3::projects),
        },
        Tool {
            name: "t3_threads",
            description: "List T3 threads, newest first: status (\"needs input\" when one waits on the person), group, model and link. Name a project by id or a folder inside it, or set allProjects.",
            schema: || {
                object(
                    json!({
                        "project": { "type": "string", "description": "Project id, or an absolute folder inside the project." },
                        "allProjects": { "type": "boolean", "description": "Every project at once. Connect T3 from Live settings." },
                        "status": { "type": "string", "enum": t3_statuses() },
                        "query": { "type": "string", "description": "Words in the title." },
                        "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                    }),
                    &[],
                )
            },
            kind: Kind::Read(t3::threads),
        },
        Tool {
            name: "t3_thread_read",
            description: "Read one T3 thread: its state, running run id, open questions, and its last few messages (clipped). Use it to explain a thread; don't read more messages than you need.",
            schema: || {
                object(
                    json!({
                        "threadId": { "type": "string", "description": THREAD_ID },
                        "messages": { "type": "integer", "minimum": 1, "maximum": 10, "description": "How many latest messages. Default 4." }
                    }),
                    &["threadId"],
                )
            },
            kind: Kind::Read(t3::read),
        },
        Tool {
            name: "t3_thread_start",
            description: "Create a T3 thread. Omit prompt and give a title for an idle native thread. With a prompt it starts work. Needs approval.",
            schema: || {
                object(
                    json!({
                        "project": { "type": "string", "description": "Project id, or an absolute folder inside the project." },
                        "prompt": { "type": "string", "description": "The first message, word for word." },
                        "title": { "type": "string" },
                        "provider": { "type": "string", "description": "Provider instance id, with model." },
                        "model": { "type": "string", "description": "Model slug, with provider." },
                        "options": { "type": "object", "description": "Model options, such as {\"reasoningEffort\": \"high\"}.", "additionalProperties": { "type": ["string", "boolean", "number"] } },
                        "worktreeBase": { "type": "string", "description": "Run in a new git worktree from this ref." },
                        "branch": { "type": "string", "description": "Branch for the new worktree." }
                    }),
                    &["project"],
                )
            },
            kind: Kind::Write(t3::plan_start, t3::run_start),
        },
        Tool {
            name: "t3_thread_send",
            description: "Message a T3 thread. mode queue: a new turn after anything running (never interrupts). steer: into the running turn, read between tool calls. answer: answers the one question the thread waits on. Pass runId as you last saw it so a changed thread is caught. Needs approval.",
            schema: || {
                object(
                    json!({
                        "threadId": { "type": "string", "description": THREAD_ID },
                        "message": { "type": "string" },
                        "mode": { "type": "string", "enum": ["queue", "steer", "answer"] },
                        "runId": { "type": "string", "description": "The running run id you saw in t3_thread_read." }
                    }),
                    &["threadId", "message", "mode"],
                )
            },
            kind: Kind::Write(t3::plan_send, t3::run_send),
        },
        Tool {
            name: "t3_thread_configure",
            description: "Switch a T3 thread's provider, model and options. Needs approval.",
            schema: || {
                object(
                    json!({
                        "threadId": { "type": "string", "description": THREAD_ID },
                        "provider": { "type": "string" },
                        "model": { "type": "string" },
                        "options": { "type": "object", "additionalProperties": { "type": ["string", "boolean", "number"] } }
                    }),
                    &["threadId", "provider", "model"],
                )
            },
            kind: Kind::Write(t3::plan_configure, t3::run_configure),
        },
        Tool {
            name: "t3_thread_group",
            description: "Put T3 threads in a group, or take them out. Reuse a group by its id and name from t3_threads, or give just a name (and a Lucide icon) for a new one. A thread in another group needs move: true. Needs approval; reports each member as T3 shows it afterwards, with the previous groups for undo.",
            schema: || {
                object(
                    json!({
                        "threadIds": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 10 },
                        "action": { "type": "string", "enum": ["group", "ungroup"] },
                        "group": { "type": "object", "properties": {
                            "id": { "type": "string" },
                            "name": { "type": "string" },
                            "icon": { "type": "object", "properties": {
                                "name": { "type": "string", "description": "A lucide.dev icon name." },
                                "color": { "type": "string", "enum": group_colors() }
                            }, "required": ["name"] }
                        }, "required": ["name"] },
                        "move": { "type": "boolean", "description": "Take threads out of another group first." }
                    }),
                    &["threadIds", "action"],
                )
            },
            kind: Kind::Write(t3::plan_group, t3::run_group),
        },
        Tool {
            name: "t3_thread_interrupt",
            description: "Stop a T3 thread's running turn. Pass the runId you saw. Needs approval. Ending Live or muting never does this.",
            schema: || {
                object(
                    json!({
                        "threadId": { "type": "string", "description": THREAD_ID },
                        "runId": { "type": "string" },
                        "reason": { "type": "string" }
                    }),
                    &["threadId"],
                )
            },
            kind: Kind::Write(t3::plan_interrupt, t3::run_interrupt),
        },
        Tool {
            name: "t3_thread_organize",
            description: "Pin, snooze, settle, archive or mark a T3 thread unread (and the reverse). Needs approval.",
            schema: || {
                object(
                    json!({
                        "threadId": { "type": "string", "description": THREAD_ID },
                        "action": { "type": "string", "enum": ["pin", "unpin", "snooze", "unsnooze", "settle", "unsettle", "archive", "unarchive", "mark_unread"] },
                        "snoozedUntil": { "type": "string", "description": "ISO time, for snooze." }
                    }),
                    &["threadId", "action"],
                )
            },
            kind: Kind::Write(t3::plan_organize, t3::run_organize),
        },
        Tool {
            name: "codex_threads",
            description: "List standalone Codex sessions (not T3's), newest first, with whether Likh started them.",
            schema: || {
                object(
                    json!({
                        "cwd": { "type": "string", "description": "Only sessions in this absolute folder." },
                        "query": { "type": "string" },
                        "limit": { "type": "integer", "minimum": 1, "maximum": 30 }
                    }),
                    &[],
                )
            },
            kind: Kind::Read(codex_tools::threads),
        },
        Tool {
            name: "codex_thread_read",
            description: "Read a standalone Codex session: status, running turn id, last few messages (clipped).",
            schema: || {
                object(
                    json!({
                        "threadId": { "type": "string" },
                        "messages": { "type": "integer", "minimum": 1, "maximum": 10 }
                    }),
                    &["threadId"],
                )
            },
            kind: Kind::Read(codex_tools::read),
        },
        Tool {
            name: "codex_start",
            description: "Start a new Codex session that Likh owns, in a folder, with a first prompt. It can edit files in that folder without asking. Needs approval.",
            schema: || {
                object(
                    json!({
                        "cwd": { "type": "string", "description": "Absolute folder." },
                        "prompt": { "type": "string" },
                        "model": { "type": "string" }
                    }),
                    &["cwd", "prompt"],
                )
            },
            kind: Kind::Write(codex_tools::plan_start, codex_tools::run_start),
        },
        Tool {
            name: "codex_send",
            description: "Message a Codex session Likh started. mode start: a new turn when idle. steer: into the running turn (pass the turnId you saw). Needs approval.",
            schema: || {
                object(
                    json!({
                        "threadId": { "type": "string" },
                        "message": { "type": "string" },
                        "mode": { "type": "string", "enum": ["start", "steer"] },
                        "turnId": { "type": "string" }
                    }),
                    &["threadId", "message", "mode"],
                )
            },
            kind: Kind::Write(codex_tools::plan_send, codex_tools::run_send),
        },
        Tool {
            name: "codex_interrupt",
            description: "Interrupt the running turn of a Codex session Likh started. Needs approval.",
            schema: || {
                object(
                    json!({
                        "threadId": { "type": "string" },
                        "turnId": { "type": "string" }
                    }),
                    &["threadId"],
                )
            },
            kind: Kind::Write(codex_tools::plan_interrupt, codex_tools::run_interrupt),
        },
        Tool {
            name: "claude_sessions",
            description: "List running Claude Code sessions (interactive and background) with status and folder. all: also finished background ones.",
            schema: || {
                object(
                    json!({
                        "cwd": { "type": "string", "description": "Only sessions started under this absolute folder." },
                        "all": { "type": "boolean" }
                    }),
                    &[],
                )
            },
            kind: Kind::Read(claude::sessions),
        },
        Tool {
            name: "claude_start",
            description: "Start a background Claude Code session in a folder with a prompt. Needs approval.",
            schema: || {
                object(
                    json!({
                        "cwd": { "type": "string", "description": "Absolute folder." },
                        "prompt": { "type": "string" },
                        "name": { "type": "string" }
                    }),
                    &["cwd", "prompt"],
                )
            },
            kind: Kind::Write(claude::plan_start, claude::run_start),
        },
        Tool {
            name: "claude_resume",
            description: "Continue a Claude Code session that is not running, in the background, with a new prompt. A running session can't be messaged from Likh. Needs approval.",
            schema: || {
                object(
                    json!({
                        "sessionId": { "type": "string" },
                        "cwd": { "type": "string", "description": "The session's absolute folder." },
                        "prompt": { "type": "string" }
                    }),
                    &["sessionId", "cwd", "prompt"],
                )
            },
            kind: Kind::Write(claude::plan_resume, claude::run_resume),
        },
        Tool {
            name: "claude_stop",
            description: "Stop a background Claude Code session. Its conversation is kept. Interactive terminal sessions are left alone. Needs approval.",
            schema: || object(json!({ "sessionId": { "type": "string" } }), &["sessionId"]),
            kind: Kind::Write(claude::plan_stop, claude::run_stop),
        },
    ]
}

fn t3_statuses() -> Value {
    json!([
        "idle",
        "preparing",
        "queued",
        "starting",
        "running",
        "waiting",
        "completed",
        "interrupted",
        "failed",
        "cancelled",
        "rolled_back"
    ])
}

fn group_colors() -> Value {
    json!([
        "gray", "red", "orange", "amber", "yellow", "lime", "green", "emerald", "teal", "cyan", "sky", "blue",
        "indigo", "violet", "purple", "fuchsia", "pink", "rose"
    ])
}

fn find(name: &str) -> Result<Tool, String> {
    registry().into_iter().find(|t| t.name == name).ok_or_else(|| format!("No tool named {name}."))
}

fn key(name: &str, args: &Value) -> String {
    // serde_json's map is ordered by key, so this is canonical.
    format!("{name}\n{args}")
}

/// Likh's session tools. Keep one per live session on one worker thread; it
/// starts a Codex app-server only when a Codex or T3-MCP tool first needs it.
pub struct Sessions {
    inner: RefCell<Inner>,
}

impl Drop for Sessions {
    fn drop(&mut self) {
        let inner = self.inner.get_mut();
        if let (Some(pool), Some(server)) = (&inner.jobs, inner.codex.take()) {
            pool.park(server);
        }
    }
}

impl Default for Sessions {
    fn default() -> Self {
        Self::new()
    }
}

impl Sessions {
    pub fn new() -> Self {
        Self::with_programs(Programs::detect())
    }

    pub fn with_programs(programs: Programs) -> Self {
        Sessions {
            inner: RefCell::new(Inner {
                cancelled: Default::default(),
                programs,
                codex: None,
                jobs: None,
                t3_proxy: None,
                native: None,
                pending: Vec::new(),
            }),
        }
    }

    pub fn with_jobs(mut self, pool: Jobs) -> Self {
        self.inner.get_mut().jobs = Some(pool);
        self
    }

    pub fn with_cancellation(mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.inner.get_mut().cancelled = flag;
        self
    }

    /// Keep the route fixed for this call. A read-only grant must never
    /// fall back to a more privileged CLI when the server refuses it.
    pub fn with_t3(mut self, route: connection::Route) -> Self {
        self.inner.get_mut().native = Some(route);
        self
    }

    /// Codex dynamic tool specs: `{type: "function", name, description, inputSchema}`.
    pub fn tools() -> Vec<Value> {
        registry()
            .into_iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "inputSchema": (t.schema)(),
                })
            })
            .collect()
    }

    /// `Ok(None)`: a read, run it. `Ok(Some(text))`: show this to the person
    /// and call `execute` with the same arguments only if they approve.
    pub fn approval(&self, name: &str, args: &Value) -> Result<Option<String>, String> {
        let tool = find(name)?;
        let Kind::Write(plan, _) = tool.kind else {
            return Ok(None);
        };
        let mut inner = self.inner.borrow_mut();
        inner.check_live()?;
        if name.starts_with("t3_")
            && let Some(route) = &mut inner.native
        {
            route.allow_write()?;
        }
        let planned = plan(&mut inner, args)?;
        let key = key(name, args);
        inner.pending.retain(|p| p.key != key && p.at.elapsed() < APPROVAL_TTL);
        if inner.pending.len() >= MAX_PENDING {
            inner.pending.remove(0);
        }
        inner.pending.push(Pending {
            key,
            fingerprint: planned.fingerprint,
            resolved: planned.resolved,
            at: Instant::now(),
        });
        Ok(Some(planned.text))
    }

    pub fn execute(&mut self, name: &str, args: &Value) -> Result<Vec<Value>, String> {
        let tool = find(name)?;
        let inner = self.inner.get_mut();
        inner.check_live()?;
        let text = match tool.kind {
            Kind::Read(read) => read(inner, args)?,
            Kind::Write(plan, run) => {
                let key = key(name, args);
                let index = inner
                    .pending
                    .iter()
                    .position(|p| p.key == key)
                    .ok_or("This needs the person's approval first: call approval and show its text.")?;
                let pending = inner.pending.remove(index);
                if pending.at.elapsed() >= APPROVAL_TTL {
                    return Err("That approval is more than two minutes old. Ask again.".into());
                }
                let fresh = plan(inner, args).map_err(|e| format!("Not done: {e}"))?;
                if fresh.fingerprint != pending.fingerprint {
                    return Err(format!("Not done: the target changed after it was approved. Now: {}", fresh.text));
                }
                inner.check_live()?;
                run(inner, &pending.resolved)?
            }
        };
        Ok(util::reply(text))
    }

    /// Forget pending approvals and cached routes. The Codex app-server stays
    /// up while a turn Likh started is still running, since stopping it would
    /// end that turn; otherwise it shuts down here.
    pub fn reset(&mut self) {
        let inner = self.inner.get_mut();
        inner.pending.clear();
        inner.t3_proxy = None;
        if let Some(route) = &mut inner.native {
            route.reset();
        }
        if inner.codex.as_ref().is_none_or(|s| !s.any_owned_turn_running()) {
            inner.codex = None;
        }
    }

    /// Whether this instance started a Codex app-server that is still up (for
    /// the parent's idle-cost checks).
    pub fn codex_running(&self) -> bool {
        self.inner.borrow().codex.is_some()
    }
}

#[cfg(test)]
mod tests;
