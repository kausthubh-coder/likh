//! Find the installed `t3`, `codex` and `claude` programs on macOS and Windows,
//! including the places their installers use when PATH doesn't name them
//! (a GUI app started at login rarely sees the shell's PATH).

use std::path::{Path, PathBuf};

/// Where each backend lives. `Sessions::new()` detects these; tests and the
/// parent app can pass their own.
#[derive(Clone, Debug, Default)]
pub struct Programs {
    pub t3: Option<PathBuf>,
    pub codex: Option<PathBuf>,
    pub claude: Option<PathBuf>,
    /// The name of the Codex MCP server that reaches this machine's T3 (see
    /// `t3::proxy`). `None` means: find it, and prove it is this machine.
    pub t3_mcp_server: Option<String>,
}

impl Programs {
    pub fn detect() -> Self {
        let home = home_dir();
        Programs {
            t3: from_env("LIKH_T3_CLI").or_else(|| find_t3(home.as_deref())).or_else(likh_cli::t3_desktop),
            codex: from_env("LIKH_CODEX_CLI").or_else(likh_cli::codex),
            claude: from_env("LIKH_CLAUDE_CLI").or_else(|| find_claude(home.as_deref())).or_else(likh_cli::claude_npm),
            t3_mcp_server: std::env::var("LIKH_T3_MCP_SERVER").ok().filter(|s| crate::util::is_id(s)),
        }
    }
}

fn from_env(key: &str) -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os(key)?);
    (path.is_absolute() && path.is_file()).then_some(path)
}

fn home_dir() -> Option<PathBuf> {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(key).map(PathBuf::from).filter(|p| p.is_absolute())
}

fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

fn on_path(file: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(file))
        .find(|candidate| candidate.is_file())
}

/// T3's own installer keeps each version at `<T3 home>/runtime/versions/<v>/t3[.exe]`
/// with an `.install-complete` marker, and puts a launcher on PATH (a shell
/// script on macOS, `t3.cmd` on Windows). We run the real executable, never
/// the `.cmd`, because user text must not pass through cmd.exe.
fn find_t3(home: Option<&Path>) -> Option<PathBuf> {
    // T3's desktop app puts its launcher in ~/.local/bin, which a GUI launch's PATH leaves out.
    if let Some(found) = likh_cli::find(&exe("t3")) {
        return Some(found);
    }
    let t3_home = std::env::var_os("T3CODE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| h.join(".t3")))?;
    newest_runtime(&t3_home.join("runtime").join("versions"), &exe("t3"))
}

pub(crate) fn newest_runtime(versions: &Path, file: &str) -> Option<PathBuf> {
    let mut best: Option<(Vec<u64>, PathBuf)> = None;
    for entry in std::fs::read_dir(versions).ok()?.flatten() {
        let dir = entry.path();
        let program = dir.join(file);
        let complete = dir.join(".install-complete").is_file() || dir.join(".install-complete.json").is_file();
        if !complete || !program.is_file() {
            continue;
        }
        let key = version_key(&entry.file_name().to_string_lossy());
        if best.as_ref().is_none_or(|(k, _)| key > *k) {
            best = Some((key, program));
        }
    }
    best.map(|(_, p)| p)
}

/// `0.1.17-nightly.20261217.6347` -> `[0, 1, 17, 20261217, 6347]`.
pub(crate) fn version_key(name: &str) -> Vec<u64> {
    name.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect()
}

/// Claude Code's native installer uses `~/.local/bin/claude[.exe]` on both systems.
fn find_claude(home: Option<&Path>) -> Option<PathBuf> {
    if let Some(found) = on_path(&exe("claude")) {
        return Some(found);
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(home) = home {
        candidates.push(home.join(".local").join("bin").join(exe("claude")));
        candidates.push(home.join(".claude").join("local").join(exe("claude")));
    }
    if !cfg!(windows) {
        candidates.push("/opt/homebrew/bin/claude".into());
        candidates.push("/usr/local/bin/claude".into());
    }
    candidates.into_iter().find(|p| p.is_file())
}
