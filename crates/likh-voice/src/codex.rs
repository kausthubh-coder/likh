//! The installed Codex: finding it, starting `codex app-server` locked down to
//! the tools likh supplies, and JSON-RPC over its stdio.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// Variables that would make Codex use a paid key or a different server
/// instead of the user's ChatGPT sign-in.
const SCRUBBED_ENV: &[&str] = &[
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "OPENAI_BASE_URL",
    "OPENAI_ORG_ID",
    "OPENAI_ORGANIZATION",
    "OPENAI_PROJECT_ID",
    "CODEX_THREAD_ID",
    "CODEX_INTERNAL_ORIGINATOR_OVERRIDE",
];

/// Features that give the model reach beyond the supplied tools. Each is
/// switched off when this Codex has it (Codex refuses unknown feature names).
const SWITCHED_OFF: &[&str] = &[
    "apps",
    "shell_tool",
    "unified_exec",
    "plugins",
    "hooks",
    "plugin_hooks",
    "multi_agent",
    "multi_agent_v2",
    "memories",
    "computer_use",
    "browser_use",
    "browser_use_external",
    "in_app_browser",
    "js_repl",
    "web_search_request",
    "web_search_cached",
    "standalone_web_search",
    "apply_patch_freeform",
    "image_generation",
    "view_image",
    "skill_mcp_dependency_install",
];

/// Windows: start console programs without a console window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The Codex binary: `LIKH_CODEX`, then PATH, then where installers put it.
/// Apps started from the Dock or Explorer often get a short PATH, hence the list.
pub(crate) fn find() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("LIKH_CODEX").filter(|path| !path.is_empty()) {
        let path = PathBuf::from(path);
        return if path.is_file() {
            Ok(path)
        } else {
            Err(format!("LIKH_CODEX points at nothing: {}", path.display()))
        };
    }
    likh_cli::codex().ok_or_else(|| "Install Codex and sign in with ChatGPT to use Live.".to_owned())
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// A Codex child with a clean environment, no window and an empty folder.
fn command(codex: &Path, workdir: &Path) -> Command {
    let mut command = Command::new(codex);
    command.current_dir(workdir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for name in SCRUBBED_ENV {
        command.env_remove(name);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        // Its own process group: a Ctrl+C in the app's terminal is the app's to handle.
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
}

/// The `-c` overrides that leave the thread nothing but likh's tools: every
/// MCP server off, every reach-out feature off, no web search, no AGENTS.md.
pub(crate) fn lockdown_flags(
    codex: &Path,
    workdir: &Path,
    cancelled: &mut dyn FnMut() -> bool,
) -> Result<Vec<String>, String> {
    let mut flags = Vec::new();
    for name in mcp_server_names()? {
        flags.extend(["-c".into(), format!("mcp_servers.{name}.enabled=false")]);
    }
    let available = feature_names(codex, workdir, cancelled)?;
    for feature in SWITCHED_OFF.iter().filter(|feature| available.iter().any(|name| name == *feature)) {
        flags.extend(["-c".into(), format!("features.{feature}=false")]);
    }
    for setting in ["web_search=\"disabled\"", "project_doc_max_bytes=0", "model_reasoning_effort=\"low\""] {
        flags.extend(["-c".into(), setting.into()]);
    }
    Ok(flags)
}

/// MCP servers in the user's Codex config, so each can be switched off.
fn mcp_server_names() -> Result<Vec<String>, String> {
    let codex_home = std::env::var_os("CODEX_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(".codex")));
    let Some(config) = codex_home.map(|home| home.join("config.toml")) else { return Ok(Vec::new()) };
    let Ok(text) = std::fs::read_to_string(&config) else { return Ok(Vec::new()) };
    mcp_names_in(&text)
}

pub(crate) fn mcp_names_in(config: &str) -> Result<Vec<String>, String> {
    let table: toml::Table = config
        .parse()
        .map_err(|_| "Codex's config.toml doesn't parse, so Live can't check its MCP servers.".to_string())?;
    let Some(servers) = table.get("mcp_servers").and_then(toml::Value::as_table) else { return Ok(Vec::new()) };
    let mut names = Vec::new();
    for name in servers.keys() {
        // A name that needs quoting can't be switched off with -c, and an MCP
        // server left on would hand the model tools likh never approved.
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err(format!(
                "Codex has an MCP server named \"{name}\" that Live can't switch off. Rename it in Codex's config.toml."
            ));
        }
        names.push(name.clone());
    }
    Ok(names)
}

/// This binary's features, asked once: the same file always has the same ones.
fn feature_names(codex: &Path, workdir: &Path, cancelled: &mut dyn FnMut() -> bool) -> Result<Vec<String>, String> {
    type Binary = (PathBuf, std::time::SystemTime, u64);
    static KNOWN: std::sync::Mutex<Option<(Binary, Vec<String>)>> = std::sync::Mutex::new(None);
    let binary: Option<Binary> =
        std::fs::metadata(codex).ok().and_then(|m| Some((codex.to_path_buf(), m.modified().ok()?, m.len())));
    if let Ok(known) = KNOWN.lock()
        && let Some((of, names)) = known.as_ref()
        && binary.as_ref() == Some(of)
    {
        return Ok(names.clone());
    }
    let names = list_features(codex, workdir, cancelled)?;
    if let (Some(binary), Ok(mut known)) = (binary, KNOWN.lock()) {
        *known = Some((binary, names.clone()));
    }
    Ok(names)
}

/// `codex features list`: one feature per line, its name first.
fn list_features(codex: &Path, workdir: &Path, cancelled: &mut dyn FnMut() -> bool) -> Result<Vec<String>, String> {
    let mut child = command(codex, workdir)
        .args(["features", "list"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Codex didn't start: {}", error.kind()))?;
    let mut stdout = child.stdout.take().ok_or("Codex gave no output.")?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let deadline = Instant::now() + Duration::from_secs(8);
    let status = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break Some(status);
        }
        if cancelled() || Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    let text = reader.join().unwrap_or_default();
    match status {
        Some(status) if status.success() => {
            Ok(text.lines().filter_map(|line| line.split_whitespace().next()).map(str::to_owned).collect())
        }
        Some(_) => Err("Codex didn't run. Update Codex and try again.".into()),
        None => Err("Codex took too long to answer.".into()),
    }
}

/// A line from the app-server, or the end of its output.
pub(crate) enum FromCodex {
    Message(Value),
    Gone,
}

/// The running app-server: its stdin, and request ids we hand out.
pub(crate) struct AppServer {
    child: Child,
    stdin: Option<ChildStdin>,
    next_id: i64,
}

impl AppServer {
    /// Starts `codex app-server` on stdio. Its stdout lines arrive in `inbox`;
    /// stderr is read and dropped, since it can carry
    /// account details and likh never logs it.
    pub(crate) fn spawn(
        codex: &Path,
        workdir: &Path,
        flags: &[String],
        inbox: Sender<FromCodex>,
    ) -> Result<AppServer, String> {
        let mut child = command(codex, workdir)
            .args(["app-server", "--listen", "stdio://"])
            .args(flags)
            .spawn()
            .map_err(|error| format!("Codex didn't start: {}", error.kind()))?;
        let stdout = child.stdout.take().ok_or("Codex gave no output.")?;
        let stderr = child.stderr.take().ok_or("Codex gave no output.")?;
        let stdin = child.stdin.take();
        std::thread::Builder::new()
            .name("likh-voice-rpc".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                    if inbox.send(FromCodex::Message(message)).is_err() {
                        return;
                    }
                }
                let _ = inbox.send(FromCodex::Gone);
            })
            .map_err(|error| format!("Live couldn't start a thread: {error}"))?;
        std::thread::Builder::new()
            .name("likh-voice-stderr".into())
            .spawn(move || {
                let _ = std::io::copy(&mut BufReader::new(stderr), &mut std::io::sink());
            })
            .map_err(|error| format!("Live couldn't start a thread: {error}"))?;
        Ok(AppServer { child, stdin, next_id: 1 })
    }

    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Sends a request and returns its id, to match the response.
    pub(crate) fn request(&mut self, method: &str, params: Value) -> Result<i64, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({ "id": id, "method": method, "params": params }))?;
        Ok(id)
    }

    pub(crate) fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.send(&json!({ "method": method, "params": params }))
    }

    /// Answers a request from Codex, echoing its id whatever type it is.
    pub(crate) fn respond(&mut self, id: &Value, result: Value) -> Result<(), String> {
        self.send(&json!({ "id": id, "result": result }))
    }

    pub(crate) fn refuse(&mut self, id: &Value, message: &str) -> Result<(), String> {
        self.send(&json!({ "id": id, "error": { "code": -32601, "message": message } }))
    }

    fn send(&mut self, message: &Value) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("Codex has stopped.")?;
        let mut line = message.to_string();
        line.push('\n');
        stdin.write_all(line.as_bytes()).and_then(|()| stdin.flush()).map_err(|_| "Codex has stopped.".to_string())
    }

    /// Closes stdin so Codex exits by itself, waits up to `grace`, then kills it.
    pub(crate) fn shut_down(mut self, grace: Duration) {
        self.stdin = None;
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The time after ChatGPT's "try again at", such as `Dec 26th, 2026 5:38 PM`:
/// a date's characters only, so nothing else in the message can ride along.
fn allowance_back(message: &str) -> Option<String> {
    const MARK: &str = "try again at ";
    let start = message.to_ascii_lowercase().find(MARK)? + MARK.len();
    let when: String = message
        .get(start..)?
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | ',' | ':'))
        .take(40)
        .collect();
    let when = when.trim();
    (when.chars().any(|c| c.is_ascii_digit()) && when.len() >= 4).then(|| when.to_string())
}

/// Codex's error text, made safe to show: no URLs, nothing token-shaped, short.
/// Running out of the plan's allowance gets its own plain sentence, with the
/// time ChatGPT says it comes back when it gives one.
pub(crate) fn readable(message: &str) -> String {
    let lower = message.to_lowercase();
    let has_code = |code: &str| lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| word == code);
    if ["rate limit", "rate_limit", "usage limit", "usage_limit", "too many requests", "quota"]
        .iter()
        .any(|sign| lower.contains(sign))
        || has_code("429")
    {
        return match allowance_back(message) {
            Some(when) => format!("ChatGPT's allowance is used up. Live is back {when}."),
            None => "ChatGPT's voice allowance is used up for now. Try Live again later.".into(),
        };
    }
    if lower.contains("unauthorized")
        || lower.contains("not logged in")
        || lower.contains("codex login")
        || has_code("401")
    {
        return "Codex isn't signed in. Run `codex login` with your ChatGPT account.".into();
    }
    let mut words = Vec::new();
    let mut skip_next = false;
    for word in message.split_whitespace() {
        if skip_next {
            skip_next = false;
            continue;
        }
        let lower = word.to_lowercase();
        if lower.starts_with("bearer") || lower.starts_with("authorization") {
            skip_next = true;
            continue;
        }
        let longest_run =
            word.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).map(str::len).max().unwrap_or(0);
        if word.contains("://") || lower.starts_with("eyj") || lower.starts_with("sk-") || longest_run >= 24 {
            continue;
        }
        words.push(word);
    }
    let mut text: String = words.join(" ").chars().filter(|c| !c.is_control()).take(200).collect();
    if text.is_empty() {
        text = "Codex reported an error.".into();
    }
    text
}
