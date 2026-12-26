//! Finding this computer's T3 server.

use crate::error::{Result, T3Error};
use crate::valid::Origin;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// T3's data folder: `T3CODE_HOME`, else `~/.t3` (both systems).
pub fn t3_home() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("T3CODE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home));
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    Some(PathBuf::from(home).join(".t3"))
}

/// The loopback address of the T3 server running on this computer, from the
/// state file the server writes at startup (`userdata/server-runtime.json`,
/// the same one `t3 thread` and `t3 mcp url` read). Only its `origin` is
/// read; the file holds no secret. Refuses a non-loopback origin: this is
/// the local connection.
pub fn local_origin(t3_home: &Path) -> Result<Origin> {
    let path = t3_home.join("userdata").join("server-runtime.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|_| T3Error::NotRunning("T3 Code isn't running on this computer".into()))?;
    let v: Value =
        serde_json::from_str(&text).map_err(|_| T3Error::NotRunning("T3's runtime state is unreadable".into()))?;
    let origin = Origin::parse(v["origin"].as_str().unwrap_or(""))?;
    if !origin.is_loopback() {
        return Err(T3Error::NotRunning(format!("T3 here listens on {origin}, not on this computer's loopback")));
    }
    Ok(origin)
}

/// Asks the `t3` command (`t3 mcp url`) for its MCP address. Use this when
/// the server runs with another data folder. No console window on Windows.
pub fn origin_from_cli(t3: &Path) -> Result<Origin> {
    let mut command = Command::new(t3);
    command.args(["mcp", "url"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    no_window(&mut command);
    let mut child = command.spawn().map_err(|e| T3Error::NotRunning(format!("couldn't run t3 ({e})")))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(T3Error::NotRunning("t3 mcp url didn't answer".into()));
            }
        }
    }
    let output = child.wait_with_output().map_err(|e| T3Error::NotRunning(format!("t3 mcp url failed ({e})")))?;
    if !output.status.success() {
        return Err(T3Error::NotRunning("t3 mcp url found no running server".into()));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    // It prints a note line first when the address is loopback-only.
    let url = stdout
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("http://") || l.starts_with("https://"))
        .ok_or_else(|| T3Error::NotRunning("t3 mcp url printed no address".into()))?;
    Origin::parse(url)
}

#[cfg(windows)]
fn no_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_window(_command: &mut Command) {}
