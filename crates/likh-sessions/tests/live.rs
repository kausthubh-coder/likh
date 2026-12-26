//! Read-only checks against the programs installed on this computer. Ignored
//! by default; run with `cargo test --test live -- --ignored --nocapture`.
//! They print counts and field names only, never titles or messages, and call
//! no write tool.

use likh_sessions::{Programs, Sessions};
use serde_json::{Value, json};

fn read(sessions: &mut Sessions, tool: &str, args: Value) -> Value {
    assert_eq!(sessions.approval(tool, &args), Ok(None), "{tool} must be a read");
    let items = sessions.execute(tool, &args).unwrap_or_else(|e| panic!("{tool}: {e}"));
    serde_json::from_str(items[0]["text"].as_str().expect("text")).expect("json")
}

fn keys(v: &Value) -> Vec<String> {
    v.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default()
}

#[test]
#[ignore]
fn live_programs_are_found() {
    let p = Programs::detect();
    println!("t3 found: {}  codex found: {}  claude found: {}", p.t3.is_some(), p.codex.is_some(), p.claude.is_some());
    assert!(p.t3.is_some() || p.codex.is_some() || p.claude.is_some());
}

/// Set LIKH_LIVE_T3_PROJECT to a folder inside a T3 project.
#[test]
#[ignore]
fn live_t3_cli_lists_one_project() {
    let Ok(project) = std::env::var("LIKH_LIVE_T3_PROJECT") else {
        println!("skipped: LIKH_LIVE_T3_PROJECT is not set");
        return;
    };
    let mut sessions = Sessions::new();
    let out = read(&mut sessions, "t3_threads", json!({ "project": project, "limit": 3 }));
    println!(
        "t3 threads total={} needInput={} rowFields={:?}",
        out["total"],
        out["needInput"],
        out["threads"].get(0).map(keys)
    );
    assert!(out["total"].as_u64().is_some());
}

#[test]
#[ignore]
fn live_t3_status_reports_routes() {
    let mut sessions = Sessions::new();
    let out = read(&mut sessions, "t3_status", json!({}));
    println!("t3 cliVersion={} mcpThroughCodex.connected={}", out["cliVersion"], out["mcpThroughCodex"]["connected"]);
    println!("why: {}", out["mcpThroughCodex"]["why"]);
}

#[test]
#[ignore]
fn live_codex_lists_threads() {
    let mut sessions = Sessions::new();
    let out = read(&mut sessions, "codex_threads", json!({ "limit": 3 }));
    let rows = out["codexThreads"].as_array().cloned().unwrap_or_default();
    println!("codex threads returned={} more={} rowFields={:?}", rows.len(), out["more"], rows.first().map(keys));
    sessions.reset();
    assert!(!sessions.codex_running());
}

#[test]
#[ignore]
fn live_claude_lists_sessions() {
    let mut sessions = Sessions::new();
    let out = read(&mut sessions, "claude_sessions", json!({}));
    let rows = out["claudeSessions"].as_array().cloned().unwrap_or_default();
    let kinds: Vec<&str> = rows.iter().filter_map(|r| r["kind"].as_str()).collect();
    println!("claude sessions total={} kinds={kinds:?} rowFields={:?}", out["total"], rows.first().map(keys));
}
