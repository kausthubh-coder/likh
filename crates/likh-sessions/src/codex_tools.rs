//! Standalone Codex sessions through the app-server Likh owns.
//!
//! Reads work on any thread in Codex's history. Writes only touch threads this
//! server started: a thread another Codex process has open would get a second,
//! concurrent writer, and a history entry doesn't prove the foreground terminal
//! can take input. For those, the honest options are resume or fork in Codex.

use crate::util::{self, clip, one_line, quote};
use crate::{Inner, Plan};
use serde_json::{Value, json};

pub fn threads(inner: &mut Inner, args: &Value) -> Result<String, String> {
    let map = util::obj(args, &["cwd", "query", "limit"])?;
    let cwd = util::opt_dir(map, "cwd")?;
    let query = util::line(map, "query", 80)?;
    let limit = util::count(map, "limit", 12, 30)?;
    let server = inner.codex()?;
    let mut params = json!({ "limit": limit, "sortKey": "updated_at", "useStateDbOnly": true });
    if let Some(cwd) = &cwd {
        params["cwd"] = json!(cwd);
    }
    if let Some(query) = &query {
        params["searchTerm"] = json!(query);
    }
    let result = server.call("thread/list", params, crate::codex::CALL_TIMEOUT)?;
    let rows: Vec<Value> = result
        .get("data")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|t| {
                    let id = t.get("id").and_then(Value::as_str).unwrap_or_default();
                    json!({
                        "threadId": id,
                        "title": one_line(
                            t.get("name").and_then(Value::as_str)
                                .or_else(|| t.get("preview").and_then(Value::as_str))
                                .unwrap_or(""),
                            80),
                        "status": status_text(t.get("status")),
                        "cwd": t.get("cwd"),
                        "updatedAt": t.get("updatedAt"),
                        "startedByLikh": server.is_owned(id),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({ "codexThreads": rows, "more": result.get("nextCursor").is_some_and(|c| !c.is_null()) }).to_string())
}

fn status_text(status: Option<&Value>) -> String {
    let kind = status.and_then(|s| s.get("type")).and_then(Value::as_str).unwrap_or("unknown");
    let flags: Vec<&str> = status
        .and_then(|s| s.get("activeFlags"))
        .and_then(Value::as_array)
        .map(|f| f.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if flags.is_empty() { kind.to_string() } else { format!("{kind} ({})", flags.join(", ")) }
}

/// The newest turn's id and status, read from Codex's own history.
struct Snapshot {
    title: String,
    cwd: String,
    status: String,
    newest_turn: Option<(String, String)>,
    messages: Vec<Value>,
}

fn snapshot(inner: &mut Inner, thread_id: &str, messages: u64) -> Result<Snapshot, String> {
    let server = inner.codex()?;
    let meta = server.call(
        "thread/read",
        json!({ "threadId": thread_id, "includeTurns": false }),
        crate::codex::CALL_TIMEOUT,
    )?;
    let thread = meta.get("thread").cloned().unwrap_or(Value::Null);
    let turns = server.call(
        "thread/turns/list",
        json!({ "threadId": thread_id, "limit": messages.max(1), "sortDirection": "desc", "itemsView": "full" }),
        crate::codex::CALL_TIMEOUT,
    )?;
    let turns: Vec<Value> = turns.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
    let newest_turn =
        turns.first().and_then(|t| Some((t.get("id")?.as_str()?.to_string(), t.get("status")?.as_str()?.to_string())));
    let mut out = Vec::new();
    for turn in turns.iter().rev() {
        let items = turn.get("items").and_then(Value::as_array);
        let user: String = items
            .into_iter()
            .flatten()
            .filter(|i| i.get("type").and_then(Value::as_str) == Some("userMessage"))
            .flat_map(|i| i.get("content").and_then(Value::as_array).cloned().unwrap_or_default())
            .filter_map(|c| c.get("text").and_then(Value::as_str).map(str::to_string))
            .collect::<Vec<_>>()
            .join("\n");
        let agent = items
            .into_iter()
            .flatten()
            .filter(|i| i.get("type").and_then(Value::as_str) == Some("agentMessage"))
            .filter_map(|i| i.get("text").and_then(Value::as_str))
            .next_back()
            .map(str::to_string);
        if !user.trim().is_empty() {
            out.push(json!({ "role": "user", "text": clip(user.trim(), 1200) }));
        }
        if let Some(agent) = agent.filter(|a| !a.trim().is_empty()) {
            out.push(json!({ "role": "assistant", "text": clip(agent.trim(), 1200) }));
        }
    }
    let keep = messages as usize;
    if out.len() > keep {
        out.drain(..out.len() - keep);
    }
    Ok(Snapshot {
        title: one_line(
            thread
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| thread.get("preview").and_then(Value::as_str))
                .unwrap_or(""),
            80,
        ),
        cwd: thread.get("cwd").and_then(Value::as_str).unwrap_or_default().to_string(),
        status: status_text(thread.get("status")),
        newest_turn,
        messages: out,
    })
}

pub fn read(inner: &mut Inner, args: &Value) -> Result<String, String> {
    let map = util::obj(args, &["threadId", "messages"])?;
    let thread_id = util::id(map, "threadId")?;
    let messages = util::count(map, "messages", 4, 10)?;
    let snap = snapshot(inner, &thread_id, messages)?;
    let owned = inner.codex()?.is_owned(&thread_id);
    Ok(json!({
        "threadId": thread_id,
        "title": snap.title,
        "cwd": snap.cwd,
        "status": snap.status,
        "activeTurnId": active_turn(&snap),
        "startedByLikh": owned,
        "messages": snap.messages,
    })
    .to_string())
}

fn active_turn(snap: &Snapshot) -> Option<String> {
    snap.newest_turn.as_ref().filter(|(_, status)| status == "inProgress").map(|(id, _)| id.clone())
}

pub fn plan_start(_inner: &mut Inner, args: &Value) -> Result<Plan, String> {
    let map = util::obj(args, &["cwd", "prompt", "model"])?;
    let cwd = util::dir(map, "cwd")?;
    let prompt = util::text(map, "prompt", util::PROMPT_MAX)?;
    let model = util::opt_slug(map, "model")?;
    Ok(Plan {
        text: format!(
            "Start a new Codex session in {} ({}), able to edit files in that folder without asking, and send it: {}",
            cwd.display(),
            model.as_deref().unwrap_or("Codex's default model"),
            quote(&prompt)
        ),
        fingerprint: String::new(),
        resolved: json!({ "cwd": cwd, "prompt": prompt, "model": model }),
    })
}

pub fn run_start(inner: &mut Inner, resolved: &Value) -> Result<String, String> {
    let server = inner.codex()?;
    let mut params = json!({
        "cwd": resolved["cwd"],
        "sandbox": "workspace-write",
        "approvalPolicy": "never",
        "serviceName": "likh"
    });
    if let Some(model) = resolved["model"].as_str() {
        params["model"] = json!(model);
    }
    let started = server.call("thread/start", params, crate::codex::CALL_TIMEOUT)?;
    let thread_id = started
        .pointer("/thread/id")
        .and_then(Value::as_str)
        .ok_or("Codex started a thread without an id.")?
        .to_string();
    server.own(&thread_id);
    inner.check_live()?;
    let server = inner.codex()?;
    let turn = server.call(
        "turn/start",
        json!({ "threadId": thread_id, "input": [ { "type": "text", "text": resolved["prompt"], "text_elements": [] } ] }),
        crate::codex::CALL_TIMEOUT,
    )?;
    let turn_id = turn.pointer("/turn/id").and_then(Value::as_str).unwrap_or_default();
    if !turn_id.is_empty() {
        server.mark_active(&thread_id, turn_id);
    }
    Ok(json!({ "started": true, "threadId": thread_id, "turnId": turn_id }).to_string())
}

pub fn plan_send(inner: &mut Inner, args: &Value) -> Result<Plan, String> {
    let map = util::obj(args, &["threadId", "message", "mode", "turnId"])?;
    let thread_id = util::id(map, "threadId")?;
    let message = util::text(map, "message", util::PROMPT_MAX)?;
    let mode = util::choice(map, "mode", &["start", "steer"], None)?;
    let expected = util::opt_id(map, "turnId")?;
    owned_or_refuse(inner, &thread_id)?;
    let snap = snapshot(inner, &thread_id, 1)?;
    let active = active_turn(&snap);
    let text = match (mode.as_str(), &active) {
        ("start", None) => format!(
            "Start a new turn in Codex session \"{}\" ({thread_id}, {}): {}",
            snap.title,
            snap.cwd,
            quote(&message)
        ),
        ("start", Some(turn)) => {
            return Err(format!(
                "Codex session {thread_id} is busy with turn {turn}. Steer it, interrupt it, or wait."
            ));
        }
        ("steer", Some(turn)) => {
            if expected.as_ref().is_some_and(|e| e != turn) {
                return Err(format!("The running turn is now {turn}, not the one you meant. Nothing was sent."));
            }
            format!(
                "Steer the running turn {turn} of Codex session \"{}\" ({thread_id}) with: {}",
                snap.title,
                quote(&message)
            )
        }
        _ => {
            return Err(format!("Codex session {thread_id} has no running turn to steer."));
        }
    };
    Ok(Plan {
        text,
        fingerprint: format!("{:?}", snap.newest_turn),
        resolved: json!({ "threadId": thread_id, "message": message, "mode": mode, "turnId": active }),
    })
}

pub fn run_send(inner: &mut Inner, resolved: &Value) -> Result<String, String> {
    let server = inner.codex()?;
    let thread_id = resolved["threadId"].as_str().unwrap_or_default();
    let input = json!([ { "type": "text", "text": resolved["message"], "text_elements": [] } ]);
    if resolved["mode"] == "steer" {
        let turn = resolved["turnId"].as_str().unwrap_or_default();
        server.call(
            "turn/steer",
            json!({ "threadId": thread_id, "expectedTurnId": turn, "input": input }),
            crate::codex::CALL_TIMEOUT,
        )?;
        return Ok(json!({ "steered": true, "threadId": thread_id, "turnId": turn }).to_string());
    }
    let turn =
        server.call("turn/start", json!({ "threadId": thread_id, "input": input }), crate::codex::CALL_TIMEOUT)?;
    let turn_id = turn.pointer("/turn/id").and_then(Value::as_str).unwrap_or_default();
    if !turn_id.is_empty() {
        server.mark_active(thread_id, turn_id);
    }
    Ok(json!({ "started": true, "threadId": thread_id, "turnId": turn_id }).to_string())
}

pub fn plan_interrupt(inner: &mut Inner, args: &Value) -> Result<Plan, String> {
    let map = util::obj(args, &["threadId", "turnId"])?;
    let thread_id = util::id(map, "threadId")?;
    let expected = util::opt_id(map, "turnId")?;
    owned_or_refuse(inner, &thread_id)?;
    let snap = snapshot(inner, &thread_id, 1)?;
    let Some(turn) = active_turn(&snap) else {
        return Err(format!("Codex session {thread_id} has no running turn."));
    };
    if expected.as_ref().is_some_and(|e| *e != turn) {
        return Err(format!("The running turn is now {turn}, not the one you meant."));
    }
    Ok(Plan {
        text: format!(
            "Interrupt turn {turn} of Codex session \"{}\" ({thread_id}). Work it already did stays.",
            snap.title
        ),
        fingerprint: format!("{:?}", snap.newest_turn),
        resolved: json!({ "threadId": thread_id, "turnId": turn }),
    })
}

pub fn run_interrupt(inner: &mut Inner, resolved: &Value) -> Result<String, String> {
    inner.codex()?.call(
        "turn/interrupt",
        json!({ "threadId": resolved["threadId"], "turnId": resolved["turnId"] }),
        crate::codex::CALL_TIMEOUT,
    )?;
    Ok(json!({ "interrupted": true, "threadId": resolved["threadId"], "turnId": resolved["turnId"] }).to_string())
}

fn owned_or_refuse(inner: &mut Inner, thread_id: &str) -> Result<(), String> {
    if inner.codex()?.is_owned(thread_id) {
        return Ok(());
    }
    Err(format!(
        "Codex session {thread_id} wasn't started by Likh, so Likh can read it but not write to it: \
         another Codex window may own it. Resume or fork it in Codex instead."
    ))
}
