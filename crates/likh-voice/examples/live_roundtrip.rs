//! One real Live call through the installed, signed-in Codex, with a WAV file
//! for the mic and nothing played aloud. Uses ChatGPT plan allowance.
//!
//! ```sh
//! say -o /tmp/q.wav --data-format=LEI16@24000 "What is the test number? Use the tool."
//! LIKH_LIVE_AUDIO=/tmp/q.wav cargo run --example live_roundtrip
//! ```
//!
//! Passes when: Ready, the user's words come back as a transcript, the model
//! calls `get_test_number` (answered with 42), the assistant says 42, its
//! audio decodes, Stop gives Closed within two seconds, and Codex is gone.
//!
//! `--typed-stop` instead mutes the recording, types the question with
//! `Command::Text`, and sends Stop while the spoken answer is still arriving.

use likh_voice::{Command, Event};
use serde_json::json;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

const CALL_BUDGET: Duration = Duration::from_secs(45);

fn main() {
    if std::env::var_os("LIKH_LIVE_AUDIO").is_none() {
        eprintln!("Set LIKH_LIVE_AUDIO=<file.wav>; this example never opens a real mic.");
        std::process::exit(2);
    }
    let tools = vec![json!({
        "type": "function",
        "name": "get_test_number",
        "description": "Returns likh's test number. Call it whenever the user asks for the test number.",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
    })];
    let instructions =
        "This is likh's automated voice test. When the user asks for the test number, hand the request to \
        Codex, which must call get_test_number. Then say only: The test number is <number>. No greeting."
            .to_string();

    let typed_stop = std::env::args().any(|arg| arg == "--typed-stop");
    let started = Instant::now();
    let (commands, events) = match likh_voice::start(tools, instructions) {
        Ok(pair) => pair,
        Err(reason) => {
            println!("FAIL start: {reason}");
            std::process::exit(1);
        }
    };
    println!("start returned in {} ms", started.elapsed().as_millis());

    let ms = || started.elapsed().as_millis();
    let mut ready = false;
    let mut user_heard = false;
    let mut tool_called = false;
    let mut voiced_at_tool = u64::MAX;
    let mut said_42 = false;
    let mut errors = Vec::new();
    let mut levels = 0u32;
    let mut muted_levels = 0u32;
    let mut stop_sent: Option<Instant> = None;
    let mut closed_after_stop = None;
    loop {
        let mid_reply = typed_stop && likh_voice::qa::counts().voiced_frames >= voiced_at_tool.saturating_add(10);
        if stop_sent.is_none() && (said_42 || mid_reply || started.elapsed() > CALL_BUDGET) {
            if mid_reply {
                println!(
                    "{:>6} ms  reply audio arriving ({} voiced frames)",
                    ms(),
                    likh_voice::qa::counts().voiced_frames
                );
            }
            println!("{:>6} ms  -> Stop", ms());
            let _ = commands.send(Command::Stop);
            stop_sent = Some(Instant::now());
        }
        let event = match events.recv_timeout(Duration::from_millis(200)) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                println!("events ended without Closed");
                break;
            }
        };
        match event {
            Event::Ready => {
                ready = true;
                println!("{:>6} ms  Ready", ms());
                if typed_stop {
                    let _ = commands.send(Command::Mute(true));
                    let _ = commands.send(Command::Text("What is the test number? Please check with the tool.".into()));
                    println!("{:>6} ms  -> Mute(true), Text", ms());
                }
            }
            Event::Level(level) => {
                levels += 1;
                if typed_stop && level > 0.0 {
                    muted_levels += 1;
                }
            }
            Event::Hearing(_) => {}
            Event::Transcript { role, text } => {
                println!("{:>6} ms  {role}: {text}", ms());
                if role == "user" {
                    user_heard = true;
                } else if tool_called && (text.contains("42") || text.to_lowercase().contains("forty-two")) {
                    said_42 = true;
                }
            }
            Event::Tool { id, name, arguments } => {
                println!("{:>6} ms  tool {id}: {name} {arguments}", ms());
                tool_called = name == "get_test_number";
                voiced_at_tool = likh_voice::qa::counts().voiced_frames;
                let items = vec![json!({ "type": "inputText", "text": "{\"testNumber\":42}" })];
                let _ = commands.send(Command::ToolResult { id, success: tool_called, items });
            }
            Event::Error(reason) => {
                println!("{:>6} ms  Error: {reason}", ms());
                errors.push(reason);
            }
            Event::Closed => {
                closed_after_stop = stop_sent.map(|at| at.elapsed());
                println!("{:>6} ms  Closed", ms());
                break;
            }
        }
    }

    let counts = likh_voice::qa::counts();
    let codex_gone = counts.codex_pid.is_some_and(process_gone);
    println!(
        "sent {} frames, received {} ({} voiced), interruptions {}, level events {levels}",
        counts.sent_frames, counts.received_frames, counts.voiced_frames, counts.interruptions
    );
    println!("server event types: {:?}", counts.event_types);
    println!("codex methods: {:?}", counts.codex_methods);
    let spoken_checks = [("user transcript", user_heard), ("assistant said 42 after the tool", said_42)];
    let typed_checks =
        [("no mic level while muted", muted_levels == 0), ("stopped mid-reply", !said_42 && counts.voiced_frames > 0)];
    let mode_checks = if typed_stop { typed_checks } else { spoken_checks };
    let checks = [
        ("Ready", ready),
        mode_checks[0],
        mode_checks[1],
        ("tool call", tool_called),
        ("reply audio decoded", counts.voiced_frames > 0),
        ("Closed within 2 s of Stop", closed_after_stop.is_some_and(|took| took < Duration::from_secs(2))),
        ("codex app-server gone", codex_gone),
        ("no errors", errors.is_empty()),
    ];
    let mut pass = true;
    for (name, ok) in checks {
        println!("{} {name}", if ok { "ok  " } else { "FAIL" });
        pass &= ok;
    }
    if let Some(took) = closed_after_stop {
        println!("stop to Closed {} ms", took.as_millis());
    }
    println!("{}", if pass { "PASS" } else { "ISSUES" });
    std::process::exit(if pass { 0 } else { 1 });
}

#[path = "../tests/support/mod.rs"]
mod support;
use support::process_gone;
