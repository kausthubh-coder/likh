//! Test stand-in for `t3`, `codex app-server` and `claude`. Its role comes from
//! its own file name; its world is `state.json` beside it, which the fake t3
//! and fake codex share (so a group set through "MCP" shows up in "t3 thread
//! list"). Every invocation and request is appended to `calls.jsonl`.

use serde_json::{Value, json};
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;

fn dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default()
}

fn load() -> Value {
    std::fs::read_to_string(dir().join("state.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}))
}

fn save(state: &Value) {
    let _ = std::fs::write(dir().join("state.json"), state.to_string());
}

fn log(entry: Value) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir().join("calls.jsonl")) {
        let _ = writeln!(f, "{entry}");
    }
}

fn main() {
    let role = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let code = match role.as_str() {
        "t3" => t3(&argv),
        "codex" => codex(),
        "claude" => claude(&argv),
        _ => 3,
    };
    std::process::exit(code);
}

fn stdin_if_dash(argv: &[String]) -> Option<String> {
    argv.iter().any(|a| a == "-").then(|| {
        let mut s = String::new();
        let _ = std::io::stdin().read_to_string(&mut s);
        s
    })
}

fn flag<'a>(argv: &'a [String], name: &str) -> Option<&'a str> {
    argv.iter().find_map(|a| a.strip_prefix(&format!("--{name}=")))
}

fn thread_by_id(state: &Value, id: &str) -> Option<Value> {
    state["threads"].as_array()?.iter().find(|t| t["threadId"] == id).cloned()
}

fn t3(argv: &[String]) -> i32 {
    let stdin = stdin_if_dash(argv);
    let cwd = std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default();
    log(json!({ "role": "t3", "argv": argv, "stdin": stdin, "cwd": cwd }));
    let mut state = load();
    let words: Vec<&str> = argv.iter().map(String::as_str).filter(|a| !a.starts_with("--")).collect();
    match words.as_slice() {
        [] if argv.first().map(String::as_str) == Some("--version") => {
            println!("t3 v0.0.0-fake");
            0
        }
        ["environment", "name"] => {
            println!("{} (the machine name)", state["label"].as_str().unwrap_or("Fake Box"));
            0
        }
        ["thread", "list"] => {
            if flag(argv, "project") == Some("missing-project") {
                eprintln!("No T3 Code project matches 'missing-project'.");
                return 1;
            }
            println!("{}", state["threads"]);
            0
        }
        ["thread", "show", id] => match thread_by_id(&state, id) {
            Some(t) => {
                let n: usize = flag(argv, "messages").and_then(|n| n.parse().ok()).unwrap_or(10);
                let msgs: Vec<Value> = state["messages"].as_array().cloned().unwrap_or_default();
                let msgs: Vec<Value> = msgs.iter().rev().take(n).rev().cloned().collect();
                println!("{}", json!({ "thread": t, "messages": msgs, "error": null }));
                0
            }
            None => {
                eprintln!("Thread {id} is no longer available.");
                1
            }
        },
        ["thread", "start", _project, "-"] => {
            println!("{}", json!({ "threadId": "t3-new-1", "projectId": "proj-1", "runId": "run-new" }));
            0
        }
        ["thread", "send", id, "-"] => {
            println!("{}", json!({ "threadId": id, "runId": "run-sent", "delivery": "queued" }));
            0
        }
        ["thread", "configure", _id] => {
            if let (Some(p), Some(m)) = (flag(argv, "provider"), flag(argv, "model")) {
                state["config"] = json!({ "instanceId": p, "model": m, "options": [] });
                save(&state);
            }
            println!("{}", state["config"]);
            0
        }
        _ => {
            eprintln!("fake t3: unknown command");
            2
        }
    }
}

fn claude(argv: &[String]) -> i32 {
    let cwd = std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default();
    log(json!({ "role": "claude", "argv": argv, "cwd": cwd }));
    let state = load();
    match argv.first().map(String::as_str) {
        Some("agents") => {
            println!("{}", state["claudeAgents"]);
            0
        }
        Some("--bg") => {
            println!("Started background session bg123.");
            0
        }
        Some("stop") => {
            println!("Stopped.");
            0
        }
        _ => 2,
    }
}

fn codex() -> i32 {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    let mut turn_counter = 0;
    let mut thread_counter = 0;
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        log(json!({ "role": "codex", "message": msg }));
        let Some(method) = msg["method"].as_str() else {
            continue;
        };
        let Some(id) = msg.get("id").cloned() else {
            continue;
        };
        let params = &msg["params"];
        let mut state = load();
        let mut notes: Vec<Value> = Vec::new();
        let result: Result<Value, String> = match method {
            "initialize" => Ok(json!({ "userAgent": "fake" })),
            "thread/start" => {
                if params["ephemeral"] == true {
                    Ok(json!({ "thread": { "id": "proxy-thread" } }))
                } else {
                    thread_counter += 1;
                    let tid = format!("codex-new-{thread_counter}");
                    state["codexTurns"][&tid] = json!([]);
                    state["codexMeta"][&tid] = json!({ "id": tid, "name": "Likh session", "cwd": params["cwd"], "status": { "type": "idle" } });
                    save(&state);
                    Ok(json!({ "thread": { "id": tid } }))
                }
            }
            "turn/start" => {
                turn_counter += 1;
                let tid = params["threadId"].as_str().unwrap_or_default().to_string();
                let turn = format!("turn-{turn_counter}");
                let text = params["input"][0]["text"].clone();
                let mut turns = state["codexTurns"][&tid].as_array().cloned().unwrap_or_default();
                turns.insert(0, json!({ "id": turn, "status": "inProgress", "items": [ { "type": "userMessage", "id": "u", "content": [ { "type": "text", "text": text } ] } ] }));
                state["codexTurns"][&tid] = json!(turns);
                save(&state);
                notes.push(json!({ "method": "turn/started", "params": { "threadId": tid, "turn": { "id": turn, "status": "inProgress" } } }));
                // Codex asking the client for approval: Likh must refuse it.
                notes.push(json!({ "id": 9000 + turn_counter, "method": "item/commandExecution/requestApproval", "params": { "threadId": tid } }));
                Ok(json!({ "turn": { "id": turn, "status": "inProgress" } }))
            }
            "turn/steer" => {
                let tid = params["threadId"].as_str().unwrap_or_default();
                let active = state["codexTurns"][tid][0].clone();
                if active["status"] == "inProgress" && active["id"] == params["expectedTurnId"] {
                    Ok(json!({ "turnId": active["id"] }))
                } else {
                    Err("expectedTurnId does not match".into())
                }
            }
            "turn/interrupt" => {
                let tid = params["threadId"].as_str().unwrap_or_default().to_string();
                state["codexTurns"][&tid][0]["status"] = json!("interrupted");
                save(&state);
                notes.push(json!({ "method": "turn/completed", "params": { "threadId": tid, "turn": { "id": params["turnId"], "status": "interrupted" } } }));
                Ok(json!({}))
            }
            "thread/list" => Ok(json!({ "data": state["codexThreads"], "nextCursor": null })),
            "thread/read" => {
                let tid = params["threadId"].as_str().unwrap_or_default();
                match state["codexMeta"].get(tid) {
                    Some(meta) => Ok(json!({ "thread": meta })),
                    None => Err(format!("thread {tid} not found")),
                }
            }
            "thread/turns/list" => {
                let tid = params["threadId"].as_str().unwrap_or_default();
                let limit = params["limit"].as_u64().unwrap_or(10) as usize;
                let turns: Vec<Value> =
                    state["codexTurns"][tid].as_array().cloned().unwrap_or_default().into_iter().take(limit).collect();
                Ok(json!({ "data": turns }))
            }
            "mcpServerStatus/list" => Ok(json!({ "data": state["mcpServers"], "nextCursor": null })),
            "mcpServer/tool/call" => Ok(tool_call(&mut state, params)),
            other => Err(format!("fake codex: no {other}")),
        };
        let reply = match result {
            Ok(r) => json!({ "id": id, "result": r }),
            Err(e) => json!({ "id": id, "error": { "code": -32000, "message": e } }),
        };
        let _ = writeln!(out, "{reply}");
        for n in notes {
            let _ = writeln!(out, "{n}");
        }
        let _ = out.flush();
    }
    0
}

fn tool_call(state: &mut Value, params: &Value) -> Value {
    let server = params["server"].as_str().unwrap_or_default();
    let tool = params["tool"].as_str().unwrap_or_default();
    let args = &params["arguments"];
    let ok = |v: Value| json!({ "content": [ { "type": "text", "text": v.to_string() } ], "structuredContent": v, "isError": false });
    match tool {
        "t3_environment_read" => {
            let label = state["serverLabels"][server].as_str().unwrap_or("Unknown");
            ok(json!({ "environmentId": format!("env-{server}"), "label": label }))
        }
        "t3_thread_group" => {
            let tid = args["threadId"].as_str().unwrap_or_default();
            if let Some(list) = state["threads"].as_array_mut() {
                for t in list.iter_mut().filter(|t| t["threadId"] == tid) {
                    if args["action"] == "group" {
                        if t["group"].get("id").is_some() {
                            return json!({ "content": [ { "type": "text", "text": "already in another group" } ], "isError": true });
                        }
                        t["group"] = args["group"].clone();
                    } else {
                        t["group"] = Value::Null;
                    }
                }
            }
            save(state);
            ok(json!({ "threadId": tid, "action": args["action"] }))
        }
        "t3_thread_list" => ok(json!({ "threads": state["threads"], "nextCursor": null })),
        "t3_project_list" => ok(
            json!({ "projects": [ { "id": "proj-1", "title": "Demo", "workspaceRoot": "/tmp/demo" } ], "nextCursor": null }),
        ),
        "t3_thread_read" => {
            let tid = args["threadId"].as_str().unwrap_or_default();
            ok(json!({ "thread": thread_by_id(state, tid), "items": [] }))
        }
        "t3_thread_send" => ok(json!({ "delivery": args["mode"], "runId": "run-1" })),
        "t3_thread_interrupt" => ok(json!({ "interrupted": true })),
        "t3_thread_organize" => ok(json!({ "ok": true })),
        "t3_thread_configure" => ok(json!({ "modelSelection": state["config"] })),
        "t3_thread_launch" => ok(json!({ "threadId": "t3-mcp-new", "projectId": args["projectId"], "runId": "run-m" })),
        _ => json!({ "content": [ { "type": "text", "text": "no such tool" } ], "isError": true }),
    }
}
