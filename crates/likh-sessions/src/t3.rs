//! T3 Code: the owner of its threads, whatever provider runs them.
//!
//! Two supported routes, never T3's database or its session secrets:
//!
//! - **The local `t3` CLI** (`t3 thread list|show|start|send|configure`). It
//!   mints its own short-lived MCP session against the running server, so it
//!   needs no sign-in from Likh. Prompts go over stdin (`-`), never argv.
//! - **T3's MCP server through Codex** (`mcpServer/tool/call` on the
//!   app-server). The user connects T3 in Codex once (`codex mcp add` with the
//!   URL from `t3 mcp url`, then `codex mcp login`); Codex runs T3's OAuth and
//!   keeps the credential in its own store. This is the only route to
//!   project-wide listing, group, steer, interrupt and organize: the CLI's own
//!   bearer is not MCP authorization and has no such subcommands.

use crate::util::{self, clip, one_line, quote};
use crate::{Inner, Plan};
use serde_json::{Map, Value, json};
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

const READ_TIMEOUT: Duration = Duration::from_secs(20);
const WRITE_TIMEOUT: Duration = Duration::from_secs(45);
const STATUSES: &[&str] = &[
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
    "rolled_back",
];
const GROUP_COLORS: &[&str] = &[
    "gray", "red", "orange", "amber", "yellow", "lime", "green", "emerald", "teal", "cyan", "sky", "blue", "indigo",
    "violet", "purple", "fuchsia", "pink", "rose",
];
const ORGANIZE: &[&str] =
    &["pin", "unpin", "snooze", "unsnooze", "settle", "unsettle", "archive", "unarchive", "mark_unread"];

// ---------- the CLI ----------

fn cli_path(inner: &Inner) -> Option<PathBuf> {
    if inner.native.is_some() {
        return None;
    }
    inner.programs.t3.clone()
}

fn cli(inner: &Inner, args: &[String], stdin: Option<&str>, timeout: Duration) -> Result<String, String> {
    inner.check_live()?;
    let program = cli_path(inner).ok_or("The t3 command isn't installed on this computer.")?;
    let argv: Vec<OsString> = args.iter().map(OsString::from).collect();
    let out = crate::proc::run(&program, &argv, stdin, None, timeout)?;
    if !out.ok() {
        return Err(format!("t3: {}", out.complaint()));
    }
    Ok(out.stdout)
}

fn cli_json(inner: &Inner, args: &[String], stdin: Option<&str>, timeout: Duration) -> Result<Value, String> {
    let text = cli(inner, args, stdin, timeout)?;
    serde_json::from_str(text.trim()).map_err(|_| "t3 printed something other than JSON.".to_string())
}

fn s(v: &str) -> String {
    v.to_string()
}

// ---------- the MCP route through Codex ----------

/// Find the Codex MCP server that is *this machine's* T3. A Codex config can
/// also hold another machine's T3 (a laptop's), and a write there would hit
/// the wrong thread, so the server must prove its identity: its
/// `t3_environment_read` label has to match what the local `t3` reports, or
/// the user names the server in `LIKH_T3_MCP_SERVER`.
fn proxy_server(inner: &mut Inner) -> Result<String, String> {
    if let Some(route) = &mut inner.native {
        route.client()?;
        return Ok("local T3".into());
    }
    if let Some(name) = &inner.t3_proxy {
        return Ok(name.clone());
    }
    if inner.programs.codex.is_none() {
        return Err(no_proxy("Codex isn't installed on this computer"));
    }
    let explicit = inner.programs.t3_mcp_server.clone();
    let local_label = match cli(inner, &[s("environment"), s("name")], None, READ_TIMEOUT) {
        Ok(text) => Some(environment_label(&text)),
        Err(_) => None,
    };
    // Listing needs no thread; the proxy thread is made only for a tool call.
    let server = inner.codex()?;
    let mut candidates: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..5 {
        let mut params = json!({ "detail": "toolsAndAuthOnly" });
        if let Some(c) = &cursor {
            params["cursor"] = json!(c);
        }
        let page = server.call("mcpServerStatus/list", params, crate::codex::CALL_TIMEOUT)?;
        for entry in page.get("data").and_then(Value::as_array).into_iter().flatten() {
            let has_t3 = entry.get("tools").and_then(Value::as_object).is_some_and(|tools| {
                tools.iter().any(|(key, tool)| {
                    key.ends_with("t3_thread_group")
                        || tool.get("name").and_then(Value::as_str) == Some("t3_thread_group")
                })
            });
            if has_t3 && let Some(name) = entry.get("name").and_then(Value::as_str) {
                candidates.push(name.to_string());
            }
        }
        cursor = page.get("nextCursor").and_then(Value::as_str).map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    if let Some(name) = explicit {
        if !candidates.contains(&name) {
            return Err(no_proxy(&format!("Codex has no connected MCP server named {name} with T3's tools")));
        }
        inner.t3_proxy = Some(name.clone());
        return Ok(name);
    }
    if candidates.is_empty() {
        return Err(no_proxy("Codex has no connected T3 MCP server"));
    }
    let Some(local_label) = local_label else {
        return Err(no_proxy(
            "the local t3 command can't say which machine this is, so Likh can't tell this machine's T3 from another's; set LIKH_T3_MCP_SERVER",
        ));
    };
    let mut matches = Vec::new();
    for name in candidates {
        let identity = call_tool(inner, &name, "t3_environment_read", json!({}));
        if identity
            .ok()
            .and_then(|v| v.get("label").and_then(Value::as_str).map(str::to_string))
            .is_some_and(|label| label == local_label)
        {
            matches.push(name);
        }
    }
    match matches.as_slice() {
        [one] => {
            inner.t3_proxy = Some(one.clone());
            Ok(one.clone())
        }
        [] => Err(no_proxy("none of Codex's T3 MCP servers is this machine's T3")),
        _ => Err(no_proxy("several of Codex's MCP servers claim to be this machine's T3; set LIKH_T3_MCP_SERVER")),
    }
}

/// `t3 environment name` prints `Sam’s Mac mini (the machine name)` when
/// the name was never changed.
pub(crate) fn environment_label(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    line.strip_suffix("(the machine name)").map(str::trim).unwrap_or(line).to_string()
}

fn no_proxy(why: &str) -> String {
    format!(
        "This needs T3's MCP tools, and {why}. To connect: run `t3 mcp url`, then `codex mcp add t3 --url <that url>` and `codex mcp login t3`; Codex keeps the sign-in."
    )
}

fn call_tool(inner: &mut Inner, server_name: &str, tool: &str, arguments: Value) -> Result<Value, String> {
    let server = inner.codex()?;
    let thread = server.proxy_thread()?;
    inner.check_live()?;
    let result = inner.codex()?.call(
        "mcpServer/tool/call",
        json!({ "server": server_name, "threadId": thread, "tool": tool, "arguments": arguments }),
        Duration::from_secs(30),
    )?;
    let text = result
        .get("content")
        .and_then(Value::as_array)
        .and_then(|c| c.iter().find_map(|i| i.get("text").and_then(Value::as_str)))
        .unwrap_or("")
        .to_string();
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return Err(format!("T3 refused {tool}: {}", clip(&text, 400)));
    }
    if let Some(structured) = result.get("structuredContent").filter(|v| !v.is_null()) {
        return Ok(structured.clone());
    }
    Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

fn proxy(inner: &mut Inner, tool: &str, arguments: Value) -> Result<Value, String> {
    inner.check_live()?;
    if let Some(route) = &mut inner.native {
        return route.client()?.voice_request(tool, arguments).map_err(|err| err.to_string());
    }
    let name = proxy_server(inner)?;
    call_tool(inner, &name, tool, arguments)
}

// ---------- reading state ----------

/// A thread's state as `t3_thread_read` reports it (the CLI's `show` prints
/// the same object).
fn thread_state(inner: &mut Inner, thread_id: &str) -> Result<Value, String> {
    if cli_path(inner).is_some() {
        let shown = cli_json(
            inner,
            &[s("thread"), s("show"), s(thread_id), s("--messages=0"), s("--json")],
            None,
            READ_TIMEOUT,
        )?;
        return Ok(shown.get("thread").cloned().unwrap_or(Value::Null));
    }
    let read = proxy(inner, "t3_thread_read", json!({ "threadId": thread_id, "limit": 1, "runLimit": 1 }))?;
    Ok(read.get("thread").cloned().unwrap_or(Value::Null))
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn pending_of(thread: &Value) -> u64 {
    thread.get("pendingRequestCount").and_then(Value::as_u64).unwrap_or(0)
}

fn title_of(thread: &Value) -> String {
    one_line(str_of(thread, "title"), 80)
}

/// The project's threads, newest first, as T3 lists them.
fn project_threads(inner: &mut Inner, project: &str) -> Result<Vec<Value>, String> {
    if cli_path(inner).is_some() {
        let list = cli_json(
            inner,
            &[s("thread"), s("list"), format!("--project={project}"), s("--json")],
            None,
            READ_TIMEOUT,
        )?;
        return Ok(list.as_array().cloned().unwrap_or_default());
    }
    if !util::is_id(project) {
        return Err("Without the t3 command, name the project by its id (see t3_projects).".into());
    }
    let mut out = Vec::new();
    let mut cursor = 0u64;
    for _ in 0..5 {
        let page = proxy(inner, "t3_thread_list", json!({ "projectId": project, "limit": 100, "cursor": cursor }))?;
        out.extend(page.get("threads").and_then(Value::as_array).cloned().unwrap_or_default());
        match page.get("nextCursor").and_then(Value::as_u64) {
            Some(next) => cursor = next,
            None => break,
        }
    }
    Ok(out)
}

fn group_of(inner: &mut Inner, project_id: &str, thread_id: &str) -> Result<Option<Value>, String> {
    let threads = project_threads(inner, project_id)?;
    Ok(threads
        .iter()
        .find(|t| str_of(t, "threadId") == thread_id)
        .and_then(|t| t.get("group"))
        .filter(|g| g.get("id").and_then(Value::as_str).is_some())
        .cloned())
}

fn row(t: &Value) -> Value {
    let status = if t.get("waitingForInput").and_then(Value::as_bool) == Some(true) {
        "needs input".to_string()
    } else {
        str_of(t, "status").to_string()
    };
    json!({
        "threadId": str_of(t, "threadId"),
        "title": title_of(t),
        "status": status,
        "group": t.get("group").and_then(|g| g.get("name")).cloned().unwrap_or(Value::Null),
        "model": format!("{}/{}", str_of(t, "providerInstanceId"), str_of(t, "model")),
        "projectId": str_of(t, "projectId"),
        "updatedAt": str_of(t, "updatedAt"),
        "pinned": t.get("pinned").cloned().unwrap_or(Value::Null),
        "link": str_of(t, "link"),
    })
}

// ---------- read tools ----------

pub fn status(inner: &mut Inner, args: &Value) -> Result<String, String> {
    util::obj(args, &[])?;
    if let Some(route) = &mut inner.native {
        let client = route.client()?;
        let env = client.environment().map_err(|err| err.to_string())?;
        return Ok(json!({"native":true,"connected":true,"environment":env.label,"canOperate":client.can_operate(),"version":env.server_version}).to_string());
    }
    let mut report = Map::new();
    match cli_path(inner) {
        Some(path) => {
            report.insert("cli".into(), json!(path));
            let version =
                cli(inner, &[s("--version")], None, READ_TIMEOUT).map(|v| one_line(&v, 60)).unwrap_or_else(|e| e);
            report.insert("cliVersion".into(), json!(version));
            let running = cli(inner, &[s("environment"), s("name")], None, READ_TIMEOUT);
            report.insert(
                "environment".into(),
                json!(running.as_deref().map(environment_label).unwrap_or_else(|e| e.clone())),
            );
        }
        None => {
            report.insert("cli".into(), json!("not installed"));
        }
    }
    let proxy_state = match proxy_server(inner) {
        Ok(name) => json!({ "connected": true, "codexMcpServer": name }),
        Err(why) => json!({ "connected": false, "why": why }),
    };
    report.insert("mcpThroughCodex".into(), proxy_state);
    report.insert(
        "routes".into(),
        json!({
            "cli": "list one project, read, start, queue, answer a question, configure",
            "mcpThroughCodex": "all projects, group/ungroup, steer, interrupt, organize; also covers the CLI's actions when the CLI is missing"
        }),
    );
    Ok(Value::Object(report).to_string())
}

pub fn projects(inner: &mut Inner, args: &Value) -> Result<String, String> {
    util::obj(args, &[])?;
    let mut out = Vec::new();
    let mut cursor = 0u64;
    for _ in 0..5 {
        let page = proxy(inner, "t3_project_list", json!({ "limit": 100, "cursor": cursor }))?;
        for p in page.get("projects").and_then(Value::as_array).into_iter().flatten() {
            out.push(json!({
                "projectId": str_of(p, "id"),
                "title": one_line(str_of(p, "title"), 60),
                "folder": str_of(p, "workspaceRoot"),
            }));
        }
        match page.get("nextCursor").and_then(Value::as_u64) {
            Some(next) => cursor = next,
            None => break,
        }
    }
    Ok(json!({ "projects": out }).to_string())
}

pub fn threads(inner: &mut Inner, args: &Value) -> Result<String, String> {
    let map = util::obj(args, &["project", "allProjects", "status", "query", "limit"])?;
    let project = util::project(map, "project")?;
    let all = util::opt_bool(map, "allProjects")?.unwrap_or(false);
    let status = match map.get("status").filter(|v| !v.is_null()) {
        Some(_) => Some(util::choice(map, "status", STATUSES, None)?),
        None => None,
    };
    let query = util::line(map, "query", 80)?.map(|q| q.to_lowercase());
    let limit = util::count(map, "limit", 20, 50)? as usize;
    let threads: Vec<Value> = match (&project, all) {
        (Some(_), true) => return Err("Pass either project or allProjects, not both.".into()),
        (Some(project), false) => project_threads(inner, project)?
            .into_iter()
            .filter(|t| t.get("relationshipToParent").and_then(Value::as_str) != Some("subagent"))
            .collect(),
        (None, true) => {
            let mut params = json!({ "allProjects": true, "limit": 100 });
            if let Some(status) = &status {
                params["statuses"] = json!([status]);
            }
            proxy(inner, "t3_thread_list", params)?
                .get("threads")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        }
        (None, false) => {
            return Err(
                "Name a project (its id or a folder inside it), or set allProjects (needs T3 connected in Codex)."
                    .into(),
            );
        }
    };
    let rows: Vec<Value> = threads
        .iter()
        .filter(|t| status.as_deref().is_none_or(|s| str_of(t, "status") == s))
        .filter(|t| query.as_deref().is_none_or(|q| str_of(t, "title").to_lowercase().contains(q)))
        .take(limit)
        .map(row)
        .collect();
    let needs_you = threads.iter().filter(|t| t.get("waitingForInput").and_then(Value::as_bool) == Some(true)).count();
    Ok(json!({ "threads": rows, "total": threads.len(), "needInput": needs_you }).to_string())
}

pub fn read(inner: &mut Inner, args: &Value) -> Result<String, String> {
    let map = util::obj(args, &["threadId", "messages"])?;
    let thread_id = util::id(map, "threadId")?;
    let count = util::count(map, "messages", 4, 10)?;
    let (thread, messages, error) = if cli_path(inner).is_some() {
        let shown = cli_json(
            inner,
            &[s("thread"), s("show"), thread_id.clone(), format!("--messages={count}"), s("--json")],
            None,
            READ_TIMEOUT,
        )?;
        let messages: Vec<Value> = shown
            .get("messages")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|m| json!({ "role": str_of(m, "role"), "text": clip(str_of(m, "text").trim(), 1200) }))
            .collect();
        (
            shown.get("thread").cloned().unwrap_or(Value::Null),
            messages,
            shown.get("error").cloned().unwrap_or(Value::Null),
        )
    } else {
        let read = proxy(
            inner,
            "t3_thread_read",
            json!({ "threadId": thread_id, "view": "messages", "limit": count, "maxCharsPerItem": 1200, "runLimit": 1 }),
        )?;
        let messages: Vec<Value> = read
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|i| matches!(str_of(i, "type"), "user_message" | "assistant_message"))
            .map(|i| {
                let role = if str_of(i, "type") == "assistant_message" { "assistant" } else { "user" };
                json!({ "role": role, "text": clip(str_of(i, "text").trim(), 1200) })
            })
            .collect();
        (read.get("thread").cloned().unwrap_or(Value::Null), messages, Value::Null)
    };
    Ok(json!({
        "threadId": thread_id,
        "title": title_of(&thread),
        "status": str_of(&thread, "status"),
        "activeRunId": thread.get("activeRunId"),
        "waitingForAnswers": pending_of(&thread),
        "model": format!("{}/{}", str_of(&thread, "providerInstanceId"), str_of(&thread, "model")),
        "branch": thread.get("branch"),
        "worktree": thread.get("worktreePath"),
        "link": str_of(&thread, "link"),
        "error": error,
        "messages": messages,
    })
    .to_string())
}

// ---------- write tools ----------

fn git_ref(map: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    let value = util::opt_slug(map, key)?;
    if value.as_deref().is_some_and(|v| v.contains("..")) {
        return Err(format!("'{key}' is not a valid git ref."));
    }
    Ok(value)
}

pub fn plan_start(inner: &mut Inner, args: &Value) -> Result<Plan, String> {
    let map =
        util::obj(args, &["project", "prompt", "title", "provider", "model", "options", "worktreeBase", "branch"])?;
    let project = util::project(map, "project")?.ok_or("'project' is required.")?;
    let title = util::line(map, "title", util::TITLE_MAX)?;
    let idle = map.get("prompt").is_none_or(Value::is_null);
    let prompt = if idle {
        if inner.native.is_none() {
            return Err("Connect T3 from the Live tab to create an idle thread.".into());
        }
        if title.is_none() {
            return Err("Give a title for an idle thread.".into());
        }
        String::new()
    } else {
        util::text(map, "prompt", util::PROMPT_MAX)?
    };
    let provider = util::opt_slug(map, "provider")?;
    let model = util::opt_slug(map, "model")?;
    let options = util::options(map, "options")?;
    let worktree = git_ref(map, "worktreeBase")?;
    let branch = git_ref(map, "branch")?;
    if provider.is_some() != model.is_some() {
        return Err("Pass provider and model together.".into());
    }
    if !options.is_empty() && provider.is_none() {
        return Err("Options need provider and model.".into());
    }
    if branch.is_some() && worktree.is_none() {
        return Err("A branch needs worktreeBase.".into());
    }
    if cli_path(inner).is_none() && !util::is_id(&project) {
        return Err("Without the t3 command, name the project by its id (see t3_projects).".into());
    }
    // Proves the project exists before anyone approves a launch into it.
    let existing = project_threads(inner, &project)?.len();
    let model_text = match (&provider, &model) {
        (Some(p), Some(m)) => format!("{p}/{m}"),
        _ => "the project's default model".into(),
    };
    let place = match (&worktree, &branch) {
        (Some(base), Some(b)) => format!("a new worktree from {base} on branch {b}"),
        (Some(base), None) => format!("a new worktree from {base}"),
        _ => "the project folder".into(),
    };
    Ok(Plan {
        text: if idle {
            format!(
                "Create an idle T3 thread named “{}” in project {project} with {model_text}, in {place}? No turn will start.",
                title.as_deref().unwrap_or_default()
            )
        } else {
            format!(
                "Start a T3 thread in project {project} ({existing} threads there now), titled \"{}\", on {model_text}, in {place}. First message: {}",
                title.clone().unwrap_or_else(|| one_line(&prompt, 80)),
                quote(&prompt)
            )
        },
        fingerprint: String::new(),
        resolved: json!({
            "project": project, "prompt": prompt, "title": title, "provider": provider, "model": model,
            "options": options.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
            "worktreeBase": worktree, "branch": branch, "clientRequestId": util::uuid(),
        }),
    })
}

fn option_pairs(resolved: &Value) -> Vec<(String, String)> {
    resolved["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p.get(0)?.as_str()?.to_string(), p.get(1)?.as_str()?.to_string())))
        .collect()
}

fn model_selection(resolved: &Value) -> Option<Value> {
    let provider = resolved["provider"].as_str()?;
    let model = resolved["model"].as_str()?;
    let options: Map<String, Value> = option_pairs(resolved)
        .into_iter()
        .map(|(k, v)| {
            let value = match v.as_str() {
                "true" => json!(true),
                "false" => json!(false),
                _ => json!(v),
            };
            (k, value)
        })
        .collect();
    let mut selection = json!({ "instanceId": provider, "model": model });
    if !options.is_empty() {
        selection["options"] = Value::Object(options);
    }
    Some(selection)
}

/// The argv for `t3 thread start`. Every user value is either validated to
/// never start with `-`, or rides in `--flag=value` form; the prompt goes on stdin.
pub(crate) fn start_argv(resolved: &Value) -> Vec<String> {
    let mut argv = vec![s("thread"), s("start"), s("--json")];
    if let Some(title) = resolved["title"].as_str() {
        argv.push(format!("--title={title}"));
    }
    if let (Some(p), Some(m)) = (resolved["provider"].as_str(), resolved["model"].as_str()) {
        argv.push(format!("--provider={p}"));
        argv.push(format!("--model={m}"));
        for (k, v) in option_pairs(resolved) {
            argv.push(format!("--option={k}={v}"));
        }
    }
    if let Some(base) = resolved["worktreeBase"].as_str() {
        argv.push(format!("--worktree={base}"));
    }
    if let Some(branch) = resolved["branch"].as_str() {
        argv.push(format!("--branch={branch}"));
    }
    argv.push(resolved["project"].as_str().unwrap_or_default().to_string());
    argv.push(s("-"));
    argv
}

pub fn run_start(inner: &mut Inner, resolved: &Value) -> Result<String, String> {
    let prompt = resolved["prompt"].as_str().unwrap_or_default();
    let launched = if cli_path(inner).is_some() {
        cli_json(inner, &start_argv(resolved), Some(prompt), WRITE_TIMEOUT)?
    } else {
        let mut params = json!({
            "projectId": resolved["project"],
            "title": resolved["title"].as_str().map(str::to_string).unwrap_or_else(|| one_line(prompt, 80)),
            "clientRequestId": resolved["clientRequestId"],
        });
        if !prompt.is_empty() {
            params["message"] = json!(prompt);
        }
        if let Some(selection) = model_selection(resolved) {
            params["modelSelection"] = selection;
        }
        if let Some(base) = resolved["worktreeBase"].as_str() {
            params["workspaceStrategy"] = json!({ "type": "worktree", "baseRef": base });
            if let Some(branch) = resolved["branch"].as_str() {
                params["workspaceStrategy"]["branch"] = json!(branch);
            }
        }
        proxy(inner, "t3_thread_launch", params)?
    };
    Ok(json!({
        "started": !prompt.is_empty(),
        "created": true,
        "threadId": launched.get("threadId"),
        "projectId": launched.get("projectId"),
        "runId": launched.get("runId"),
        "link": launched.get("link"),
    })
    .to_string())
}

pub fn plan_send(inner: &mut Inner, args: &Value) -> Result<Plan, String> {
    let map = util::obj(args, &["threadId", "message", "mode", "runId"])?;
    let thread_id = util::id(map, "threadId")?;
    let message = util::text(map, "message", util::PROMPT_MAX)?;
    let mode = util::choice(map, "mode", &["queue", "steer", "answer"], None)?;
    let expected_run = util::opt_id(map, "runId")?;
    let thread = thread_state(inner, &thread_id)?;
    let title = title_of(&thread);
    let status = str_of(&thread, "status").to_string();
    let active = thread.get("activeRunId").and_then(Value::as_str).map(str::to_string);
    let pending = pending_of(&thread);
    if let (Some(expected), Some(active)) = (&expected_run, &active)
        && expected != active
    {
        return Err(format!("Thread {thread_id} is now on run {active}, not {expected}. Nothing was sent."));
    }
    if expected_run.is_some() && active.is_none() {
        return Err(format!("The run you meant has ended; thread {thread_id} is {status}. Nothing was sent."));
    }
    let (route, text) = match mode.as_str() {
        "answer" => {
            if pending != 1 {
                return Err(format!(
                    "Thread {thread_id} is waiting on {pending} questions; answer works for exactly one. Answer it in T3."
                ));
            }
            (
                "cli",
                format!("Answer the question thread \"{title}\" ({thread_id}) is waiting on with: {}", quote(&message)),
            )
        }
        "queue" => {
            let route = if pending == 0 && cli_path(inner).is_some() { "cli" } else { "mcp" };
            let when = if active.is_some() {
                "as its next turn, after the current run finishes (nothing is interrupted)"
            } else {
                "as a new turn"
            };
            (route, format!("Send to thread \"{title}\" ({thread_id}, {status}) {when}: {}", quote(&message)))
        }
        _ => {
            let Some(run) = &active else {
                return Err(format!("Thread {thread_id} is {status} with no running turn to steer."));
            };
            (
                "mcp",
                format!(
                    "Steer thread \"{title}\" ({thread_id}) inside its running turn {run}; the agent reads it between tool calls: {}",
                    quote(&message)
                ),
            )
        }
    };
    match route {
        "mcp" => {
            proxy_server(inner)?;
        }
        _ if cli_path(inner).is_none() => {
            return Err("Answering a question needs the t3 command; answer it in T3.".into());
        }
        _ => {}
    }
    Ok(Plan {
        text,
        fingerprint: format!("{status}|{active:?}|{pending}"),
        resolved: json!({
            "threadId": thread_id, "message": message, "mode": mode, "route": route,
            "clientRequestId": util::uuid(),
        }),
    })
}

pub fn run_send(inner: &mut Inner, resolved: &Value) -> Result<String, String> {
    let thread_id = resolved["threadId"].as_str().unwrap_or_default().to_string();
    let message = resolved["message"].as_str().unwrap_or_default();
    if resolved["route"] == "cli" {
        let out = cli_json(
            inner,
            &[s("thread"), s("send"), thread_id.clone(), s("-"), s("--json")],
            Some(message),
            WRITE_TIMEOUT,
        )?;
        return Ok(json!({ "threadId": thread_id, "delivery": out.get("delivery"), "runId": out.get("runId"), "requestId": out.get("requestId") }).to_string());
    }
    let out = proxy(
        inner,
        "t3_thread_send",
        json!({
            "threadId": thread_id, "message": message, "mode": resolved["mode"],
            "clientRequestId": resolved["clientRequestId"],
        }),
    )?;
    Ok(json!({ "threadId": thread_id, "mode": resolved["mode"], "result": compact(&out) }).to_string())
}

pub fn plan_configure(inner: &mut Inner, args: &Value) -> Result<Plan, String> {
    let map = util::obj(args, &["threadId", "provider", "model", "options"])?;
    let thread_id = util::id(map, "threadId")?;
    let provider = util::opt_slug(map, "provider")?.ok_or("'provider' is required.")?;
    let model = util::opt_slug(map, "model")?.ok_or("'model' is required.")?;
    let options = util::options(map, "options")?;
    let thread = thread_state(inner, &thread_id)?;
    let current = current_selection(inner, &thread_id)?;
    let option_text = options.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" ");
    Ok(Plan {
        text: format!(
            "Switch thread \"{}\" ({thread_id}) from {}/{} to {provider}/{model}{}{}.",
            title_of(&thread),
            str_of(&current, "instanceId"),
            str_of(&current, "model"),
            if option_text.is_empty() { "" } else { " with " },
            option_text
        ),
        fingerprint: format!("{}|{}", current, str_of(&thread, "status")),
        resolved: json!({
            "threadId": thread_id, "provider": provider, "model": model,
            "options": options.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
        }),
    })
}

fn current_selection(inner: &mut Inner, thread_id: &str) -> Result<Value, String> {
    if cli_path(inner).is_some() {
        return cli_json(inner, &[s("thread"), s("configure"), s(thread_id), s("--json")], None, READ_TIMEOUT);
    }
    let out = proxy(inner, "t3_thread_configure", json!({ "threadId": thread_id }))?;
    Ok(out.get("modelSelection").cloned().unwrap_or(out))
}

pub(crate) fn configure_argv(resolved: &Value) -> Vec<String> {
    let mut argv = vec![
        s("thread"),
        s("configure"),
        resolved["threadId"].as_str().unwrap_or_default().to_string(),
        format!("--provider={}", resolved["provider"].as_str().unwrap_or_default()),
        format!("--model={}", resolved["model"].as_str().unwrap_or_default()),
    ];
    for (k, v) in option_pairs(resolved) {
        argv.push(format!("--option={k}={v}"));
    }
    argv.push(s("--json"));
    argv
}

pub fn run_configure(inner: &mut Inner, resolved: &Value) -> Result<String, String> {
    let now = if cli_path(inner).is_some() {
        cli_json(inner, &configure_argv(resolved), None, WRITE_TIMEOUT)?
    } else {
        let selection = model_selection(resolved).ok_or("No model to set.")?;
        proxy(inner, "t3_thread_configure", json!({ "threadId": resolved["threadId"], "modelSelection": selection }))?;
        current_selection(inner, resolved["threadId"].as_str().unwrap_or_default())?
    };
    Ok(json!({ "threadId": resolved["threadId"], "now": now }).to_string())
}

struct Member {
    id: String,
    title: String,
    project: String,
    group: Option<Value>,
}

fn members(inner: &mut Inner, ids: &[String]) -> Result<Vec<Member>, String> {
    let mut out = Vec::new();
    for id in ids {
        let thread = thread_state(inner, id)?;
        let project = str_of(&thread, "projectId").to_string();
        let group = group_of(inner, &project, id)?;
        out.push(Member { id: id.clone(), title: title_of(&thread), project, group });
    }
    Ok(out)
}

fn group_id(group: &Option<Value>) -> Option<&str> {
    group.as_ref().and_then(|g| g.get("id")).and_then(Value::as_str)
}

fn group_name(group: &Option<Value>) -> String {
    group.as_ref().and_then(|g| g.get("name")).and_then(Value::as_str).unwrap_or("").to_string()
}

pub fn plan_group(inner: &mut Inner, args: &Value) -> Result<Plan, String> {
    let map = util::obj(args, &["threadIds", "action", "group", "move"])?;
    let ids = util::ids(map, "threadIds", 10)?;
    let action = util::choice(map, "action", &["group", "ungroup"], None)?;
    let allow_move = util::opt_bool(map, "move")?.unwrap_or(false);
    let target = if action == "group" { Some(group_arg(map)?) } else { None };
    proxy_server(inner)?;
    let members = members(inner, &ids)?;
    let mut steps = Vec::new();
    let mut lines = Vec::new();
    for m in &members {
        let current = group_id(&m.group);
        match &target {
            Some(target) => {
                let target_id = target["id"].as_str().unwrap_or_default();
                if current == Some(target_id) {
                    lines.push(format!("- \"{}\" ({}) is already in it", m.title, m.id));
                    continue;
                }
                if let Some(current) = current {
                    if !allow_move {
                        return Err(format!(
                            "Thread \"{}\" ({}) is in group \"{}\" ({current}). Ask again with move to take it out first.",
                            m.title,
                            m.id,
                            group_name(&m.group)
                        ));
                    }
                    lines.push(format!("- \"{}\" ({}), moving out of \"{}\"", m.title, m.id, group_name(&m.group)));
                    steps.push(json!({ "threadId": m.id, "ungroupFirst": true }));
                } else {
                    lines.push(format!("- \"{}\" ({})", m.title, m.id));
                    steps.push(json!({ "threadId": m.id, "ungroupFirst": false }));
                }
            }
            None => {
                if current.is_none() {
                    lines.push(format!("- \"{}\" ({}) is in no group", m.title, m.id));
                    continue;
                }
                lines.push(format!("- \"{}\" ({}) out of \"{}\"", m.title, m.id, group_name(&m.group)));
                steps.push(json!({ "threadId": m.id }));
            }
        }
    }
    if steps.is_empty() {
        return Err("Nothing to change: every thread is already where you asked.".into());
    }
    let head = match &target {
        Some(t) => format!(
            "Put {} thread(s) in the {} T3 group \"{}\":",
            steps.len(),
            if t["existing"] == true { "existing" } else { "new" },
            t["name"].as_str().unwrap_or_default()
        ),
        None => format!("Take {} thread(s) out of their T3 group:", steps.len()),
    };
    let fingerprint = members
        .iter()
        .map(|m| format!("{}={:?}@{}", m.id, group_id(&m.group), m.project))
        .collect::<Vec<_>>()
        .join(",");
    let undo: Vec<Value> = members.iter().map(|m| json!({ "threadId": m.id, "previousGroup": m.group })).collect();
    Ok(Plan {
        text: format!("{head}\n{}", lines.join("\n")),
        fingerprint,
        resolved: json!({ "action": action, "group": target, "steps": steps, "undo": undo }),
    })
}

fn group_arg(map: &Map<String, Value>) -> Result<Value, String> {
    let group = match map.get("group") {
        Some(Value::Object(g)) => g,
        _ => return Err("'group' is required: {name, id?, icon?}.".into()),
    };
    let name = util::line(group, "name", 40)?.ok_or("'group.name' is required.")?;
    let id = util::opt_id(group, "id")?;
    let icon = match group.get("icon") {
        None | Some(Value::Null) => None,
        Some(Value::Object(icon)) => {
            let icon_name = util::opt_slug(icon, "name")?.ok_or("'group.icon.name' is required.")?;
            let color = util::choice(icon, "color", GROUP_COLORS, Some("gray"))?;
            Some(json!({ "kind": "lucide", "name": icon_name, "color": color }))
        }
        Some(_) => return Err("'group.icon' must be {name, color}.".into()),
    };
    let existing = id.is_some();
    let icon = icon.or_else(|| (!existing).then(|| json!({ "kind": "lucide", "name": "folder", "color": "gray" })));
    let mut out = json!({ "id": id.unwrap_or_else(util::uuid), "name": name, "existing": existing });
    if let Some(icon) = icon {
        out["icon"] = icon;
    }
    Ok(out)
}

pub fn run_group(inner: &mut Inner, resolved: &Value) -> Result<String, String> {
    let mut group = resolved["group"].clone();
    if let Some(obj) = group.as_object_mut() {
        obj.remove("existing");
    }
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for step in resolved["steps"].as_array().into_iter().flatten() {
        let thread_id = step["threadId"].as_str().unwrap_or_default();
        let result = (|| -> Result<(), String> {
            if resolved["action"] == "ungroup" || step["ungroupFirst"] == true {
                proxy(inner, "t3_thread_group", json!({ "threadId": thread_id, "action": "ungroup" }))?;
            }
            if resolved["action"] == "group" {
                proxy(inner, "t3_thread_group", json!({ "threadId": thread_id, "action": "group", "group": group }))?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => done.push(thread_id.to_string()),
            Err(e) => failed.push(json!({ "threadId": thread_id, "error": e })),
        }
    }
    // Read every member back: report what T3 now says, not what we sent.
    let mut verified = Vec::new();
    for thread_id in &done {
        let now = thread_state(inner, thread_id).and_then(|t| group_of(inner, str_of(&t, "projectId"), thread_id));
        let ok = match (&now, resolved["action"].as_str()) {
            (Ok(g), Some("group")) => group_id(g) == resolved["group"]["id"].as_str(),
            (Ok(g), _) => g.is_none(),
            (Err(_), _) => false,
        };
        verified.push(json!({ "threadId": thread_id, "verified": ok }));
    }
    Ok(json!({
        "action": resolved["action"],
        "group": resolved["group"],
        "changed": verified,
        "failed": failed,
        "undo": resolved["undo"],
    })
    .to_string())
}

pub fn plan_interrupt(inner: &mut Inner, args: &Value) -> Result<Plan, String> {
    let map = util::obj(args, &["threadId", "runId", "reason"])?;
    let thread_id = util::id(map, "threadId")?;
    let expected = util::opt_id(map, "runId")?;
    let reason = util::line(map, "reason", 200)?;
    proxy_server(inner)?;
    let thread = thread_state(inner, &thread_id)?;
    let Some(run) = thread.get("activeRunId").and_then(Value::as_str).map(str::to_string) else {
        return Err(format!("Thread {thread_id} is {} with nothing running.", str_of(&thread, "status")));
    };
    if expected.as_ref().is_some_and(|e| *e != run) {
        return Err(format!("Thread {thread_id} is now on run {run}, not the one you meant."));
    }
    Ok(Plan {
        text: format!(
            "Interrupt run {run} of T3 thread \"{}\" ({thread_id}). Work it already did stays.",
            title_of(&thread)
        ),
        fingerprint: run.clone(),
        resolved: json!({ "threadId": thread_id, "runId": run, "reason": reason, "clientRequestId": util::uuid() }),
    })
}

pub fn run_interrupt(inner: &mut Inner, resolved: &Value) -> Result<String, String> {
    let mut params = json!({
        "threadId": resolved["threadId"], "runId": resolved["runId"],
        "clientRequestId": resolved["clientRequestId"],
    });
    if let Some(reason) = resolved["reason"].as_str() {
        params["reason"] = json!(reason);
    }
    let out = proxy(inner, "t3_thread_interrupt", params)?;
    Ok(json!({ "interrupted": resolved["runId"], "threadId": resolved["threadId"], "result": compact(&out) })
        .to_string())
}

pub fn plan_organize(inner: &mut Inner, args: &Value) -> Result<Plan, String> {
    let map = util::obj(args, &["threadId", "action", "snoozedUntil"])?;
    let thread_id = util::id(map, "threadId")?;
    let action = util::choice(map, "action", ORGANIZE, None)?;
    let until = match util::line(map, "snoozedUntil", 40)? {
        Some(t)
            if action == "snooze"
                && t.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | ':' | 'T' | 'Z' | '.' | '+')) =>
        {
            Some(t)
        }
        Some(_) => return Err("'snoozedUntil' must be an ISO time, with action snooze.".into()),
        None => None,
    };
    proxy_server(inner)?;
    let thread = thread_state(inner, &thread_id)?;
    let when = until.as_deref().map(|u| format!(" until {u}")).unwrap_or_default();
    Ok(Plan {
        text: format!(
            "{} T3 thread \"{}\" ({thread_id}){when}.",
            capitalize(&action.replace('_', " ")),
            title_of(&thread)
        ),
        fingerprint: format!("{:?}", thread.get("archived")),
        resolved: json!({ "threadId": thread_id, "action": action, "snoozedUntil": until }),
    })
}

pub fn run_organize(inner: &mut Inner, resolved: &Value) -> Result<String, String> {
    let mut params = json!({ "threadId": resolved["threadId"], "action": resolved["action"] });
    if let Some(until) = resolved["snoozedUntil"].as_str() {
        params["snoozedUntil"] = json!(until);
    }
    let out = proxy(inner, "t3_thread_organize", params)?;
    Ok(json!({ "threadId": resolved["threadId"], "action": resolved["action"], "result": compact(&out) }).to_string())
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn compact(v: &Value) -> Value {
    match v {
        Value::String(s) => json!(clip(s, 300)),
        other => json!(clip(&other.to_string(), 600)),
    }
}
