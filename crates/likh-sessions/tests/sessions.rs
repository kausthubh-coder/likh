//! End to end through the public API, against the fake t3, codex app-server
//! and claude in `fake/` (disposable state; nothing real is touched).

use likh_sessions::{Programs, Sessions};
use serde_json::{Value, json};
use std::path::PathBuf;

const T3_SERVER_OTHER: &str = "t3-laptop";

struct Lab {
    dir: PathBuf,
    sessions: Sessions,
}

fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

fn default_state() -> Value {
    json!({
        "label": "Fake Box",
        "threads": [
            { "threadId": "th-a", "projectId": "proj-1", "title": "Audio fix", "status": "running", "activeRunId": "run-1",
              "pendingRequestCount": 0, "waitingForInput": false, "providerInstanceId": "codex", "model": "gpt-6",
              "link": "t3://th-a", "group": null, "updatedAt": "2026-12-20T10:00:00Z" },
            { "threadId": "th-b", "projectId": "proj-1", "title": "Audio test", "status": "completed", "activeRunId": null,
              "pendingRequestCount": 0, "waitingForInput": false, "providerInstanceId": "claudeAgent", "model": "opus",
              "link": "t3://th-b", "group": { "id": "g-old", "name": "Old" }, "updatedAt": "2026-12-20T09:00:00Z" },
            { "threadId": "th-c", "projectId": "proj-1", "title": "Installer", "status": "waiting", "activeRunId": "run-9",
              "pendingRequestCount": 1, "waitingForInput": true, "providerInstanceId": "codex", "model": "gpt-6",
              "link": "t3://th-c", "group": null, "updatedAt": "2026-12-20T08:00:00Z" }
        ],
        "messages": [
            { "role": "user", "runId": "r1", "text": "Why is the Windows test blocked?" },
            { "role": "assistant", "runId": "r1", "text": "x".repeat(5000) }
        ],
        "config": { "instanceId": "codex", "model": "gpt-6", "options": [] },
        "mcpServers": [
            { "name": T3_SERVER_OTHER, "tools": { "t3_thread_group": {} }, "authStatus": "oAuth" },
            { "name": "t3", "tools": { "t3_thread_group": {} }, "authStatus": "oAuth" },
            { "name": "rea", "tools": { "analyze": {} }, "authStatus": "unsupported" }
        ],
        "serverLabels": { "t3-laptop": "Laptop", "t3": "Fake Box" },
        "codexThreads": [
            { "id": "cx-1", "name": null, "preview": "Refactor the parser", "cwd": "/tmp", "status": { "type": "notLoaded" }, "updatedAt": 1 }
        ],
        "codexMeta": { "cx-1": { "id": "cx-1", "preview": "Refactor the parser", "cwd": "/tmp", "status": { "type": "notLoaded" } } },
        "codexTurns": { "cx-1": [ { "id": "t-old", "status": "inProgress", "items": [] } ] },
        "claudeAgents": [
            { "sessionId": "11111111-1111-4111-8111-111111111111", "name": "Terminal work", "kind": "interactive", "status": "busy", "cwd": "/tmp", "pid": 11, "startedAt": 1 },
            { "sessionId": "22222222-2222-4222-8222-222222222222", "name": "Nightly job", "kind": "background", "status": "busy", "cwd": "/tmp", "pid": 22, "startedAt": 2 }
        ]
    })
}

fn lab(name: &str) -> Lab {
    lab_with(name, |p| p)
}

fn lab_with(name: &str, adjust: impl FnOnce(Programs) -> Programs) -> Lab {
    let dir = std::env::temp_dir().join(format!("likh-sessions-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("lab dir");
    let dir = std::fs::canonicalize(&dir).expect("canonical lab dir");
    let fake = env!("CARGO_BIN_EXE_likh-sessions-fake");
    for role in ["t3", "codex", "claude"] {
        std::fs::copy(fake, dir.join(exe(role))).expect("copy fake");
    }
    std::fs::write(dir.join("state.json"), default_state().to_string()).expect("state");
    let programs = adjust(Programs {
        t3: Some(dir.join(exe("t3"))),
        codex: Some(dir.join(exe("codex"))),
        claude: Some(dir.join(exe("claude"))),
        t3_mcp_server: None,
    });
    Lab { sessions: Sessions::with_programs(programs), dir }
}

impl Lab {
    fn calls(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.join("calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    fn cli_calls(&self, role: &str) -> Vec<Value> {
        self.calls().into_iter().filter(|c| c["role"] == role).collect()
    }

    /// Requests Likh sent to the fake Codex app-server for this MCP tool.
    fn mcp_calls(&self, tool: &str) -> Vec<Value> {
        self.calls()
            .into_iter()
            .filter(|c| c["message"]["method"] == "mcpServer/tool/call" && c["message"]["params"]["tool"] == tool)
            .map(|c| c["message"]["params"].clone())
            .collect()
    }

    fn edit_state(&self, f: impl FnOnce(&mut Value)) {
        let path = self.dir.join("state.json");
        let mut state: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read state")).expect("parse state");
        f(&mut state);
        std::fs::write(path, state.to_string()).expect("write state");
    }

    fn approve(&self, name: &str, args: &Value) -> String {
        match self.sessions.approval(name, args) {
            Ok(Some(text)) => text,
            other => panic!("{name} should ask for approval, got {other:?}"),
        }
    }

    fn run(&mut self, name: &str, args: &Value) -> Value {
        let items = self.sessions.execute(name, args).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["type"], "inputText");
        serde_json::from_str(items[0]["text"].as_str().expect("text")).expect("tool text is JSON")
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.sessions.reset();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn tools_are_codex_dynamic_tool_specs() {
    let tools = Sessions::tools();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(
        names,
        vec![
            "t3_status",
            "t3_projects",
            "t3_threads",
            "t3_thread_read",
            "t3_thread_start",
            "t3_thread_send",
            "t3_thread_configure",
            "t3_thread_group",
            "t3_thread_interrupt",
            "t3_thread_organize",
            "codex_threads",
            "codex_thread_read",
            "codex_start",
            "codex_send",
            "codex_interrupt",
            "claude_sessions",
            "claude_start",
            "claude_resume",
            "claude_stop"
        ]
    );
    for tool in &tools {
        assert_eq!(tool["type"], "function");
        assert!(tool["description"].as_str().is_some_and(|d| d.len() > 20));
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }
}

#[test]
fn reads_need_no_approval_and_come_back_concise() {
    let mut lab = lab("reads");
    let args = json!({ "project": lab.dir });
    assert_eq!(lab.sessions.approval("t3_threads", &args), Ok(None));
    let out = lab.run("t3_threads", &args);
    assert_eq!(out["total"], 3);
    assert_eq!(out["needInput"], 1);
    assert_eq!(out["threads"][1]["group"], "Old");
    assert_eq!(out["threads"][2]["status"], "needs input");
    let argv = &lab.cli_calls("t3")[0]["argv"];
    assert_eq!(argv, &json!(["thread", "list", format!("--project={}", lab.dir.display()), "--json"]));

    let read = lab.run("t3_thread_read", &json!({ "threadId": "th-a", "messages": 2 }));
    assert_eq!(read["activeRunId"], "run-1");
    assert_eq!(read["messages"][0]["text"], "Why is the Windows test blocked?");
    assert_eq!(read["messages"][1]["text"].as_str().map(|t| t.chars().count()), Some(1200));
    assert_eq!(
        lab.cli_calls("t3").last().map(|c| c["argv"].clone()),
        Some(json!(["thread", "show", "th-a", "--messages=2", "--json"]))
    );
}

#[test]
fn a_bad_argument_never_reaches_a_program() {
    let mut lab = lab("badargs");
    for (tool, args) in [
        ("t3_thread_read", json!({ "threadId": "--help" })),
        ("t3_thread_read", json!({ "threadId": "th-a; rm -rf /" })),
        ("t3_threads", json!({ "project": "../other" })),
        ("t3_threads", json!({ "project": "-p" })),
        ("t3_thread_read", json!({ "threadId": "th-a", "shell": "ls" })),
        ("claude_sessions", json!({ "cwd": "relative" })),
    ] {
        assert!(lab.sessions.execute(tool, &args).is_err(), "{tool} {args}");
    }
    assert!(
        lab.sessions
            .approval("t3_thread_start", &json!({ "project": "proj-1", "prompt": "x", "options": { "a": "b --evil" } }))
            .is_err()
    );
    assert!(lab.sessions.execute("no_such_tool", &json!({})).is_err());
    assert!(lab.calls().is_empty(), "nothing was run: {:?}", lab.calls());
}

#[test]
fn start_needs_approval_and_the_prompt_goes_over_stdin() {
    let mut lab = lab("start");
    let prompt = "--model=evil\nThen $(rm -rf ~) and `x`";
    let args = json!({ "project": lab.dir, "prompt": prompt, "title": "--provider=evil" });
    assert_eq!(
        lab.sessions.execute("t3_thread_start", &args),
        Err("This needs the person's approval first: call approval and show its text.".to_string())
    );
    let text = lab.approve("t3_thread_start", &args);
    assert!(text.contains(&lab.dir.display().to_string()), "{text}");
    assert!(text.contains("--model=evil"), "the card shows the prompt: {text}");
    let out = lab.run("t3_thread_start", &args);
    assert_eq!(out["threadId"], "t3-new-1");
    let start = lab.cli_calls("t3").into_iter().find(|c| c["argv"][1] == "start").expect("start call");
    assert_eq!(
        start["argv"],
        json!(["thread", "start", "--json", "--title=--provider=evil", lab.dir.display().to_string(), "-"])
    );
    assert_eq!(start["stdin"], prompt);
    // One approval, one launch.
    assert!(lab.sessions.execute("t3_thread_start", &args).is_err());
    let starts = lab.cli_calls("t3").into_iter().filter(|c| c["argv"][1] == "start").count();
    assert_eq!(starts, 1);
}

#[test]
fn a_change_the_caller_did_not_name_still_voids_the_approval() {
    let mut lab = lab("fingerprint");
    // No runId given: only the approval's snapshot can catch the new run.
    let steer = json!({ "threadId": "th-a", "message": "faster", "mode": "steer" });
    lab.approve("t3_thread_send", &steer);
    lab.edit_state(|s| s["threads"][0]["activeRunId"] = json!("run-2"));
    let err = lab.sessions.execute("t3_thread_send", &steer).expect_err("new run");
    assert!(err.starts_with("Not done: the target changed"), "{err}");

    // Approved as a queued turn; then the thread asks a question. Sending now
    // through the CLI would turn the message into the answer.
    let queue = json!({ "threadId": "th-a", "message": "next task", "mode": "queue" });
    lab.approve("t3_thread_send", &queue);
    lab.edit_state(|s| s["threads"][0]["pendingRequestCount"] = json!(1));
    let err = lab.sessions.execute("t3_thread_send", &queue).expect_err("question arrived");
    assert!(err.starts_with("Not done: the target changed"), "{err}");

    assert!(lab.mcp_calls("t3_thread_send").is_empty());
    assert!(lab.cli_calls("t3").iter().all(|c| c["argv"][1] != "send"));
}

#[test]
fn a_steer_is_refused_when_the_run_changed_after_approval() {
    let mut lab = lab("stale");
    let args = json!({ "threadId": "th-a", "message": "use the other mic", "mode": "steer", "runId": "run-1" });
    let text = lab.approve("t3_thread_send", &args);
    assert!(text.contains("run-1") && text.contains("use the other mic"), "{text}");
    lab.edit_state(|s| s["threads"][0]["activeRunId"] = json!("run-2"));
    let err = lab.sessions.execute("t3_thread_send", &args).expect_err("stale");
    assert!(err.starts_with("Not done:"), "{err}");
    assert!(lab.mcp_calls("t3_thread_send").is_empty());

    lab.edit_state(|s| s["threads"][0]["activeRunId"] = json!("run-1"));
    lab.approve("t3_thread_send", &args);
    lab.run("t3_thread_send", &args);
    let sent = lab.mcp_calls("t3_thread_send");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["server"], "t3", "this machine's T3, not {T3_SERVER_OTHER}");
    assert_eq!(sent[0]["arguments"]["mode"], "steer");
    assert_eq!(sent[0]["arguments"]["message"], "use the other mic");
    assert!(sent[0]["arguments"]["clientRequestId"].as_str().is_some_and(|id| id.len() == 36));
}

#[test]
fn queue_never_answers_a_waiting_question_by_accident() {
    let mut lab = lab("queue");
    // th-a waits on nothing: the CLI queues it.
    let idle = json!({ "threadId": "th-a", "message": "next: add a test", "mode": "queue" });
    assert!(lab.approve("t3_thread_send", &idle).contains("after the current run finishes"));
    lab.run("t3_thread_send", &idle);
    let send = lab.cli_calls("t3").into_iter().find(|c| c["argv"][1] == "send").expect("cli send");
    assert_eq!(send["argv"], json!(["thread", "send", "th-a", "-", "--json"]));
    assert_eq!(send["stdin"], "next: add a test");

    // th-c waits on a question: queue goes through MCP with mode queue, which
    // T3 does not treat as the answer.
    let waiting = json!({ "threadId": "th-c", "message": "later", "mode": "queue" });
    lab.approve("t3_thread_send", &waiting);
    lab.run("t3_thread_send", &waiting);
    assert_eq!(lab.mcp_calls("t3_thread_send")[0]["arguments"]["mode"], "queue");

    // answer only when exactly one question waits.
    assert!(
        lab.sessions
            .approval("t3_thread_send", &json!({ "threadId": "th-a", "message": "yes", "mode": "answer" }))
            .is_err()
    );
    let answer = json!({ "threadId": "th-c", "message": "yes", "mode": "answer" });
    assert!(lab.approve("t3_thread_send", &answer).starts_with("Answer the question"));
}

#[test]
fn grouping_refuses_silent_moves_and_reads_every_member_back() {
    let mut lab = lab("group");
    let plain = json!({ "threadIds": ["th-a", "th-b"], "action": "group", "group": { "name": "Audio" } });
    let err = lab.sessions.approval("t3_thread_group", &plain).expect_err("th-b is in Old");
    assert!(err.contains("\"Old\""), "{err}");

    let moving = json!({ "threadIds": ["th-a", "th-b"], "action": "group", "group": { "name": "Audio", "icon": { "name": "mic", "color": "teal" } }, "move": true });
    let text = lab.approve("t3_thread_group", &moving);
    assert!(text.contains("new T3 group \"Audio\"") && text.contains("moving out of \"Old\""), "{text}");
    let out = lab.run("t3_thread_group", &moving);
    assert_eq!(out["failed"], json!([]));
    assert_eq!(
        out["changed"],
        json!([{ "threadId": "th-a", "verified": true }, { "threadId": "th-b", "verified": true }])
    );
    assert_eq!(out["undo"][1]["previousGroup"]["id"], "g-old");

    let calls = lab.mcp_calls("t3_thread_group");
    let actions: Vec<(String, String)> = calls
        .iter()
        .map(|c| {
            (
                c["arguments"]["threadId"].as_str().unwrap_or("").into(),
                c["arguments"]["action"].as_str().unwrap_or("").into(),
            )
        })
        .collect();
    assert_eq!(
        actions,
        vec![("th-a".into(), "group".into()), ("th-b".into(), "ungroup".into()), ("th-b".into(), "group".into())]
    );
    let group = &calls[0]["arguments"]["group"];
    assert_eq!(group["icon"], json!({ "kind": "lucide", "name": "mic", "color": "teal" }));
    assert_eq!(group["id"], calls[2]["arguments"]["group"]["id"], "one shared group id");
    assert!(group.get("existing").is_none());
    assert!(calls.iter().all(|c| c["server"] == "t3"));

    // Nothing left to do is an error, not a silent success.
    let again = json!({ "threadIds": ["th-a"], "action": "group", "group": { "id": group["id"], "name": "Audio" } });
    assert!(lab.sessions.approval("t3_thread_group", &again).is_err());
}

#[test]
fn interrupt_targets_the_run_that_was_approved() {
    let mut lab = lab("interrupt");
    assert!(lab.sessions.approval("t3_thread_interrupt", &json!({ "threadId": "th-b" })).is_err());
    assert!(lab.sessions.approval("t3_thread_interrupt", &json!({ "threadId": "th-a", "runId": "run-0" })).is_err());
    let args = json!({ "threadId": "th-a", "runId": "run-1" });
    assert!(lab.approve("t3_thread_interrupt", &args).contains("Interrupt run run-1"));
    lab.run("t3_thread_interrupt", &args);
    let call = &lab.mcp_calls("t3_thread_interrupt")[0];
    assert_eq!(call["arguments"]["runId"], "run-1");
    assert_eq!(call["arguments"]["threadId"], "th-a");
}

#[test]
fn the_mcp_route_must_prove_it_is_this_machine() {
    let lab = lab("identity");
    lab.edit_state(|s| s["serverLabels"]["t3"] = json!("Someone else"));
    let err = lab
        .sessions
        .approval("t3_thread_organize", &json!({ "threadId": "th-a", "action": "pin" }))
        .expect_err("no match");
    assert!(err.contains("none of Codex's T3 MCP servers is this machine's T3"), "{err}");
    assert!(lab.mcp_calls("t3_thread_organize").is_empty());
}

#[test]
fn without_the_cli_t3_works_through_a_named_mcp_server_only() {
    let mut nameless = lab_with("nocli", |p| Programs { t3: None, ..p });
    let err = nameless.sessions.execute("t3_threads", &json!({ "project": "proj-1" })).expect_err("unproven");
    assert!(err.contains("LIKH_T3_MCP_SERVER"), "{err}");
    drop(nameless);

    let mut named = lab_with("named", |p| Programs { t3: None, t3_mcp_server: Some("t3".into()), ..p });
    let out = named.run("t3_threads", &json!({ "project": "proj-1" }));
    assert_eq!(out["total"], 3);
    assert_eq!(named.mcp_calls("t3_thread_list")[0]["arguments"]["projectId"], "proj-1");
    let projects = named.run("t3_projects", &json!({}));
    assert_eq!(projects["projects"][0]["projectId"], "proj-1");
}

#[test]
fn codex_writes_only_touch_sessions_likh_started() {
    let mut lab = lab("codex");
    let list = lab.run("codex_threads", &json!({ "limit": 5 }));
    assert_eq!(list["codexThreads"][0]["threadId"], "cx-1");
    assert_eq!(list["codexThreads"][0]["startedByLikh"], false);
    let err = lab
        .sessions
        .approval("codex_send", &json!({ "threadId": "cx-1", "message": "hi", "mode": "steer" }))
        .expect_err("not owned");
    assert!(err.contains("wasn't started by Likh"), "{err}");

    let start = json!({ "cwd": lab.dir, "prompt": "Add a README" });
    assert!(lab.approve("codex_start", &start).contains("without asking"));
    let started = lab.run("codex_start", &start);
    assert_eq!(started["threadId"], "codex-new-1");
    assert_eq!(started["turnId"], "turn-1");

    let read = lab.run("codex_thread_read", &json!({ "threadId": "codex-new-1" }));
    assert_eq!(read["activeTurnId"], "turn-1");
    assert_eq!(read["startedByLikh"], true);
    assert_eq!(read["messages"][0]["text"], "Add a README");

    let busy = lab
        .sessions
        .approval("codex_send", &json!({ "threadId": "codex-new-1", "message": "more", "mode": "start" }))
        .expect_err("busy");
    assert!(busy.contains("busy with turn turn-1"), "{busy}");
    let wrong = lab.sessions.approval(
        "codex_send",
        &json!({ "threadId": "codex-new-1", "message": "more", "mode": "steer", "turnId": "turn-0" }),
    );
    assert!(wrong.is_err());
    let steer = json!({ "threadId": "codex-new-1", "message": "use tabs", "mode": "steer", "turnId": "turn-1" });
    lab.approve("codex_send", &steer);
    assert_eq!(lab.run("codex_send", &steer)["steered"], true);

    let stop = json!({ "threadId": "codex-new-1", "turnId": "turn-1" });
    lab.approve("codex_interrupt", &stop);
    lab.run("codex_interrupt", &stop);
    let after = lab.run("codex_thread_read", &json!({ "threadId": "codex-new-1" }));
    assert_eq!(after["activeTurnId"], Value::Null);

    let sent: Vec<Value> =
        lab.calls().into_iter().filter(|c| c["role"] == "codex").map(|c| c["message"].clone()).collect();
    let thread_start = sent.iter().find(|m| m["method"] == "thread/start").expect("thread/start");
    assert_eq!(thread_start["params"]["sandbox"], "workspace-write");
    assert_eq!(thread_start["params"]["cwd"], json!(lab.dir));
    let steer_call = sent.iter().find(|m| m["method"] == "turn/steer").expect("turn/steer");
    assert_eq!(steer_call["params"]["expectedTurnId"], "turn-1");
    // Codex asked the client to approve a command; Likh declined it.
    let declined = sent.iter().find(|m| m["id"] == 9001).expect("reply to the approval request");
    assert_eq!(declined["error"]["code"], -32601);
}

#[test]
fn claude_sessions_stop_only_background_and_resume_only_stopped() {
    let mut lab = lab("claude");
    let list = lab.run("claude_sessions", &json!({}));
    assert_eq!(list["total"], 2);
    assert_eq!(list["claudeSessions"][0]["kind"], "interactive");
    assert!(list["claudeSessions"][0].get("pid").is_none());

    let terminal = "11111111-1111-4111-8111-111111111111";
    let background = "22222222-2222-4222-8222-222222222222";
    assert!(lab.sessions.approval("claude_stop", &json!({ "sessionId": terminal })).is_err());
    let resume_running = json!({ "sessionId": background, "cwd": lab.dir, "prompt": "go" });
    assert!(lab.sessions.approval("claude_resume", &resume_running).is_err());

    let stop = json!({ "sessionId": background });
    assert!(lab.approve("claude_stop", &stop).contains("Nightly job"));
    lab.run("claude_stop", &stop);

    let start = json!({ "cwd": lab.dir, "prompt": "-p --dangerously-skip-permissions", "name": "Docs pass" });
    lab.approve("claude_start", &start);
    lab.run("claude_start", &start);

    let resume = json!({ "sessionId": "33333333-3333-4333-8333-333333333333", "cwd": lab.dir, "prompt": "continue" });
    lab.approve("claude_resume", &resume);
    lab.run("claude_resume", &resume);

    let argvs: Vec<(Value, Value)> = lab
        .cli_calls("claude")
        .into_iter()
        .filter(|c| c["argv"][0] != "agents")
        .map(|c| {
            // Windows can omit the verbatim prefix from a child's current directory.
            let actual = std::fs::canonicalize(c["cwd"].as_str().expect("recorded working directory"))
                .expect("resolve child cwd");
            (c["argv"].clone(), json!(actual))
        })
        .collect();
    let dir = json!(lab.dir.display().to_string());
    assert_eq!(argvs[0].0, json!(["stop", background]));
    assert_eq!(argvs[1], (json!(["--bg", "--name=Docs pass", "--", "-p --dangerously-skip-permissions"]), dir.clone()));
    assert_eq!(argvs[2], (json!(["--bg", "--resume", "33333333-3333-4333-8333-333333333333", "--", "continue"]), dir));
}

#[test]
fn reset_drops_pending_approvals_and_the_idle_app_server() {
    let mut lab = lab("reset");
    let args = json!({ "threadId": "th-a", "action": "pin" });
    lab.approve("t3_thread_organize", &args);
    assert!(lab.sessions.codex_running());
    lab.sessions.reset();
    assert!(!lab.sessions.codex_running());
    assert!(lab.sessions.execute("t3_thread_organize", &args).is_err());
    assert!(lab.mcp_calls("t3_thread_organize").is_empty());
}

#[test]
fn reset_keeps_an_app_server_whose_owned_turn_is_running() {
    let mut lab = lab("keep");
    let start = json!({ "cwd": lab.dir, "prompt": "long job" });
    lab.approve("codex_start", &start);
    lab.run("codex_start", &start);
    lab.sessions.reset();
    assert!(lab.sessions.codex_running(), "stopping it would end the turn");
}

#[test]
fn sessions_can_move_to_a_dedicated_worker_thread() {
    fn send<T: Send>() {}
    send::<Sessions>();
    let handle = std::thread::spawn(|| {
        let mut lab = lab("worker");
        lab.run("t3_threads", &json!({ "project": "proj-1" }))["total"].clone()
    });
    assert_eq!(handle.join().ok(), Some(json!(3)));
}

#[test]
fn end_live_does_not_cancel_an_approved_coding_turn() {
    let mut lab = lab("reconnect");
    let pool = likh_sessions::Jobs::default();
    let programs = || Programs { t3: None, codex: None, claude: None, t3_mcp_server: None };
    lab.sessions = std::mem::take(&mut lab.sessions).with_jobs(pool.clone());
    let start = json!({"cwd":lab.dir,"prompt":"keep working after the call"});
    lab.approve("codex_start", &start);
    let started = lab.run("codex_start", &start);
    let stop = json!({"threadId":started["threadId"],"turnId":started["turnId"]});
    lab.approve("codex_interrupt", &stop);
    lab.sessions.reset();
    lab.sessions = Sessions::with_programs(programs()).with_jobs(pool.clone());
    assert_eq!(pool.running(), 1);
    // This call has no executable, so steering can only work via the original server.
    assert!(lab.sessions.execute("codex_interrupt", &stop).is_err(), "no approvals cross the boundary");
    let steer =
        json!({"threadId":started["threadId"],"turnId":started["turnId"],"message":"focus on tests","mode":"steer"});
    lab.approve("codex_send", &steer);
    assert_eq!(lab.run("codex_send", &steer)["steered"], true);
    assert_eq!(pool.running(), 0);
    lab.approve("codex_interrupt", &stop);
    lab.run("codex_interrupt", &stop);
    lab.sessions = Sessions::with_programs(programs());
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while pool.running() != 0 && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(pool.running(), 0, "finished sessions release their app-server");
}

#[test]
fn a_stopped_call_cannot_write_even_with_prior_approval() {
    let mut lab = lab("stopped");
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    lab.sessions = std::mem::take(&mut lab.sessions).with_cancellation(flag.clone());
    let start = json!({"cwd":lab.dir,"prompt":"never start this job"});
    lab.approve("codex_start", &start);
    flag.store(true, std::sync::atomic::Ordering::Release);
    assert!(lab.sessions.execute("codex_start", &start).is_err());
    assert!(!lab.sessions.codex_running());
}
