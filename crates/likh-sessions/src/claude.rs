//! Standalone Claude Code sessions through the `claude` CLI's supported
//! commands: `claude agents --json` (metadata), `claude --bg` (start or
//! continue a background session) and `claude stop` (background only).
//!
//! An interactive terminal session can't take a message from outside: Likh
//! never types into a terminal. T3-managed Claude threads belong to T3.

use crate::util::{self, one_line, quote};
use crate::{Inner, Plan};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);

fn claude(inner: &Inner, args: &[String], cwd: Option<&Path>) -> Result<String, String> {
    let program = inner.programs.claude.clone().ok_or("Claude Code isn't installed on this computer.")?;
    let argv: Vec<OsString> = args.iter().map(OsString::from).collect();
    let out = crate::proc::run(&program, &argv, None, cwd, TIMEOUT)?;
    if !out.ok() {
        return Err(format!("claude: {}", out.complaint()));
    }
    Ok(out.stdout)
}

fn agents(inner: &Inner, all: bool, cwd: Option<&Path>) -> Result<Vec<Value>, String> {
    let mut args = vec!["agents".to_string(), "--json".to_string()];
    if all {
        args.push("--all".into());
    }
    if let Some(cwd) = cwd {
        args.push(format!("--cwd={}", cwd.display()));
    }
    let text = claude(inner, &args, None)?;
    let list: Value = serde_json::from_str(text.trim())
        .map_err(|_| "claude agents printed something other than JSON.".to_string())?;
    Ok(list.as_array().cloned().unwrap_or_default())
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn sessions(inner: &mut Inner, args: &Value) -> Result<String, String> {
    let map = util::obj(args, &["cwd", "all"])?;
    let cwd = util::opt_dir(map, "cwd")?;
    let all = util::opt_bool(map, "all")?.unwrap_or(false);
    let list = agents(inner, all, cwd.as_deref())?;
    let rows: Vec<Value> = list
        .iter()
        .take(40)
        .map(|a| {
            json!({
                "sessionId": str_of(a, "sessionId"),
                "name": one_line(str_of(a, "name"), 80),
                "kind": str_of(a, "kind"),
                "status": str_of(a, "status"),
                "cwd": str_of(a, "cwd"),
                "startedAt": a.get("startedAt"),
            })
        })
        .collect();
    Ok(json!({ "claudeSessions": rows, "total": list.len() }).to_string())
}

/// `claude --bg [--name=..] [--resume <id>] -- <prompt>`: the `--` ends option
/// parsing, so a prompt that starts with `-` stays a prompt.
pub(crate) fn bg_argv(name: Option<&str>, resume: Option<&str>, prompt: &str) -> Vec<String> {
    let mut argv = vec!["--bg".to_string()];
    if let Some(name) = name {
        argv.push(format!("--name={name}"));
    }
    if let Some(id) = resume {
        argv.push("--resume".into());
        argv.push(id.to_string());
    }
    argv.push("--".into());
    argv.push(prompt.to_string());
    argv
}

pub fn plan_start(_inner: &mut Inner, args: &Value) -> Result<Plan, String> {
    let map = util::obj(args, &["cwd", "prompt", "name"])?;
    let cwd = util::dir(map, "cwd")?;
    let prompt = util::text(map, "prompt", util::PROMPT_MAX)?;
    let name = util::line(map, "name", 60)?;
    Ok(Plan {
        text: format!(
            "Start a background Claude Code session{} in {} with your usual Claude Code permissions: {}",
            name.as_deref().map(|n| format!(" \"{n}\"")).unwrap_or_default(),
            cwd.display(),
            quote(&prompt)
        ),
        fingerprint: String::new(),
        resolved: json!({ "cwd": cwd, "prompt": prompt, "name": name }),
    })
}

pub fn run_start(inner: &mut Inner, resolved: &Value) -> Result<String, String> {
    let cwd = resolved["cwd"].as_str().map(Path::new);
    let argv = bg_argv(resolved["name"].as_str(), None, resolved["prompt"].as_str().unwrap_or_default());
    let out = claude(inner, &argv, cwd)?;
    Ok(json!({ "started": true, "claude": one_line(&out, 300) }).to_string())
}

pub fn plan_resume(inner: &mut Inner, args: &Value) -> Result<Plan, String> {
    let map = util::obj(args, &["sessionId", "cwd", "prompt"])?;
    let session = util::id(map, "sessionId")?;
    let cwd = util::dir(map, "cwd")?;
    let prompt = util::text(map, "prompt", util::PROMPT_MAX)?;
    let active = agents(inner, false, None)?;
    if let Some(a) = active.iter().find(|a| str_of(a, "sessionId") == session) {
        return Err(format!(
            "Claude Code session {session} is open right now ({} {}). Likh doesn't type into a running session; message it where it runs.",
            str_of(a, "kind"),
            str_of(a, "status")
        ));
    }
    Ok(Plan {
        text: format!(
            "Continue the stopped Claude Code session {session} from {} in the background with: {}",
            cwd.display(),
            quote(&prompt)
        ),
        fingerprint: "inactive".into(),
        resolved: json!({ "sessionId": session, "cwd": cwd, "prompt": prompt }),
    })
}

pub fn run_resume(inner: &mut Inner, resolved: &Value) -> Result<String, String> {
    let argv = bg_argv(None, resolved["sessionId"].as_str(), resolved["prompt"].as_str().unwrap_or_default());
    let out = claude(inner, &argv, resolved["cwd"].as_str().map(Path::new))?;
    Ok(json!({ "resumed": resolved["sessionId"], "claude": one_line(&out, 300) }).to_string())
}

pub fn plan_stop(inner: &mut Inner, args: &Value) -> Result<Plan, String> {
    let map = util::obj(args, &["sessionId"])?;
    let session = util::id(map, "sessionId")?;
    let active = agents(inner, false, None)?;
    let Some(found) = active.iter().find(|a| str_of(a, "sessionId") == session) else {
        return Err(format!("Claude Code session {session} isn't running."));
    };
    if str_of(found, "kind") != "background" {
        return Err(format!(
            "Claude Code session {session} is an {} session in a terminal; Likh only stops background sessions.",
            str_of(found, "kind")
        ));
    }
    Ok(Plan {
        text: format!(
            "Stop the background Claude Code session \"{}\" ({session}, {}). Its conversation is kept.",
            one_line(str_of(found, "name"), 80),
            str_of(found, "status")
        ),
        fingerprint: format!("{:?}|{}", found.get("pid"), str_of(found, "kind")),
        resolved: json!({ "sessionId": session }),
    })
}

pub fn run_stop(inner: &mut Inner, resolved: &Value) -> Result<String, String> {
    let session = resolved["sessionId"].as_str().unwrap_or_default().to_string();
    let out = claude(inner, &["stop".to_string(), session.clone()], None)?;
    Ok(json!({ "stopped": session, "claude": one_line(&out, 200) }).to_string())
}
