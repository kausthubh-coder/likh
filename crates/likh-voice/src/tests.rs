use crate::audio::{self, Playback, Resampler, Source};
use crate::codex;
use crate::media::FRAME;
use crate::session as check;
use serde_json::json;

fn tool(name: &str) -> serde_json::Value {
    json!({ "type": "function", "name": name, "description": "d", "inputSchema": { "type": "object", "properties": {} } })
}

#[test]
fn tools_must_be_plain_named_functions() {
    let names = crate::check_tools(&[tool("t3_threads"), tool("point-at")]).expect("two good tools");
    assert_eq!(names.len(), 2);
    assert_eq!(crate::check_tools(&[tool("a"), tool("a")]), Err("Tool \"a\" is listed twice.".into()));
    assert_eq!(
        crate::check_tools(&[tool("has space")]),
        Err("Tool name \"has space\" must be 1 to 64 letters, digits, _ or -.".into())
    );
    let namespace = json!({ "type": "namespace", "name": "n", "description": "d", "tools": [] });
    assert_eq!(crate::check_tools(&[namespace]), Err("Tool \"n\" must have \"type\": \"function\".".into()));
    let no_schema = json!({ "type": "function", "name": "x", "description": "d" });
    assert_eq!(crate::check_tools(&[no_schema]), Err("Tool \"x\" needs an inputSchema object.".into()));
    let many: Vec<_> = (0..33).map(|n| tool(&format!("t{n}"))).collect();
    assert_eq!(crate::check_tools(&many), Err("Live takes at most 32 tools, not 33.".into()));
}

#[test]
fn bad_tools_fail_before_any_thread_starts() {
    let result = crate::start(vec![json!({ "type": "function" })], String::new());
    assert_eq!(result.err(), Some("Tool name \"\" must be 1 to 64 letters, digits, _ or -.".into()));
}

#[test]
fn errors_never_carry_tokens_or_urls() {
    let raw = "request failed: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig at https://chatgpt.com/backend-api/x id abcdefghijklmnopqrstuvwxyz012345 done";
    assert_eq!(codex::readable(raw), "request failed: at id done");
    assert_eq!(codex::readable("stream error: sk-proj-123 leaked"), "stream error: leaked");
    assert_eq!(codex::readable(""), "Codex reported an error.");
    assert_eq!(
        codex::readable("HTTP 429 Too Many Requests"),
        "ChatGPT's voice allowance is used up for now. Try Live again later."
    );
    assert_eq!(
        codex::readable("You've hit your usage limit"),
        "ChatGPT's voice allowance is used up for now. Try Live again later."
    );
    // Codex's own words when the plan runs out (2026-12-20), link and all.
    assert_eq!(
        codex::readable(
            "You\u{2019}ve hit your usage limit. Visit https://chatgpt.com/settings/usage to purchase more credits or try again at Dec 26th, 2026 5:38 PM."
        ),
        "ChatGPT's allowance is used up. Live is back Dec 26th, 2026 5:38 PM."
    );
    assert_eq!(
        codex::readable("usage limit: try again at https://evil.example/x"),
        "ChatGPT's voice allowance is used up for now. Try Live again later."
    );
    assert_eq!(
        codex::readable("status 401 Unauthorized"),
        "Codex isn't signed in. Run `codex login` with your ChatGPT account."
    );
    // Digits inside other numbers are not status codes.
    assert_eq!(codex::readable("session 14291 ended"), "session 14291 ended");
    assert_eq!(codex::readable(&"x ".repeat(300)).chars().count(), 200);
}

#[test]
fn every_mcp_server_is_found_and_odd_names_refuse() {
    let config = "model = \"x\"\n[mcp_servers.t3]\ncommand = \"t3\"\n[mcp_servers.playwright-1]\ncommand = \"p\"\n";
    let mut names = codex::mcp_names_in(config).expect("parses");
    names.sort();
    assert_eq!(names, vec!["playwright-1".to_string(), "t3".to_string()]);
    assert_eq!(codex::mcp_names_in("model = \"x\"\n"), Ok(Vec::new()));
    assert!(codex::mcp_names_in("[mcp_servers.\"a.b\"]\ncommand = \"x\"\n").is_err_and(|e| e.contains("\"a.b\"")));
    assert!(codex::mcp_names_in("[[[").is_err());
}

#[test]
fn only_a_chatgpt_sign_in_starts_live() {
    assert_eq!(check::check_account(&json!({ "account": { "type": "chatgpt" } })), Ok(()));
    assert!(check::check_account(&json!({ "account": { "type": "apiKey" } })).is_err_and(|e| e.contains("API key")));
    assert!(check::check_account(&json!({ "account": null })).is_err_and(|e| e.contains("isn't signed in")));
}

#[test]
fn tool_results_must_be_codex_content_items() {
    assert!(check::content_item_ok(&json!({ "type": "inputText", "text": "15 threads" })));
    assert!(check::content_item_ok(&json!({ "type": "inputImage", "imageUrl": "data:image/png;base64,AA" })));
    assert!(!check::content_item_ok(&json!({ "type": "inputText" })));
    assert!(!check::content_item_ok(&json!("15 threads")));
    assert!(!check::content_item_ok(&json!({ "type": "shell", "text": "rm" })));
}

#[test]
fn talking_over_the_reply_cuts_it() {
    for kind in [
        "input_transcript.added",
        "input_audio_buffer.speech_started",
        "turn.created",
        "response.cancelled",
        "turn.interrupted",
    ] {
        assert!(check::interrupts_reply(kind), "{kind}");
    }
    for kind in ["session.started", "output_transcript.added", "turn.done", "turn.delta"] {
        assert!(!check::interrupts_reply(kind), "{kind}");
    }
}

/// The reply goes out through `Playback::fill` and comes back into the mic
/// 30 ms later at half volume, the way a laptop's speakers reach its own mic.
/// Returns (mic power, cleaned power) over the last two of ten seconds, and
/// how many samples went in and came out.
fn speaker_into_mic(cancel: bool) -> (f64, f64, usize, usize) {
    const RATE: u32 = 48_000;
    const BUFFER: usize = 480;
    let playback = Playback::default();
    let (mut tap, mut echo) = likh_echo::echo::pair(RATE);
    let mut resampler = Resampler::new(RATE, RATE);
    let mut queue = std::collections::VecDeque::new();
    let mut scratch = Vec::new();
    let mut seed = 0x2545_F491u32;
    let mut noise = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / 8_388_608.0 - 1.0
    };
    let mut room = std::collections::VecDeque::from(vec![0.0f32; RATE as usize * 30 / 1000]);
    let (mut mic_power, mut clean_power, mut went_in, mut came_out) = (0.0f64, 0.0f64, 0usize, 0usize);
    for buffer in 0..1000 {
        // Speech-like: bursts of noise with short gaps.
        let talking = buffer % 50 < 40;
        let reply: Vec<f32> = (0..BUFFER).map(|_| if talking { noise() * 0.2 } else { 0.0 }).collect();
        playback.queue(&reply, RATE);
        let mut device = [0.0f32; BUFFER * 2];
        playback.fill(&mut device, 2, &mut tap);
        let samples: Vec<f32> = device
            .chunks(2)
            .map(|frame| {
                room.push_back(frame[0] * 0.5);
                room.pop_front().unwrap_or(0.0)
            })
            .collect();
        let settled = buffer >= 800;
        if settled {
            mic_power += samples.iter().map(|&s| f64::from(audio::to_i16(s)).powi(2)).sum::<f64>();
        }
        went_in += samples.len();
        let audio = audio::MicAudio { rate: RATE, samples };
        audio::queue_mic(
            &mut resampler,
            &mut queue,
            &audio,
            &mut scratch,
            cancel.then_some(&mut echo),
            audio::MIC_BACKLOG,
        );
        came_out += queue.len();
        if settled {
            clean_power += queue.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>();
        }
        queue.clear();
    }
    (mic_power, clean_power, went_in, came_out)
}

#[test]
fn the_reply_from_the_speaker_is_taken_out_of_the_mic() {
    let (mic, cleaned, went_in, came_out) = speaker_into_mic(true);
    assert_eq!(came_out, went_in, "every mic sample comes out once");
    let removed = 10.0 * (mic / cleaned.max(1.0)).log10();
    assert!(removed >= 15.0, "only {removed:.1} dB of the reply was removed");
    // Without the canceller the same wiring sends the reply straight back.
    let (mic, untouched, _, _) = speaker_into_mic(false);
    assert_eq!(untouched, mic);
}

#[test]
fn interrupting_drops_the_queued_reply() {
    let playback = Playback::default();
    playback.queue(&[0.5; 4800], 48_000);
    assert_eq!(playback.queued(), 4800);
    assert!(playback.interrupt());
    assert_eq!(playback.queued(), 0);
    assert!(!playback.interrupt(), "nothing left to drop");
    // The queue never holds more than two seconds.
    playback.queue(&vec![0.1; 48_000 * 3], 48_000);
    assert_eq!(playback.queued(), 96_000);
}

#[test]
fn resampling_keeps_duration_and_shape() {
    let mut out = Vec::new();
    let mut down = Resampler::new(48_000, 16_000);
    for _ in 0..10 {
        down.process(&[0.25; 480], &mut out);
    }
    assert_eq!(out.len(), 1600, "100 ms at 16 kHz");
    assert!(out[1..].iter().all(|&s| (s - 0.25).abs() < 1e-6), "a constant stays constant past the first sample");

    let mut up = Vec::new();
    let mut resampler = Resampler::new(44_100, 48_000);
    for _ in 0..100 {
        resampler.process(&[0.0; 441], &mut up);
    }
    assert!((up.len() as i64 - 48_000).abs() <= 1, "one second stays one second: {}", up.len());

    let ramp: Vec<f32> = (0..8).map(|n| n as f32).collect();
    let mut doubled = Vec::new();
    Resampler::new(1, 2).process(&ramp, &mut doubled);
    assert_eq!(doubled[..6], [0.0, 0.5, 1.0, 1.5, 2.0, 2.5], "starts on the first sample and interpolates between");
}

#[test]
fn level_reads_like_loudness() {
    assert_eq!(audio::level(&[0; FRAME]), 0.0);
    assert_eq!(audio::level(&[]), 0.0);
    assert!((audio::level(&[32767; FRAME]) - 1.0).abs() < 1e-3);
    let speech = audio::level(&[1036; FRAME]); // about -30 dBFS
    assert!((speech - 0.5).abs() < 0.01, "{speech}");
    assert!(!audio::audible(&[300; FRAME]));
    assert!(audio::audible(&[0, 0, -600]));
}

#[test]
fn a_recording_plays_once_then_silence() {
    let folder = std::env::temp_dir().join(format!("likh-voice-unit-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("temp folder");
    let path = folder.join("tone.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&path, spec).expect("wav");
    for _ in 0..1600 {
        writer.write_sample(8000i16).expect("sample");
        writer.write_sample(8000i16).expect("sample");
    }
    writer.finalize().expect("finalize");

    let mut source = Source::recording(&path).expect("reads");
    let mut frame = [0i16; FRAME];
    source.next_frame(&mut frame);
    assert!(frame.iter().all(|&s| s == 0), "silent until begin");
    source.begin();
    let mut voiced = 0;
    for _ in 0..10 {
        source.next_frame(&mut frame);
        if frame[FRAME / 2] != 0 {
            voiced += 1;
            assert!((i32::from(frame[FRAME / 2]) - 8000).abs() < 2, "{}", frame[FRAME / 2]);
        }
    }
    assert_eq!(voiced, 5, "100 ms is five 20 ms frames");
    let _ = std::fs::remove_dir_all(&folder);
    assert!(Source::recording(&folder.join("missing.wav")).is_err_and(|e| e.starts_with("Can't read the WAV file")));
}

/// Frames of 20 ms: a room's hum at `hum`, or a voice at `voice`.
fn early(parts: &[(usize, i16)]) -> std::collections::VecDeque<i16> {
    let tone = |n: usize, size: i16| (f64::from(size) * (n as f64 * 0.05).sin()) as i16;
    parts.iter().flat_map(|&(frames, size)| (0..frames * FRAME).map(move |n| tone(n, size))).collect()
}

/// Send everything that waits; the peak of each frame that went out.
fn sent(mut queue: std::collections::VecDeque<i16>) -> (Vec<u16>, audio::Pace) {
    let mut pace = audio::begin_catching_up(&mut queue);
    let mut out = Vec::new();
    loop {
        pace = audio::catch_up(&mut queue, pace);
        if queue.len() < FRAME {
            return (out, pace);
        }
        out.push(queue.drain(..FRAME).map(i16::unsigned_abs).max().unwrap_or(0));
    }
}

#[test]
fn words_said_while_connecting_all_arrive_and_only_silence_is_skipped() {
    // A quiet mic in a humming room, a loud one in a silent room, and a fan close by.
    for (hum, voice) in [(40, 420), (0, 12_000), (300, 9_000), (2_000, 8_000)] {
        // 0.6 s of nothing, a second of talk, a 1 s pause, a second of talk, 0.6 s of nothing.
        let (out, pace) = sent(early(&[(30, hum), (50, voice), (50, hum), (50, voice), (30, hum)]));
        let words = out.iter().filter(|&&p| p > (voice / 2).unsigned_abs()).count();
        assert_eq!(words, 100, "every frame of speech goes out: hum {hum}, voice {voice}");
        assert_eq!(pace, audio::Pace::Live);
        // 210 frames came in. What's left is speech, short pauses and soft edges.
        assert!(out.len() < 140, "{} frames for hum {hum}, voice {voice}", out.len());
        // The pause between the two is shorter, and still a pause.
        let first = out.iter().position(|&p| p > (voice / 2).unsigned_abs()).unwrap_or(0);
        let pause = out[first..].iter().skip(50).take_while(|&&p| p <= (voice / 2).unsigned_abs()).count();
        assert!((8..=20).contains(&pause), "{pause} frames");
        assert!(first >= 5, "the sound before the first word is kept");
    }
}

#[test]
fn a_silent_start_leaves_nothing_to_catch_up_on() {
    for hum in [0, 40, 600] {
        let mut queue = early(&[(150, hum)]);
        assert_eq!(audio::begin_catching_up(&mut queue), audio::Pace::Live, "hum {hum}");
        assert!(queue.len() <= FRAME * 8);
    }
}

#[test]
fn a_picked_model_is_used_unless_codex_says_it_isnt_there() {
    use crate::session::offered;
    let list = serde_json::json!([
        { "id": "quick", "serviceTiers": [{ "id": "priority" }] },
        { "id": "plain", "serviceTiers": [] },
    ]);
    assert_eq!(offered("quick", Some(&list)), Some(true));
    assert_eq!(offered("plain", Some(&list)), Some(false), "no fast lane to ask for");
    assert_eq!(offered("gone", Some(&list)), None);
    // No list yet, or one that failed: the call doesn't wait, and tries it.
    assert_eq!(offered("quick", None), Some(true));
    assert_eq!(offered("quick", Some(&serde_json::Value::Null)), Some(true));
}
