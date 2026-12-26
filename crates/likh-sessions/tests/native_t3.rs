//! The real T3 server, but a disposable one: `scripts/iso-server.sh` runs the
//! installed `t3 serve` with its own data folder and HOME under `.iso/`, on
//! loopback, no browser, no provider on PATH. Nothing here touches the
//! person's own T3, threads or sign-ins.
//!
//! ```sh
//! sh scripts/verify-live-t3.sh
//! ```
//!
//! The test plays the person on T3's approval page: it mints a pairing code
//! on the disposable server with `t3 auth pairing create` and submits T3's
//! own decision endpoint, as the page does. No turn ever starts: threads are
//! created without a message and steer/interrupt are refused before sending.

use likh_t3::*;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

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

enum Decision {
    Approve(&'static str),
    Deny,
}

/// What the person's browser does on T3's approval page.
fn person_answers(iso: &Iso, authorize_url: &str, decision: Decision) {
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
    let decision = match decision {
        Decision::Approve(access) => {
            json!({ "_tag": "pairing-code", "access": access, "code": iso.pairing_code() })
        }
        Decision::Deny => json!({ "_tag": "deny" }),
    };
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

fn sign_in(iso: &Iso, decision: Decision) -> Result<Credential> {
    let sign_in = SignIn::start(&iso.origin, "Likh test").expect("start");
    let url = sign_in.authorize_url().to_string();
    assert!(!url.contains("code_verifier"), "the verifier never leaves the process");
    std::thread::scope(|s| {
        s.spawn(|| person_answers(iso, &url, decision));
        sign_in.finish(Duration::from_secs(30))
    })
}

#[test]
#[ignore = "needs the disposable T3 server from scripts/iso-server.sh"]
fn native_t3_connection_end_to_end() {
    let iso = iso();

    // Declining on T3's page ends the sign-in with nothing granted.
    assert!(matches!(sign_in(&iso, Decision::Deny), Err(T3Error::Denied(_))));

    // Approving gives a 30-day bearer that can operate.
    let credential = sign_in(&iso, Decision::Approve("auto")).expect("approved");
    assert!(credential.can_operate(), "scope: {}", credential.scope());
    let days = (credential.expires_at_unix()
        - std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_secs())
        / 86_400;
    println!("signed in: scope={:?}, ~{days} days", credential.scope());

    let store = MemoryStore::default();
    store.save(&credential).expect("save");
    let mut client = connect_saved(&store, &iso.origin).expect("connect");
    let env = client.environment().expect("environment");
    println!("environment: version {}", env.server_version);

    let project = iso.project(&mut client);
    let all_before = client.threads(&ThreadQuery::new(ThreadScope::AllProjects)).expect("all projects");

    // An idle thread: no message, so no run.
    let mut new = NewThread::new(project.clone(), "likh-t3 idle thread").expect("new");
    new.model = Some(ModelChoice { provider: "claudeAgent".into(), model: "claude-haiku-5-5".into(), options: vec![] });
    let created = client.create_thread(&new).expect("create");
    // The same request id can't make a second thread.
    let again = client.create_thread(&new).expect("retry");
    assert_eq!(again.thread_id, created.thread_id);
    let id = created.thread_id.clone();
    let detail = client.thread(&id, 5).expect("read");
    assert_eq!(detail.status, "idle");
    assert_eq!(detail.active_run_id, None);
    assert!(detail.messages.is_empty());
    assert_eq!(detail.title, "likh-t3 idle thread");

    let all_after = client.threads(&ThreadQuery::new(ThreadScope::AllProjects)).expect("all projects");
    assert_eq!(all_after.threads.len(), all_before.threads.len() + 1);
    let mut in_project = ThreadQuery::new(ThreadScope::Project(project.clone()));
    in_project.title_contains = Some("idle thread".into());
    in_project.statuses = vec!["idle".into()];
    assert!(client.threads(&in_project).expect("project").threads.iter().any(|t| t.thread_id == id));

    // The same Live dispatcher used by the tray, including one-shot approvals.
    voice_tools(&credential, &project, &mut client);

    // Groups: put in, refuse on a stale snapshot, move, take out.
    let a = Group::new(
        GroupId::new_random().expect("id"),
        "Likh lab",
        Some(GroupIcon::Lucide { name: "flask-conical".into(), color: "teal".into() }),
    )
    .expect("group");
    let b = Group::new(GroupId::new_random().expect("id"), "Likh lab 2", None).expect("group");
    let change = client.set_group(&id, Some(&a), None).expect("group");
    assert_eq!(change.previous, None);
    assert_eq!(change.now.as_ref().map(|g| &g.id), Some(&a.id));
    assert!(matches!(client.set_group(&id, Some(&b), None), Err(T3Error::Changed(_))));
    let moved = client.set_group(&id, Some(&b), Some(&a.id)).expect("move");
    assert_eq!(moved.previous.map(|g| g.id), Some(a.id.clone()));
    assert_eq!(moved.now.as_ref().map(|g| &g.id), Some(&b.id));
    let listed = client.threads(&in_project).expect("list");
    let row = listed.threads.iter().find(|t| t.thread_id == id).expect("row");
    assert_eq!(row.group.as_ref().map(|g| g.name.as_str()), Some("Likh lab 2"));
    let out = client.set_group(&id, None, Some(&b.id)).expect("ungroup");
    assert_eq!(out.now, None);

    // Organize, each read back from T3.
    assert!(client.organize(&id, &Organize::Pin).expect("pin").pinned);
    assert!(!client.organize(&id, &Organize::Unpin).expect("unpin").pinned);
    let snoozed =
        client.organize(&id, &Organize::Snooze { until: Some("2099-01-01T00:00:00Z".into()) }).expect("snooze");
    assert!(snoozed.snoozed);
    assert!(!client.organize(&id, &Organize::Unsnooze).expect("unsnooze").snoozed);
    assert!(client.organize(&id, &Organize::Archive).expect("archive").archived);
    assert!(!client.organize(&id, &Organize::Unarchive).expect("unarchive").archived);

    // Steer and interrupt name a run; an idle thread has none, so nothing is sent.
    let ghost = RunId::parse("run-that-is-not-running").expect("run");
    assert!(matches!(client.steer(&id, &ghost, "use the other approach"), Err(T3Error::Changed(_))));
    assert!(matches!(client.interrupt(&id, &ghost, Some("stop")), Err(T3Error::Changed(_))));
    let after = client.thread(&id, 5).expect("read");
    assert_eq!(after.status, "idle");
    assert!(after.messages.is_empty(), "no message reached the thread");

    // A thread id T3 doesn't know is T3's refusal, not a crash.
    let missing = ThreadId::parse("no-such-thread").expect("id");
    assert!(matches!(client.thread(&missing, 1), Err(T3Error::Refused { .. })));
    drop(client);

    // Read-only access: reads work, writes are T3's denial.
    let read_only = sign_in(&iso, Decision::Approve("read-only")).expect("read-only");
    assert!(!read_only.can_operate());
    let mut viewer = T3Client::connect(&read_only).expect("connect");
    assert!(viewer.threads(&ThreadQuery::new(ThreadScope::AllProjects)).is_ok());
    let viewer_session = likh_sessions::Sessions::new()
        .with_t3(likh_sessions::connection::Route::connected(T3Client::connect(&read_only).expect("native read-only")));
    assert!(
        viewer_session.approval("t3_thread_start", &json!({"project":project.as_str(),"title":"Refused"})).is_err()
    );
    assert!(!viewer_session.codex_running());
    let denied = viewer.create_thread(&NewThread::new(project, "should not exist").expect("new"));
    assert!(matches!(denied, Err(T3Error::Denied(_))), "{denied:?}");
    drop(viewer);
    revoke(&read_only).expect("revoke read-only");

    // Disconnect: T3 ends the session and the saved sign-in is gone.
    disconnect(&store, &iso.origin).expect("disconnect");
    assert_eq!(store.load(&iso.origin), Ok(None));
    assert!(matches!(T3Client::connect(&credential), Err(T3Error::Expired)));
    assert!(matches!(T3Client::connect(&read_only), Err(T3Error::Expired)));
}

fn voice_tools(credential: &Credential, project: &ProjectId, client: &mut T3Client) {
    use likh_sessions::{Sessions, connection::Route};
    let direct = T3Client::connect(credential).expect("native session");
    let mut tools = Sessions::new().with_t3(Route::connected(direct));
    let mut call = |name: &str, args: Value, write: bool| -> Value {
        if write {
            assert!(tools.execute(name, &args).is_err(), "missing approval for {name}");
        }
        let question = tools.approval(name, &args).expect("plan");
        assert_eq!(question.is_some(), write, "{name}");
        let answer = tools.execute(name, &args).expect("Live tool");
        if write {
            assert!(tools.execute(name, &args).is_err(), "consumed approval for {name}");
        }
        assert!(!tools.codex_running());
        serde_json::from_str(answer[0]["text"].as_str().expect("text")).expect("structured response")
    };
    assert_eq!(call("t3_status", json!({}), false)["canOperate"], true);
    let projects = call("t3_projects", json!({}), false);
    assert!(projects["projects"].as_array().expect("projects").iter().any(|p| p["projectId"] == project.as_str()));
    let created = call(
        "t3_thread_start",
        json!({"project":project.as_str(),"title":"Likh Voice rehearsal","provider":"claudeAgent","model":"claude-opus-5-5"}),
        true,
    );
    assert_eq!(created["started"], false);
    assert!(created["runId"].is_null());
    let id = ThreadId::parse(created["threadId"].as_str().expect("thread id")).expect("id");
    let threads = call("t3_threads", json!({"allProjects":true,"query":"Voice rehearsal"}), false);
    assert!(threads.to_string().contains(id.as_str()), "new thread in all projects");
    let detail = call("t3_thread_read", json!({"threadId":id.as_str(),"messages":1}), false);
    assert!(detail.to_string().contains("Likh Voice rehearsal"), "title");
    for group in ["Rehearsal", "Second rehearsal"] {
        let change = call(
            "t3_thread_group",
            json!({"threadIds":[id.as_str()],"action":"group","group":{"name":group,"icon":{"name":"audio-lines","color":"orange"}},"move":true}),
            true,
        );
        assert_eq!(change["changed"][0]["verified"], true, "{change}");
        let query = ThreadQuery::new(ThreadScope::Project(project.clone()));
        let list = client.threads(&query).expect("list after grouping");
        let row = list.threads.iter().find(|t| t.thread_id == id).expect("grouped thread");
        assert_eq!(row.group.as_ref().map(|g| g.name.as_str()), Some(group));
    }
    let change = call("t3_thread_group", json!({"threadIds":[id.as_str()],"action":"ungroup"}), true);
    assert_eq!(change["changed"][0]["verified"], true, "{change}");
    for (action, pinned) in [("pin", true), ("unpin", false)] {
        call("t3_thread_organize", json!({"threadId":id.as_str(),"action":action}), true);
        assert_eq!(client.thread(&id, 1).expect("pin state").pinned, pinned);
    }
    println!("Live tools passed on native T3, including a read-back of each group and pin");
}
