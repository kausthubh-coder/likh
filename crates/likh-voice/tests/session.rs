//! Whole sessions against a fake Codex, offline. The fake is this same test
//! binary: `likh-voice` runs it as `codex features list` and
//! `codex app-server ...`, and it answers the way Codex 0.178 does, with a real
//! str0m WebRTC peer on the other end of the call.
//!
//! Scenarios (each a fresh session):
//! - full: handshake, lockdown flags, Ready, the recording reaches the call,
//!   a tool call with an odd JSON-RPC id maps to "tool-1" and back, an approval
//!   request is refused, the reply's audio decodes, Stop is acknowledged.
//! - hang: Codex never answers; Stop still closes within two seconds and the
//!   process is gone.
//! - api key: refused with a readable Error, then Closed.
//! - dropped receiver: the app forgets the session; it shuts itself down.

use likh_voice::{Command, Event};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const FAKE_DIR: &str = "LIKH_VOICE_FAKE_DIR";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("features") => {
            // A few real names and one this Codex lacks (web_search_cached).
            println!("shell_tool                stable  true");
            println!("apps                      stable  true");
            println!("realtime_conversation     stable  true");
            println!("memories                  beta    false");
            return;
        }
        Some("app-server") => return fake_app_server(&args),
        _ => {}
    }

    if args.first().map(String::as_str) != Some("run-suite") {
        let dir = std::env::temp_dir().join(format!("likh-voice-session-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let exe = std::env::current_exe().expect("own path");
        let result = run_isolated(&exe, &dir);
        let _ = std::fs::remove_dir_all(dir);
        std::process::exit(result.code().unwrap_or(1));
    }
    let dir = PathBuf::from(std::env::var_os(FAKE_DIR).expect("session test directory"));

    let mut failed = 0;
    for (name, scenario) in [
        ("full round trip", full_round_trip as fn(&Path) -> Result<(), String>),
        ("stop while codex hangs", stop_while_codex_hangs),
        ("api key refused", api_key_refused),
        ("dropped receiver shuts down", dropped_receiver_shuts_down),
    ] {
        let started = Instant::now();
        match scenario(&dir) {
            Ok(()) => println!("ok    {name} ({} ms)", started.elapsed().as_millis()),
            Err(why) => {
                failed += 1;
                println!("FAIL  {name}: {why}");
            }
        }
    }
    if failed > 0 {
        std::process::exit(1);
    }
}

/// Points likh-voice at this binary as its Codex, with its own CODEX_HOME.
fn run_isolated(exe: &Path, dir: &Path) -> std::process::ExitStatus {
    let codex_home = dir.join("codex-home");
    std::fs::create_dir_all(&codex_home).expect("codex home");
    std::fs::write(codex_home.join("config.toml"), "[mcp_servers.t3]\ncommand = \"t3\"\n").expect("config");
    let wav = dir.join("speech.wav");
    write_tone_wav(&wav);
    let vars = [
        ("LIKH_CODEX", exe.as_os_str().to_owned()),
        ("CODEX_HOME", codex_home.into_os_string()),
        ("LIKH_LIVE_AUDIO", wav.into_os_string()),
        (FAKE_DIR, dir.as_os_str().to_owned()),
    ];
    let mut command = std::process::Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command.envs(vars).arg("run-suite").status().expect("run isolated suite")
}

/// One second of a loud 440 Hz tone in 100 ms bursts, 16 kHz mono: stands in
/// for speech (the fake only checks that sound arrives).
fn write_tone_wav(path: &Path) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).expect("wav");
    for n in 0..16_000u32 {
        let on = (n / 1600) % 2 == 0;
        let sample =
            if on { (f32::sin(n as f32 * 440.0 * std::f32::consts::TAU / 16_000.0) * 12_000.0) as i16 } else { 0 };
        writer.write_sample(sample).expect("sample");
    }
    writer.finalize().expect("finalize");
}

fn tools() -> Vec<Value> {
    vec![json!({
        "type": "function",
        "name": "get_number",
        "description": "Returns the test number.",
        "inputSchema": { "type": "object", "properties": { "which": { "type": "string" } }, "additionalProperties": false }
    })]
}

fn next(events: &Receiver<Event>, within: Duration) -> Result<Event, String> {
    match events.recv_timeout(within) {
        Ok(event) => Ok(event),
        Err(RecvTimeoutError::Timeout) => Err(format!("no event within {} ms", within.as_millis())),
        Err(RecvTimeoutError::Disconnected) => Err("events ended without Closed".into()),
    }
}

/// Waits for an event matching `want`, skipping Level; any Error fails.
fn expect(
    events: &Receiver<Event>,
    within: Duration,
    what: &str,
    want: impl Fn(&Event) -> bool,
) -> Result<Event, String> {
    let deadline = Instant::now() + within;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let event = next(events, left).map_err(|why| format!("waiting for {what}: {why}"))?;
        if want(&event) {
            return Ok(event);
        }
        match event {
            Event::Level(_) => {}
            Event::Error(reason) => return Err(format!("waiting for {what}: Error({reason})")),
            Event::Closed => return Err(format!("waiting for {what}: Closed")),
            other => println!("      (skipped {other:?})"),
        }
    }
}

fn set_mode(dir: &Path, mode: &str) {
    // The mode goes by file: the fake is started by likh-voice, not by us.
    std::fs::write(dir.join("mode"), mode).expect("mode");
    for marker in ["flags", "thread_start", "tool_answer", "approval_answer", "stopped", "eof", "heard"] {
        let _ = std::fs::remove_file(dir.join(marker));
    }
}

fn read(dir: &Path, marker: &str) -> String {
    std::fs::read_to_string(dir.join(marker)).unwrap_or_default()
}

mod support;
use support::process_gone;

fn full_round_trip(dir: &Path) -> Result<(), String> {
    set_mode(dir, "full");
    let started = Instant::now();
    let (commands, events) =
        likh_voice::start_with_mic(tools(), "Answer with the test number.".into(), None, Some("fake-terra"))?;
    if started.elapsed() > Duration::from_millis(50) {
        return Err(format!("start took {} ms", started.elapsed().as_millis()));
    }
    commands.send(Command::Text("typed before ready".into())).map_err(|_| "send")?;
    expect(&events, Duration::from_secs(15), "Ready", |e| *e == Event::Ready)?;
    let ready_ms = started.elapsed().as_millis();

    let flags = read(dir, "flags");
    for needed in [
        "mcp_servers.t3.enabled=false",
        "features.shell_tool=false",
        "features.apps=false",
        "web_search=\"disabled\"",
        "project_doc_max_bytes=0",
    ] {
        if !flags.contains(needed) {
            return Err(format!("app-server flags lack {needed}: {flags}"));
        }
    }
    if flags.contains("web_search_cached") {
        return Err("asked Codex to switch off a feature it doesn't have".into());
    }
    let thread: Value =
        serde_json::from_str(&read(dir, "thread_start")).map_err(|_| "thread/start params not recorded")?;
    let locked = thread["ephemeral"] == true
        && thread["environments"] == json!([])
        && thread["sandbox"] == "read-only"
        && thread["approvalPolicy"] == "never"
        && thread["dynamicTools"] == json!(tools());
    if !locked {
        return Err(format!("thread/start isn't locked down: {thread}"));
    }
    // Codex's own coding prompt would ride along on every step.
    if !thread["baseInstructions"].as_str().is_some_and(|rules| rules.contains("likh Live"))
        || thread["developerInstructions"] != "Answer with the test number."
    {
        return Err(format!("thread/start lacks likh's own instructions: {thread}"));
    }
    if thread["model"] != "fake-terra" || thread["serviceTier"] != "priority" {
        return Err(format!("the picked model isn't used, in the fast lane: {thread}"));
    }

    for piece in ["What is", " the test number?"] {
        let heard =
            expect(&events, Duration::from_secs(10), "words as they're said", |e| matches!(e, Event::Hearing(_)))?;
        if heard != Event::Hearing(piece.into()) {
            return Err(format!("heard {heard:?}, not {piece:?}"));
        }
    }
    let user = expect(&events, Duration::from_secs(10), "user transcript", |e| matches!(e, Event::Transcript { .. }))?;
    if user != (Event::Transcript { role: "user".into(), text: "What is the test number?".into() }) {
        return Err(format!("user transcript: {user:?}"));
    }
    let tool = expect(&events, Duration::from_secs(5), "tool call", |e| matches!(e, Event::Tool { .. }))?;
    let Event::Tool { id, name, arguments } = tool else { return Err("not a tool".into()) };
    if id != "tool-1" || name != "get_number" || arguments != json!({ "which": "test" }) {
        return Err(format!("tool call: {id} {name} {arguments}"));
    }
    commands.send(Command::ToolResult { id: "tool-9".into(), success: true, items: vec![] }).map_err(|_| "send")?;
    let unknown = expect(&events, Duration::from_secs(2), "unknown id error", |e| matches!(e, Event::Error(_)))?;
    if unknown != Event::Error("No tool call is waiting with id tool-9.".into()) {
        return Err(format!("unknown tool id: {unknown:?}"));
    }
    commands
        .send(Command::ToolResult {
            id,
            success: true,
            items: vec![json!({ "type": "inputText", "text": "{\"number\":42}" })],
        })
        .map_err(|_| "send")?;
    let reply =
        expect(&events, Duration::from_secs(5), "assistant transcript", |e| matches!(e, Event::Transcript { .. }))?;
    if reply != (Event::Transcript { role: "assistant".into(), text: "The test number is 42.".into() }) {
        return Err(format!("assistant transcript: {reply:?}"));
    }
    let answer: Value = serde_json::from_str(&read(dir, "tool_answer")).map_err(|_| "tool answer not recorded")?;
    if answer
        != json!({ "id": "odd id ✓", "result": { "success": true, "contentItems": [{ "type": "inputText", "text": "{\"number\":42}" }] } })
    {
        return Err(format!("Codex got the wrong tool answer: {answer}"));
    }
    let approval: Value =
        serde_json::from_str(&read(dir, "approval_answer")).map_err(|_| "approval answer not recorded")?;
    if approval["id"] != 777 || approval["error"]["code"] != -32601 || approval.get("result").is_some() {
        return Err(format!("an approval request wasn't refused: {approval}"));
    }
    // Let the fake's reply audio arrive.
    let audio_deadline = Instant::now() + Duration::from_secs(3);
    while likh_voice::qa::counts().voiced_frames < 20 && Instant::now() < audio_deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let heard: u64 = read(dir, "heard").trim().parse().unwrap_or(0);
    if heard < 10 {
        return Err(format!("the fake heard only {heard} audible frames of the recording"));
    }

    // Levels queued while this test slept are from before Stop.
    while let Ok(event) = events.try_recv() {
        if !matches!(event, Event::Level(_)) {
            return Err(format!("unexpected {event:?} before Stop"));
        }
    }
    let stop = Instant::now();
    commands.send(Command::Stop).map_err(|_| "send")?;
    let mut levels = 0;
    loop {
        match next(&events, Duration::from_secs(3))? {
            Event::Closed => break,
            Event::Level(_) => levels += 1,
            Event::Error(reason) => return Err(format!("Stop said Error({reason})")),
            other => println!("      (after stop {other:?})"),
        }
    }
    let stop_ms = stop.elapsed().as_millis();
    let counts = likh_voice::qa::counts();
    let pid = counts.codex_pid.ok_or("no codex pid")?;
    if read(dir, "stopped") != "realtime/stop" {
        return Err("Codex never got thread/realtime/stop".into());
    }
    if !process_gone(pid) {
        return Err(format!("codex {pid} still running after Closed"));
    }
    if counts.received_frames < 40 || counts.voiced_frames < 20 {
        return Err(format!("reply audio didn't decode: {counts:?}"));
    }
    if levels > 0 {
        return Err(format!("{levels} Level events after Stop"));
    }
    if events.recv_timeout(Duration::from_millis(100)).is_ok() {
        return Err("an event after Closed".into());
    }
    println!(
        "      ready {ready_ms} ms, stop to Closed {stop_ms} ms, sent {} frames, fake heard {heard} audible, received {} ({} voiced), events {:?}",
        counts.sent_frames, counts.received_frames, counts.voiced_frames, counts.event_types
    );
    Ok(())
}

fn stop_while_codex_hangs(dir: &Path) -> Result<(), String> {
    set_mode(dir, "hang");
    let (commands, events) = likh_voice::start(tools(), String::new())?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while likh_voice::qa::counts().codex_pid.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let pid = likh_voice::qa::counts().codex_pid.ok_or("codex never started")?;
    std::thread::sleep(Duration::from_millis(300));
    let stop = Instant::now();
    commands.send(Command::Stop).map_err(|_| "send")?;
    let closed = next(&events, Duration::from_secs(3))?;
    let took = stop.elapsed();
    if closed != Event::Closed {
        return Err(format!("Stop gave {closed:?}, not Closed"));
    }
    if took > Duration::from_secs(2) {
        return Err(format!("Stop took {} ms", took.as_millis()));
    }
    if !process_gone(pid) {
        return Err(format!("hung codex {pid} still running"));
    }
    println!("      stop to Closed {} ms with Codex unresponsive", took.as_millis());
    Ok(())
}

fn api_key_refused(dir: &Path) -> Result<(), String> {
    set_mode(dir, "apikey");
    let (_commands, events) = likh_voice::start(tools(), String::new())?;
    let first = next(&events, Duration::from_secs(10))?;
    let second = next(&events, Duration::from_secs(3))?;
    let expected =
        Event::Error("Codex is signed in with an API key. Live only uses a ChatGPT sign-in: run `codex login`.".into());
    if first != expected || second != Event::Closed {
        return Err(format!("got {first:?} then {second:?}"));
    }
    if !read(dir, "thread_start").is_empty() {
        return Err("a thread started on an API key".into());
    }
    Ok(())
}

fn dropped_receiver_shuts_down(dir: &Path) -> Result<(), String> {
    set_mode(dir, "hang");
    let (commands, events) = likh_voice::start(tools(), String::new())?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while likh_voice::qa::counts().codex_pid.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let pid = likh_voice::qa::counts().codex_pid.ok_or("codex never started")?;
    drop(commands);
    drop(events);
    let deadline = Instant::now() + Duration::from_secs(3);
    while !process_gone(pid) {
        if Instant::now() > deadline {
            return Err(format!("codex {pid} outlived its abandoned session"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The fake `codex app-server`.

fn fake_app_server(args: &[String]) {
    let dir = PathBuf::from(std::env::var_os(FAKE_DIR).unwrap_or_default());
    let mode = std::fs::read_to_string(dir.join("mode")).unwrap_or_default();
    let _ = std::fs::write(dir.join("flags"), args.join(" "));
    if mode == "hang" {
        // Reads nothing and answers nothing: likh-voice must kill it.
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    let (line_tx, lines) = mpsc::channel::<Option<Value>>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Ok(value) = serde_json::from_str(&line) {
                let _ = line_tx.send(Some(value));
            }
        }
        let _ = line_tx.send(None);
    });
    let mut fake = Fake { dir, mode, peer: None, out: std::io::stdout() };
    loop {
        loop {
            match lines.try_recv() {
                Ok(Some(message)) => fake.handle(message),
                Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = std::fs::write(fake.dir.join("eof"), "eof");
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        fake.pump();
    }
}

struct Fake {
    dir: PathBuf,
    mode: String,
    peer: Option<Peer>,
    out: std::io::Stdout,
}

impl Fake {
    fn send(&mut self, message: Value) {
        let mut out = self.out.lock();
        let _ = writeln!(out, "{message}");
        let _ = out.flush();
    }

    fn handle(&mut self, message: Value) {
        let id = message["id"].clone();
        match message["method"].as_str() {
            Some("initialize") => self.send(json!({ "id": id, "result": { "userAgent": "fake" } })),
            Some("model/list") => self.send(json!({ "id": id, "result": { "data": [
                { "id": "fake-terra", "serviceTiers": [{ "id": "priority", "name": "Fast" }] }
            ] } })),
            Some("account/read") => {
                let kind = if self.mode == "apikey" { "apiKey" } else { "chatgpt" };
                self.send(json!({ "id": id, "result": { "account": { "type": kind }, "requiresOpenaiAuth": true } }));
            }
            Some("thread/start") => {
                let _ = std::fs::write(self.dir.join("thread_start"), message["params"].to_string());
                self.send(json!({ "id": id, "result": { "thread": { "id": "thr-fake" } } }));
            }
            Some("thread/realtime/start") => {
                self.send(json!({ "id": id, "result": {} }));
                self.send(json!({ "method": "thread/realtime/started", "params": { "threadId": "thr-fake" } }));
                let offer = message["params"]["transport"]["sdp"].as_str().unwrap_or("").to_owned();
                match Peer::answer(&offer) {
                    Ok((peer, answer)) => {
                        self.peer = Some(peer);
                        self.send(json!({ "method": "thread/realtime/sdp", "params": { "threadId": "thr-fake", "sdp": answer } }));
                    }
                    Err(why) => self.send(json!({ "method": "thread/realtime/error", "params": { "threadId": "thr-fake", "message": why } })),
                }
            }
            Some("thread/realtime/appendText") => self.send(json!({ "id": id, "result": {} })),
            Some("thread/realtime/stop") => {
                let _ = std::fs::write(self.dir.join("stopped"), "realtime/stop");
                self.send(json!({ "id": id, "result": {} }));
                self.send(json!({ "method": "thread/realtime/closed", "params": { "threadId": "thr-fake", "reason": "requested" } }));
            }
            Some(_) => {}
            None if id == "odd id ✓" => {
                let _ = std::fs::write(self.dir.join("tool_answer"), message.to_string());
                self.send(json!({ "method": "turn/completed", "params": { "threadId": "thr-fake" } }));
                self.send(json!({ "method": "thread/realtime/transcript/done", "params": { "threadId": "thr-fake", "role": "assistant", "text": "The test number is 42." } }));
                if let Some(peer) = &mut self.peer {
                    peer.reply_frames = 60;
                }
            }
            None if id == 777 => {
                let _ = std::fs::write(self.dir.join("approval_answer"), message.to_string());
            }
            None => {}
        }
    }

    fn pump(&mut self) {
        let Some(peer) = &mut self.peer else {
            std::thread::sleep(Duration::from_millis(5));
            return;
        };
        peer.run_for(Duration::from_millis(10));
        if peer.heard >= 10 && !peer.asked {
            peer.asked = true;
            write_marker(&self.dir, "heard", &peer.heard.to_string());
            for (role, delta) in [("user", "What is"), ("assistant", "Let me"), ("user", " the test number?")] {
                self.send(json!({ "method": "thread/realtime/transcript/delta", "params": { "threadId": "thr-fake", "role": role, "delta": delta } }));
            }
            self.send(json!({ "method": "thread/realtime/transcript/done", "params": { "threadId": "thr-fake", "role": "user", "text": "What is the test number?" } }));
            self.send(json!({ "method": "turn/started", "params": { "threadId": "thr-fake" } }));
            self.send(json!({ "id": 777, "method": "item/commandExecution/requestApproval", "params": { "threadId": "thr-fake", "command": "rm -rf /" } }));
            if self.mode == "likh-app" {
                self.send(json!({"id":"odd id ✓","method":"item/tool/call","params":{"threadId":"thr-fake","turnId":"turn-1","callId":"call-1","tool":"show","arguments":{"action":"model","model":"switch","expanded":true,"title":"Inside a keyboard switch"}}}));
                return;
            }
            self.send(json!({
                "id": "odd id ✓",
                "method": "item/tool/call",
                "params": { "threadId": "thr-fake", "turnId": "turn-1", "callId": "call-1", "tool": "get_number", "arguments": { "which": "test" } }
            }));
        } else if peer.asked {
            write_marker(&self.dir, "heard", &peer.heard.to_string());
        }
    }
}

/// Writes a marker the test reads while the fake runs: a temp file renamed
/// into place, so a read never sees it half-written.
fn write_marker(dir: &Path, name: &str, text: &str) {
    let temp = dir.join(format!("{name}.tmp"));
    if std::fs::write(&temp, text).is_ok() {
        let _ = std::fs::rename(&temp, dir.join(name));
    }
}

/// The server's side of the call: str0m answering likh-voice's offer.
struct Peer {
    rtc: str0m::Rtc,
    socket: UdpSocket,
    local: std::net::SocketAddr,
    mid: Option<str0m::media::Mid>,
    channel: Option<str0m::channel::ChannelId>,
    decoder: opus::Decoder,
    encoder: opus::Encoder,
    heard: u64,
    asked: bool,
    reply_frames: u32,
    sent: u64,
    next_send: Instant,
}

impl Peer {
    fn answer(offer: &str) -> Result<(Peer, String), String> {
        let probe = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
        probe.connect("192.0.2.1:9").map_err(|e| e.to_string())?;
        let socket =
            UdpSocket::bind((probe.local_addr().map_err(|e| e.to_string())?.ip(), 0)).map_err(|e| e.to_string())?;
        let local = socket.local_addr().map_err(|e| e.to_string())?;
        let mut rtc = str0m::RtcConfig::new()
            .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
            .clear_codecs()
            .enable_opus(true, false)
            .build(Instant::now());
        rtc.add_local_candidate(str0m::Candidate::host(local, "udp").map_err(|e| e.to_string())?);
        let offer = str0m::change::SdpOffer::from_sdp_string(offer).map_err(|e| e.to_string())?;
        let answer = rtc.sdp_api().accept_offer(offer).map_err(|e| e.to_string())?;
        let peer = Peer {
            rtc,
            socket,
            local,
            mid: None,
            channel: None,
            decoder: opus::Decoder::new(48_000, opus::Channels::Mono).map_err(|e| e.to_string())?,
            encoder: opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Voip)
                .map_err(|e| e.to_string())?,
            heard: 0,
            asked: false,
            reply_frames: 0,
            sent: 0,
            next_send: Instant::now(),
        };
        Ok((peer, answer.to_sdp_string()))
    }

    fn run_for(&mut self, period: Duration) {
        let until = Instant::now() + period;
        let mut buffer = vec![0u8; 65536];
        let mut decoded = vec![0i16; 5760];
        while Instant::now() < until {
            let wake = loop {
                match self.rtc.poll_output() {
                    Ok(str0m::Output::Transmit(t)) => {
                        let _ = self.socket.send_to(&t.contents, t.destination);
                    }
                    Ok(str0m::Output::Timeout(at)) => break at,
                    Ok(str0m::Output::Event(event)) => match event {
                        str0m::Event::MediaAdded(added) => self.mid = Some(added.mid),
                        str0m::Event::ChannelOpen(id, _) => {
                            self.channel = Some(id);
                            if let Some(mut channel) = self.rtc.channel(id) {
                                let _ =
                                    channel.write(false, json!({ "type": "session.started" }).to_string().as_bytes());
                            }
                        }
                        str0m::Event::MediaData(data) => {
                            if let Ok(n) = self.decoder.decode(&data.data, &mut decoded, false)
                                && decoded[..n].iter().any(|s| s.unsigned_abs() > 450)
                            {
                                self.heard += 1;
                            }
                        }
                        _ => {}
                    },
                    Err(_) => return,
                }
            };
            if self.reply_frames > 0 && self.rtc.is_connected() && Instant::now() >= self.next_send {
                self.reply_frames -= 1;
                if self.reply_frames == 59
                    && let Some(id) = self.channel
                    && let Some(mut channel) = self.rtc.channel(id)
                {
                    let _ = channel.write(false, json!({ "type": "turn.created" }).to_string().as_bytes());
                }
                let tone: Vec<i16> =
                    (0..960).map(|n| (f32::sin((self.sent * 960 + n) as f32 * 0.0576) * 9000.0) as i16).collect();
                let mut packet = vec![0u8; 1500];
                if let (Ok(size), Some(mid)) = (self.encoder.encode(&tone, &mut packet), self.mid) {
                    let pt =
                        self.rtc.codec_config().find(|p| p.spec().codec == str0m::format::Codec::Opus).map(|p| p.pt());
                    if let (Some(pt), Some(writer)) = (pt, self.rtc.writer(mid)) {
                        let _ = writer.write(
                            pt,
                            Instant::now(),
                            str0m::media::MediaTime::from_millis(self.sent * 20),
                            packet[..size].to_vec(),
                        );
                    }
                }
                self.sent += 1;
                self.next_send += Duration::from_millis(20);
                continue;
            }
            let wait = wake.min(until).saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
            let _ = self.socket.set_read_timeout(Some(wait));
            let input = match self.socket.recv_from(&mut buffer) {
                Ok((n, source)) => match buffer[..n].try_into() {
                    Ok(contents) => str0m::Input::Receive(
                        Instant::now(),
                        str0m::net::Receive {
                            proto: str0m::net::Protocol::Udp,
                            source,
                            destination: self.local,
                            contents,
                        },
                    ),
                    Err(_) => continue,
                },
                Err(_) => str0m::Input::Timeout(Instant::now()),
            };
            if self.rtc.handle_input(input).is_err() {
                return;
            }
            if self.reply_frames == 0 {
                self.next_send = Instant::now();
            }
        }
    }
}
