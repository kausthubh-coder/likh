//! Steer, queue and interrupt a *running* turn through Likh's `Sessions`
//! dispatcher, against the real installed `t3 serve` on a disposable data
//! folder. The only fake is the provider at the bottom:
//! `fake/codex-app-server.py` is a synthetic `codex app-server` peer (no account, no network) that keeps a
//! turn whose text contains "HOLD" in progress until T3 steers it with
//! "FINISH" or interrupts it, and logs every turn/start, turn/steer and
//! turn/interrupt T3 sends to it.
//!
//! ```sh
//! sh scripts/verify-live-t3.sh
//! ```

use likh_t3::*;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

struct Iso {
    dir: PathBuf,
    t3: PathBuf,
    origin: Origin,
}

fn iso() -> Iso {
    let dir = PathBuf::from(std::env::var("LIKH_T3_ISO").expect("set LIKH_T3_ISO to the .iso folder"));
    let t3 = PathBuf::from(std::env::var("LIKH_T3_BIN").expect("set LIKH_T3_BIN to the t3 binary"));
    assert!(dir.ends_with(".iso"), "LIKH_T3_ISO must be the lab's own .iso folder");
    let origin = locate::local_origin(&dir.join("t3home")).expect("the disposable server is running");
    assert!(origin.is_loopback());
    Iso { dir, t3, origin }
}

impl Iso {
    /// `t3 <args> --base-dir <iso>` with the disposable HOME; never the real one.
    fn t3(&self, args: &[&str]) -> String {
        let mut command = Command::new(&self.t3);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let out = command
            .env_clear()
            .env("HOME", self.dir.join("home"))
            .env("T3CODE_HOME", self.dir.join("t3home"))
            .env("PATH", "/usr/bin:/bin")
            .args(args)
            .arg("--base-dir")
            .arg(self.dir.join("t3home"))
            .output()
            .expect("run t3");
        assert!(out.status.success(), "t3 {args:?} failed");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn pairing_code(&self) -> String {
        let out = self.t3(&["auth", "pairing", "create", "--json", "--ttl", "5m", "--label", "likh-t3 test"]);
        let v: Value = serde_json::from_str(out.trim()).expect("pairing json");
        v["credential"].as_str().expect("credential").to_string()
    }

    fn project(&self, client: &mut T3Client) -> ProjectId {
        if let Some(p) = client.projects().expect("projects").into_iter().next() {
            return p.id;
        }
        let folder = self.dir.join("project");
        std::fs::create_dir_all(&folder).expect("project folder");
        self.t3(&["project", "add", folder.to_str().expect("utf8"), "--title", "iso"]);
        client.projects().expect("projects")[0].id.clone()
    }
}

/// The person approves on T3's approval page, giving `access`.
fn person_approves(iso: &Iso, authorize_url: &str, access: &str) {
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).build().into();
    let response = agent.get(authorize_url).call().expect("authorize");
    assert_eq!(response.status().as_u16(), 302);
    let location = response.headers()["location"].to_str().expect("location");
    assert!(location.starts_with("/connect-agent?"), "T3 sends the browser to its approval page");

    let query = authorize_url.split_once('?').expect("query").1;
    let mut authorization = serde_json::Map::new();
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').expect("pair");
        let v = percent_decode(v);
        authorization.insert(k.to_string(), json!(v));
    }
    let decision = json!({ "_tag": "pairing-code", "access": access, "code": iso.pairing_code() });
    let mut response = agent
        .post(&format!("{}/oauth/mcp/decision", iso.origin))
        .send_json(json!({ "authorization": authorization, "decision": decision }))
        .expect("decision");
    assert_eq!(response.status().as_u16(), 200);
    let body: Value = serde_json::from_str(&response.body_mut().read_to_string().expect("body")).expect("json");
    let redirect = body["redirectTo"].as_str().expect("redirectTo").to_string();
    assert!(redirect.starts_with("http://127.0.0.1:"), "back to Likh's loopback port");
    let mut back = agent.get(&redirect).call().expect("loopback");
    let page = back.body_mut().read_to_string().expect("page");
    assert!(page.contains("Likh"));
}

fn percent_decode(v: &str) -> String {
    let mut out = Vec::new();
    let b = v.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(&v[i + 1..i + 3], 16).expect("hex"));
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).expect("utf8")
}

fn sign_in(iso: &Iso, access: &str) -> Result<Credential> {
    let sign_in = SignIn::start(&iso.origin, "Likh test").expect("start");
    let url = sign_in.authorize_url().to_string();
    assert!(!url.contains("code_verifier"), "the verifier never leaves the process");
    std::thread::scope(|s| {
        s.spawn(|| person_approves(iso, &url, access));
        sign_in.finish(Duration::from_secs(30))
    })
}

/// What the synthetic Codex peer saw, one JSON object per line.
fn peer_log() -> Vec<Value> {
    let path = std::env::var("LIKH_FAKE_CODEX_LOG").expect("set LIKH_FAKE_CODEX_LOG");
    std::fs::read_to_string(path).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

fn peer_calls(method: &str) -> Vec<Value> {
    peer_log().into_iter().filter(|e| e["method"] == method).map(|e| e["params"].clone()).collect()
}

fn input_text(params: &Value) -> String {
    params["input"].as_array().into_iter().flatten().filter_map(|i| i["text"].as_str()).collect::<Vec<_>>().join(" ")
}

fn wait_for<T>(what: &str, timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = probe() {
            println!("  {what}: {} ms", start.elapsed().as_millis());
            return v;
        }
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// One Live tool call the way the voice loop makes it: a write is refused
/// without approval, approval returns the question, execute spends it.
fn live(tools: &mut likh_sessions::Sessions, name: &str, args: Value) -> std::result::Result<Value, String> {
    assert!(tools.execute(name, &args).is_err(), "{name} ran without approval");
    let question = tools.approval(name, &args)?.expect("a write asks first");
    println!("  approval for {name}: {question}");
    let answer = tools.execute(name, &args)?;
    assert!(tools.execute(name, &args).is_err(), "{name} approval was reusable");
    Ok(serde_json::from_str(answer[0]["text"].as_str().expect("text")).expect("json"))
}

#[test]
#[ignore = "needs the disposable T3 server from scripts/verify-live-t3.sh"]
fn steer_queue_interrupt_a_running_turn() {
    use likh_sessions::{Sessions, connection::Route};
    let iso = iso();
    let credential = sign_in(&iso, "auto").expect("approved");
    assert!(credential.can_operate());
    let mut client = T3Client::connect(&credential).expect("connect");
    let project = iso.project(&mut client);
    let mut tools = Sessions::new().with_t3(Route::connected(T3Client::connect(&credential).expect("native")));

    // 1. Start a thread whose first turn holds until told otherwise.
    let started = live(
        &mut tools,
        "t3_thread_start",
        json!({
            "project": project.as_str(), "title": "Likh run lab",
            "prompt": "HOLD: wait for steering", "provider": "codex", "model": "gpt-6-luna",
        }),
    )
    .expect("start");
    assert_eq!(started["started"], true, "{started}");
    let id = ThreadId::parse(started["threadId"].as_str().expect("threadId")).expect("id");
    // The run id as the voice model sees it: Sessions' own t3_thread_read.
    let mut seen = String::new();
    let run = wait_for("run active in T3", Duration::from_secs(30), || {
        let read = tools.execute("t3_thread_read", &json!({"threadId": id.as_str(), "messages": 2})).expect("read");
        let read: Value = serde_json::from_str(read[0]["text"].as_str().expect("text")).expect("json");
        let now = format!("{} {}", read["status"], read["activeRunId"]);
        if now != seen {
            println!("  thread: {now}");
            seen = now;
        }
        read["activeRunId"].as_str().map(str::to_string)
    });
    // T3 run ids carry the percent-encoded launch id: run:thread:mcp%3Alaunch%3A<hex>:ordinal:1.
    // Both id checks have to accept what T3 hands out, or steer/interrupt by run id can't work.
    let parsed = RunId::parse(&run);
    assert!(parsed.is_ok(), "likh-t3 RunId rejects T3's own run id {run}: {parsed:?}");
    assert_eq!(
        client.thread(&id, 1).expect("read").active_run_id.map(|r| r.as_str().to_string()),
        Some(run.clone()),
        "likh-t3 ThreadDetail drops T3's active run id"
    );
    wait_for("turn/start reached the peer", Duration::from_secs(10), || {
        (peer_calls("turn/start").len() == 1).then_some(())
    });
    assert!(input_text(&peer_calls("turn/start")[0]).contains("HOLD: wait for steering"));

    // 2. A steer naming a run that isn't the active one sends nothing.
    let stale = tools.approval(
        "t3_thread_send",
        &json!({
            "threadId": id.as_str(), "mode": "steer", "message": "wrong run", "runId": "run-not-this-one",
        }),
    );
    assert!(stale.as_ref().is_err_and(|e| e.contains("Nothing was sent")), "{stale:?}");

    // 3. Steer into the running turn; the peer must get turn/steer with the text.
    let steered = live(
        &mut tools,
        "t3_thread_send",
        json!({
            "threadId": id.as_str(), "mode": "steer", "message": "steer: also check the tests", "runId": run,
        }),
    )
    .expect("steer");
    println!("  steer result: {steered}");
    let steer = wait_for("turn/steer reached the peer", Duration::from_secs(10), || {
        peer_calls("turn/steer").into_iter().next()
    });
    assert!(input_text(&steer).contains("steer: also check the tests"), "{steer}");
    assert!(steer["expectedTurnId"].is_string(), "T3 pins the steer to the codex turn: {steer}");
    let d = client.thread(&id, 5).expect("read");
    assert_eq!(d.active_run_id.map(|r| r.as_str().to_string()), Some(run.clone()), "steer keeps the same run");

    // 4. Queue a follow-up while the run is still going: no new turn yet.
    let queued = live(
        &mut tools,
        "t3_thread_send",
        json!({
            "threadId": id.as_str(), "mode": "queue", "message": "queued: summarize afterwards", "runId": run,
        }),
    )
    .expect("queue");
    println!("  queue result: {queued}");
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(peer_calls("turn/start").len(), 1, "a queued prompt never starts a turn while one runs");
    assert!(peer_calls("turn/interrupt").is_empty(), "queue never interrupts");

    // 5. An approved interrupt is refused if the run changed underneath it.
    //    (Fingerprint is the run id; this one stays the same, so it goes through.)
    let interrupted = live(
        &mut tools,
        "t3_thread_interrupt",
        json!({
            "threadId": id.as_str(), "runId": run, "reason": "lab: stop the held turn",
        }),
    )
    .expect("interrupt");
    println!("  interrupt result: {interrupted}");
    let interrupt = wait_for("turn/interrupt reached the peer", Duration::from_secs(10), || {
        peer_calls("turn/interrupt").into_iter().next()
    });
    println!("  peer interrupt params: {interrupt}");

    // 6. After the interrupt, T3 runs the queued prompt as a new turn.
    let second = wait_for("queued prompt started as a new turn", Duration::from_secs(30), || {
        peer_calls("turn/start").get(1).cloned()
    });
    assert!(input_text(&second).contains("queued: summarize afterwards"), "{second}");
    let done = wait_for("thread idle again", Duration::from_secs(30), || {
        let d = client.thread(&id, 10).expect("read");
        (d.active_run_id.is_none() && d.status != "running").then_some(d)
    });
    println!("  final status: {}", done.status);
    for m in &done.messages {
        println!("    {}: {}", m.role, m.text);
    }
    let texts: Vec<&str> = done.messages.iter().map(|m| m.text.as_str()).collect();
    assert!(texts.iter().any(|t| t.starts_with("echo: ") && t.contains("queued: summarize afterwards")), "{texts:?}");

    // 7. Nothing runs now: steering or interrupting is refused before sending.
    let after = tools.approval("t3_thread_send", &json!({"threadId": id.as_str(), "mode": "steer", "message": "late"}));
    assert!(after.is_err(), "{after:?}");
    let after = tools.approval("t3_thread_interrupt", &json!({"threadId": id.as_str()}));
    assert!(after.is_err(), "{after:?}");
    assert_eq!(peer_calls("turn/steer").len(), 1);
    assert_eq!(peer_calls("turn/interrupt").len(), 1);
    assert!(!tools.codex_running(), "native route never starts a Codex app-server of Likh's own");
    revoke(&credential).expect("revoke");
}
