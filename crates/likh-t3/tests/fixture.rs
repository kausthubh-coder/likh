//! A fake T3 for what the disposable server can't show without starting a
//! provider turn: a running thread to steer and interrupt, event-stream
//! answers, a dropped MCP session, a revoked token, thread groups turned off.
//! It speaks the same endpoints and JSON shapes as T3 0.1.17.

use likh_t3::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TOKEN: &str = "fake-token-value";

#[derive(Default)]
struct State {
    origin: String,
    challenge: String,
    sessions: Vec<String>,
    deleted_sessions: Vec<String>,
    revoked: bool,
    sse: bool,
    drop_session_once: bool,
    groups_off: bool,
    calls: Vec<(String, Value)>,
    threads: HashMap<String, Value>,
    inits: u32,
}

struct Fake {
    state: Arc<Mutex<State>>,
    origin: Origin,
}

impl Fake {
    fn start() -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let origin = format!("http://127.0.0.1:{}", listener.local_addr().expect("addr").port());
        let mut threads = HashMap::new();
        threads.insert(
            "t-busy".to_string(),
            json!({
                "threadId": "t-busy", "projectId": "p1", "title": "Busy thread", "status": "running",
                "activeRunId": "run-7", "latestRunId": "run-7", "pendingRequestCount": 0,
                "providerInstanceId": "codex", "model": "gpt-5.5", "pinned": false, "archived": false,
            }),
        );
        let state = Arc::new(Mutex::new(State { origin: origin.clone(), threads, ..State::default() }));
        let shared = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                serve(stream, &shared);
            }
        });
        Fake { state, origin: Origin::parse(&origin).expect("origin") }
    }

    fn calls(&self, tool: &str) -> Vec<Value> {
        let s = self.state.lock().expect("lock");
        s.calls.iter().filter(|(n, _)| n == tool).map(|(_, a)| a.clone()).collect()
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        f(&mut self.state.lock().expect("lock"))
    }

    /// The person approves: T3 would redirect the browser to Likh's loopback.
    fn sign_in(&self) -> Credential {
        let sign_in = SignIn::start(&self.origin, "Likh").expect("start");
        let url = sign_in.authorize_url().to_string();
        let query = url.split_once('?').expect("query").1;
        let param =
            |k: &str| query.split('&').find_map(|p| p.strip_prefix(&format!("{k}="))).expect("param").to_string();
        self.with(|s| s.challenge = param("code_challenge"));
        let redirect = decode(&param("redirect_uri"));
        let state = param("state");
        let iss = self.origin.to_string();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                // A stray request and a stale state first: both ignored.
                let _ = browser(&format!("{redirect}?code=x&state=stale"));
                let _ = browser(&redirect.replace("/callback", "/favicon.ico"));
                browser(&format!("{redirect}?code=good-code&state={state}&iss={}", enc(&iss)));
            });
            sign_in.finish(Duration::from_secs(10)).expect("finish")
        })
    }
}

fn enc(s: &str) -> String {
    s.replace(':', "%3A").replace('/', "%2F")
}

fn decode(s: &str) -> String {
    s.replace("%3A", ":").replace("%2F", "/")
}

fn browser(url: &str) -> String {
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    agent.get(url).call().map(|mut r| r.body_mut().read_to_string().unwrap_or_default()).unwrap_or_default()
}

fn serve(mut stream: TcpStream, state: &Arc<Mutex<State>>) {
    let Some((method, path, headers, body)) = read_request(&mut stream) else {
        return;
    };
    let mut s = state.lock().expect("lock");
    let origin = s.origin.clone();
    let (status, content_type, extra, body) = match (method.as_str(), path.as_str()) {
        ("GET", "/.well-known/oauth-authorization-server") => (
            200,
            "application/json",
            vec![],
            json!({
                "issuer": origin,
                "authorization_endpoint": format!("{origin}/oauth/mcp/authorize"),
                "token_endpoint": format!("{origin}/oauth/mcp/token"),
                "registration_endpoint": format!("{origin}/oauth/mcp/register"),
                "revocation_endpoint": format!("{origin}/oauth/mcp/revoke"),
                "code_challenge_methods_supported": ["S256"],
            })
            .to_string(),
        ),
        ("POST", "/oauth/mcp/register") => {
            (201, "application/json", vec![], json!({ "client_id": "fake-client" }).to_string())
        }
        ("POST", "/oauth/mcp/token") => {
            let form: HashMap<String, String> =
                body.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.to_string(), decode(v))).collect();
            let verifier = form.get("code_verifier").cloned().unwrap_or_default();
            let digest = ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes());
            use base64::Engine;
            let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest.as_ref());
            if form.get("code").map(String::as_str) == Some("good-code") && challenge == s.challenge {
                (
                    200,
                    "application/json",
                    vec![],
                    json!({
                        "access_token": TOKEN, "token_type": "Bearer", "expires_in": 2_592_000,
                        "scope": "orchestration:read orchestration:operate",
                    })
                    .to_string(),
                )
            } else {
                (400, "application/json", vec![], json!({ "error": "invalid_grant", "error_description": "The authorization code is invalid or expired." }).to_string())
            }
        }
        ("POST", "/oauth/mcp/revoke") => {
            if body.contains(&format!("token={TOKEN}")) {
                s.revoked = true;
            }
            (200, "application/json", vec![], "{}".into())
        }
        (_, "/mcp")
            if headers.get("authorization").map(String::as_str) != Some(format!("Bearer {TOKEN}").as_str())
                || s.revoked =>
        {
            (401, "application/json", vec![], "{}".into())
        }
        ("DELETE", "/mcp") => {
            let sid = headers.get("mcp-session-id").cloned().unwrap_or_default();
            s.deleted_sessions.push(sid);
            (200, "application/json", vec![], String::new())
        }
        ("POST", "/mcp") => mcp(&mut s, &headers, &body),
        _ => (404, "text/plain", vec![], "not found".into()),
    };
    drop(s);
    let mut head = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len()
    );
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
}

type Response = (u16, &'static str, Vec<(String, String)>, String);

fn mcp(s: &mut State, headers: &HashMap<String, String>, body: &str) -> Response {
    let request: Value = serde_json::from_str(body).expect("json-rpc");
    let id = request["id"].clone();
    let method = request["method"].as_str().unwrap_or("");
    if method == "initialize" {
        s.inits += 1;
        let sid = format!("session-{}", s.inits);
        s.sessions.push(sid.clone());
        let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": "2025-06-18", "capabilities": {}, "serverInfo": { "name": "T3 Code" } } });
        return answer(s, reply, vec![("mcp-session-id".into(), sid)]);
    }
    let sid = headers.get("mcp-session-id").cloned().unwrap_or_default();
    if !s.sessions.contains(&sid) {
        return (404, "application/json", vec![], "{}".into());
    }
    if method == "notifications/initialized" {
        return (202, "application/json", vec![], String::new());
    }
    if s.drop_session_once {
        s.drop_session_once = false;
        s.sessions.clear();
        return (404, "application/json", vec![], "{}".into());
    }
    let name = request["params"]["name"].as_str().unwrap_or("").to_string();
    let args = request["params"]["arguments"].clone();
    s.calls.push((name.clone(), args.clone()));
    let ok = |v: Value| json!({ "content": [{ "type": "text", "text": v.to_string() }], "structuredContent": v, "isError": false });
    let fail = |code: &str, message: &str| json!({ "content": [{ "type": "text", "text": json!({ "_tag": "OrchestratorMcpFailure", "code": code, "message": message }).to_string() }], "isError": true });
    let thread_id = args["threadId"].as_str().unwrap_or("").to_string();
    let result = match name.as_str() {
        "t3_environment_read" => ok(json!({ "environmentId": "env-1", "label": "Fake", "serverVersion": "fake" })),
        "t3_thread_read" => match s.threads.get(&thread_id) {
            Some(t) => ok(json!({ "thread": t, "items": [
                { "type": "user_message", "text": "first" },
                { "type": "tool_call", "text": "ls" },
                { "type": "assistant_message", "text": "second" },
            ] })),
            None => fail("not_found", "The thread was not found."),
        },
        "t3_thread_send" => ok(
            json!({ "threadId": thread_id, "messageId": "m1", "runId": "run-7", "status": "running", "delivery": "steered" }),
        ),
        "t3_thread_interrupt" => {
            if let Some(t) = s.threads.get_mut(&thread_id) {
                t["status"] = json!("interrupted");
                t["activeRunId"] = Value::Null;
            }
            ok(json!({ "threadId": thread_id, "runId": args["runId"], "status": "interrupt_requested" }))
        }
        "t3_thread_group" if s.groups_off => {
            return answer(
                s,
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32602, "message": "Tool 't3_thread_group' not found" } }),
                vec![],
            );
        }
        "t3_thread_launch" => fail(
            "capability_denied",
            "This tool changes the environment, and this MCP client was approved for read-only access.",
        ),
        _ => fail("invalid_request", "unexpected tool in the fake"),
    };
    answer(s, json!({ "jsonrpc": "2.0", "id": id, "result": result }), vec![])
}

fn answer(s: &State, reply: Value, extra: Vec<(String, String)>) -> Response {
    if s.sse {
        // An unrelated notification first, as a real stream may carry.
        let body = format!(
            "event: message\ndata: {}\n\nevent: message\ndata: {}\n\n",
            json!({ "jsonrpc": "2.0", "method": "notifications/message", "params": {} }),
            reply
        );
        (200, "text/event-stream", extra, body)
    } else {
        (200, "application/json", extra, reply.to_string())
    }
}

fn read_request(stream: &mut TcpStream) -> Option<(String, String, HashMap<String, String>, String)> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut lines = head.lines();
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let path = first.next()?.split('?').next()?.to_string();
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = buf[end..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Some((method, path, headers, String::from_utf8_lossy(&body).into_owned()))
}

#[test]
fn steer_reaches_only_the_run_the_person_saw() {
    let fake = Fake::start();
    let credential = fake.sign_in();
    let mut client = T3Client::connect(&credential).expect("connect");
    let thread = ThreadId::parse("t-busy").expect("id");

    let stale = RunId::parse("run-6").expect("run");
    assert!(matches!(client.steer(&thread, &stale, "try X"), Err(T3Error::Changed(_))));
    assert!(fake.calls("t3_thread_send").is_empty(), "a stale run sends nothing");

    let run = RunId::parse("run-7").expect("run");
    let outcome = client.steer(&thread, &run, "use the smaller fix\nand rerun tests").expect("steer");
    assert_eq!(outcome.delivery, "steered");
    let sent = fake.calls("t3_thread_send");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["mode"], "steer");
    assert_eq!(sent[0]["threadId"], "t-busy");
    assert_eq!(sent[0]["message"], "use the smaller fix\nand rerun tests");
    assert!(sent[0]["clientRequestId"].as_str().is_some_and(|r| r.len() == 36));
    assert!(matches!(client.steer(&thread, &run, "  "), Err(T3Error::Invalid(_))));
    assert_eq!(fake.calls("t3_thread_send").len(), 1);
}

#[test]
fn interrupt_names_the_run_and_never_a_newer_one() {
    let fake = Fake::start();
    let mut client = T3Client::connect(&fake.sign_in()).expect("connect");
    let thread = ThreadId::parse("t-busy").expect("id");
    let run = RunId::parse("run-7").expect("run");
    let out = client.interrupt(&thread, &run, Some("wrong branch")).expect("interrupt");
    assert_eq!(out.status, "interrupt_requested");
    let sent = fake.calls("t3_thread_interrupt");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["runId"], "run-7");
    assert_eq!(sent[0]["reason"], "wrong branch");
    // The run has ended now: a second interrupt is refused before sending.
    assert!(matches!(client.interrupt(&thread, &run, None), Err(T3Error::Changed(_))));
    assert_eq!(fake.calls("t3_thread_interrupt").len(), 1);
}

#[test]
fn event_stream_answers_and_message_order() {
    let fake = Fake::start();
    fake.with(|s| s.sse = true);
    let mut client = T3Client::connect(&fake.sign_in()).expect("connect");
    let detail = client.thread(&ThreadId::parse("t-busy").expect("id"), 5).expect("read");
    assert_eq!(detail.active_run_id.map(|r| r.to_string()), Some("run-7".into()));
    let texts: Vec<_> = detail.messages.iter().map(|m| (m.role.as_str(), m.text.as_str())).collect();
    assert_eq!(texts, vec![("user", "first"), ("assistant", "second")]);
}

#[test]
fn a_dropped_mcp_session_is_reopened_once() {
    let fake = Fake::start();
    let mut client = T3Client::connect(&fake.sign_in()).expect("connect");
    fake.with(|s| s.drop_session_once = true);
    assert!(client.environment().is_ok());
    assert_eq!(fake.with(|s| s.inits), 2);
    drop(client);
    assert_eq!(fake.with(|s| s.deleted_sessions.clone()), vec!["session-2".to_string()]);
}

#[test]
fn a_revoked_sign_in_is_forgotten() {
    let fake = Fake::start();
    let store = MemoryStore::default();
    store.save(&fake.sign_in()).expect("save");
    assert!(connect_saved(&store, &fake.origin).is_ok());
    fake.with(|s| s.revoked = true);
    assert!(matches!(connect_saved(&store, &fake.origin), Err(T3Error::Expired)));
    assert_eq!(store.load(&fake.origin), Ok(None));
    assert!(matches!(connect_saved(&store, &fake.origin), Err(T3Error::NotSignedIn)));
}

#[test]
fn groups_off_and_read_only_say_why() {
    let fake = Fake::start();
    fake.with(|s| {
        s.groups_off = true;
        s.threads.get_mut("t-busy").expect("thread")["group"] = Value::Null;
    });
    let mut client = T3Client::connect(&fake.sign_in()).expect("connect");
    let group = Group::new(GroupId::new_random().expect("id"), "Lab", None).expect("group");
    let err = client.set_group(&ThreadId::parse("t-busy").expect("id"), Some(&group), None);
    match err {
        Err(T3Error::Denied(why)) => assert!(why.contains("Settings → Labs"), "{why}"),
        other => panic!("{other:?}"),
    }
    let denied = client.create_thread(&NewThread::new(ProjectId::parse("p1").expect("p"), "x").expect("new"));
    assert!(matches!(denied, Err(T3Error::Denied(_))));
}

#[test]
fn a_wrong_code_or_issuer_fails_the_sign_in() {
    let fake = Fake::start();
    let sign_in = SignIn::start(&fake.origin, "Likh").expect("start");
    let url = sign_in.authorize_url().to_string();
    let query = url.split_once('?').expect("q").1;
    let get = |k: &str| query.split('&').find_map(|p| p.strip_prefix(&format!("{k}="))).expect("p").to_string();
    let redirect = decode(&get("redirect_uri"));
    let state = get("state");
    // Everything else is right, so only the issuer check can stop this one.
    fake.with(|s| s.challenge = get("code_challenge"));
    let result = std::thread::scope(|scope| {
        scope.spawn(|| browser(&format!("{redirect}?code=good-code&state={state}&iss={}", enc("http://127.0.0.1:1"))));
        sign_in.finish(Duration::from_secs(10))
    });
    assert!(matches!(result, Err(T3Error::SignIn(_))), "{result:?}");

    let sign_in = SignIn::start(&fake.origin, "Likh").expect("start");
    let url = sign_in.authorize_url().to_string();
    let query = url.split_once('?').expect("q").1;
    let get = |k: &str| query.split('&').find_map(|p| p.strip_prefix(&format!("{k}="))).expect("p").to_string();
    let redirect = decode(&get("redirect_uri"));
    let state = get("state");
    // A challenge from another sign-in: the verifier can't match, T3 says invalid_grant.
    let result = std::thread::scope(|scope| {
        scope.spawn(|| browser(&format!("{redirect}?code=good-code&state={state}")));
        sign_in.finish(Duration::from_secs(10))
    });
    match result {
        Err(T3Error::SignIn(why)) => assert!(why.contains("invalid or expired"), "{why}"),
        other => panic!("{other:?}"),
    }

    let sign_in = SignIn::start(&fake.origin, "Likh").expect("start");
    assert!(matches!(sign_in.finish(Duration::from_millis(200)), Err(T3Error::SignIn(_))));
}

#[cfg(unix)]
#[test]
fn the_t3_command_names_the_address() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("likh-t3-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let script = dir.join("t3");
    std::fs::write(
        &script,
        "#!/bin/sh\n[ \"$1 $2\" = \"mcp url\" ] || exit 9\necho 'Only agents on this machine can reach this URL.'\necho 'http://127.0.0.1:3773/mcp'\n",
    )
    .expect("write");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    assert_eq!(locate::origin_from_cli(&script).map(|o| o.to_string()), Ok("http://127.0.0.1:3773".into()));
    std::fs::write(&script, "#!/bin/sh\nexit 1\n").expect("write");
    assert!(matches!(locate::origin_from_cli(&script), Err(T3Error::NotRunning(_))));
    let _ = std::fs::remove_dir_all(&dir);
}
