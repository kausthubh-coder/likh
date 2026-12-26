//! One ElevenLabs Live session, start to Closed, on the `likh-voice` thread.
//! Same promises as the Codex session: the mic and speaker open only while
//! the call is up, every end closes them, and `Closed` is the last event.
//!
//! Audio: the mic path gives 48 kHz frames (after the echo canceller); they
//! go out as 16-bit little-endian PCM at the rate ElevenLabs asks for, in
//! 60 ms chunks. Replies come back the same way and are resampled to 48 kHz
//! for the speaker.

use crate::audio::{self, MicAudio, Resampler, Sink, Source};
use crate::eleven::{self, ElevenLabs};
use crate::media::FRAME;
use crate::qa::{self, Counts};
use crate::ws::{Polled, Socket};
use crate::{Command, Event};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

const STARTUP_LIMIT: Duration = Duration::from_secs(30);
const QUIET_LIMIT: Duration = Duration::from_secs(120);
const CALL_LIMIT: Duration = Duration::from_secs(30 * 60);
const TOOL_LIMIT: Duration = Duration::from_secs(90);
const TICK: Duration = Duration::from_millis(20);
const RECORDING_DELAY: Duration = Duration::from_millis(440);
/// Frames (20 ms) per audio message.
const CHUNK_FRAMES: usize = 3;
const MAX_TEXT_CHARS: usize = 4000;
const MAX_WAITING_TEXT: usize = 8;

/// The voice side's standing rules, ahead of the app's own instructions.
const RULES: &str = "You are likh Live, a voice assistant on the user's computer. \
Use only the tools likh supplies. Never say something happened unless a tool result says so. \
Keep answers short; they are spoken.";

pub(crate) struct Setup {
    pub(crate) microphone: Option<String>,
    pub(crate) tools: Vec<Value>,
    pub(crate) names: HashSet<String>,
    pub(crate) instructions: String,
    pub(crate) eleven: ElevenLabs,
    /// Stands in for the mic and speaker (tests, `LIKH_LIVE_AUDIO`).
    pub(crate) recording: Option<PathBuf>,
}

struct ToolCall {
    call_id: String,
    asked: Instant,
    answer: bool,
}

struct Session {
    setup: Setup,
    events: Sender<Event>,
    commands: Receiver<Command>,
    socket: Socket,
    mic_audio: Receiver<MicAudio>,
    mic_tx: Sender<MicAudio>,
    device_lost: Receiver<String>,
    device_lost_tx: Sender<String>,
    source: Option<Source>,
    sink: Option<Sink>,
    echo: Option<likh_echo::echo::EchoCanceller>,
    /// From the server's metadata; None until then.
    send_rate: Option<u32>,
    to_server: Resampler,
    from_server: Resampler,
    receive_rate: u32,
    ready: bool,
    recording_at: Option<Instant>,
    muted: bool,
    waiting_text: Vec<String>,
    tools: HashMap<String, ToolCall>,
    /// Calls the model was told had failed: their answers come too late.
    late: HashSet<String>,
    tool_count: u64,
    /// Audio with an event id at or below this was cut by an interruption.
    cut_through: i64,
    started: Instant,
    last_activity: Instant,
    next_frame: Instant,
    frame: [i16; FRAME],
    chunk: Vec<f32>,
    level_samples: Vec<i16>,
    scratch: Vec<f32>,
    counts: Counts,
    stopping: bool,
}

pub(crate) fn run(setup: Setup, commands: Receiver<Command>, events: Sender<Event>) {
    match open(setup, commands, events.clone()) {
        Ok(mut session) => {
            let end = session.live();
            session.close(end);
        }
        Err(reason) if reason.is_empty() => {}
        Err(reason) => {
            let _ = events.send(Event::Error(reason));
        }
    }
    let _ = events.send(Event::Closed);
}

fn open(setup: Setup, commands: Receiver<Command>, events: Sender<Event>) -> Result<Session, String> {
    let recording = setup
        .recording
        .clone()
        .or_else(|| std::env::var_os("LIKH_LIVE_AUDIO").filter(|p| !p.is_empty()).map(PathBuf::from));
    let source = recording.as_deref().map(Source::recording).transpose()?;

    let mut stop_asked = false;
    let mut held = Vec::new();
    let mut cancelled = || {
        loop {
            match commands.try_recv() {
                Ok(Command::Stop) | Err(TryRecvError::Disconnected) => stop_asked = true,
                Ok(other) => held.push(other),
                Err(TryRecvError::Empty) => break,
            }
        }
        stop_asked
    };
    let mut prompt = RULES.to_owned();
    if !setup.instructions.trim().is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(setup.instructions.trim());
    }
    let url = eleven::prepare(&setup.eleven, &setup.tools, &prompt, &mut cancelled)?;
    if cancelled() {
        return Err(String::new());
    }
    let mut socket = Socket::open(&url, &[])?;
    socket.send(json!({ "type": "conversation_initiation_client_data" }).to_string())?;

    let (mic_tx, mic_audio) = mpsc::channel();
    let (device_lost_tx, device_lost) = mpsc::channel();
    let now = Instant::now();
    let counts = Counts::default();
    qa::publish(&counts);
    let recorded = source.is_some();
    let mut session = Session {
        setup,
        events,
        commands,
        socket,
        mic_audio,
        mic_tx,
        device_lost,
        device_lost_tx,
        source,
        sink: recorded.then_some(Sink::Nowhere),
        echo: None,
        send_rate: None,
        to_server: Resampler::new(crate::media::RATE, 16_000),
        from_server: Resampler::new(16_000, crate::media::RATE),
        receive_rate: 16_000,
        ready: false,
        recording_at: None,
        muted: false,
        waiting_text: Vec::new(),
        tools: HashMap::new(),
        late: HashSet::new(),
        tool_count: 0,
        cut_through: -1,
        started: now,
        last_activity: now,
        next_frame: now,
        frame: [0; FRAME],
        chunk: Vec::with_capacity(FRAME),
        level_samples: Vec::with_capacity(FRAME * 2),
        scratch: Vec::new(),
        counts,
        stopping: false,
    };
    for command in held {
        session.command(command);
    }
    Ok(session)
}

/// Why the session ends; anything but Asked is said as an Error.
enum End {
    Asked,
    Failed(String),
}

impl Session {
    fn live(&mut self) -> End {
        loop {
            if self.stopping {
                return End::Asked;
            }
            if let Err(reason) = self.pass() {
                return if self.stopping { End::Asked } else { End::Failed(reason) };
            }
        }
    }

    fn pass(&mut self) -> Result<(), String> {
        loop {
            match self.commands.try_recv() {
                Ok(command) => self.command(command),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.stopping = true;
                    return Ok(());
                }
            }
        }
        if self.stopping {
            return Ok(());
        }
        loop {
            match self.socket.poll()? {
                Polled::Text(text) => {
                    let Ok(message) = serde_json::from_str::<Value>(&text) else { continue };
                    self.server(&message)?;
                }
                Polled::Nothing => break,
                Polled::Closed => return Err("ElevenLabs ended the call.".into()),
            }
        }
        while let Ok(audio) = self.mic_audio.try_recv() {
            if let Some(source) = &mut self.source {
                source.push(&audio, &mut self.scratch, self.echo.as_mut());
                if self.muted {
                    source.forget();
                }
            }
        }
        self.counts.echo = self.echo.as_ref().map(|echo| echo.stats());
        if let Ok(reason) = self.device_lost.try_recv() {
            return Err(reason);
        }
        self.send_due_audio()?;
        self.socket.flush()?;
        self.check_clocks()?;
        let wait = self.next_frame.saturating_duration_since(Instant::now()).min(TICK);
        std::thread::sleep(wait.max(Duration::from_millis(2)));
        Ok(())
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Stop => self.stopping = true,
            Command::Mute(muted) => {
                self.muted = muted;
                if muted {
                    self.emit(Event::Level(0.0));
                }
            }
            Command::Text(text) => {
                let text: String = text.trim().chars().take(MAX_TEXT_CHARS).collect();
                if text.is_empty() {
                    return;
                }
                self.last_activity = Instant::now();
                if self.ready {
                    self.interrupt_reply();
                    let _ = self.socket.send(json!({ "type": "user_message", "text": text }).to_string());
                } else if self.waiting_text.len() < MAX_WAITING_TEXT {
                    self.waiting_text.push(text);
                }
            }
            Command::ToolResult { id, success, items } => {
                if self.late.remove(&id) {
                    return;
                }
                let Some(call) = self.tools.remove(&id) else {
                    self.emit(Event::Error(format!("No tool call is waiting with id {id}.")));
                    return;
                };
                self.last_activity = Instant::now();
                if call.answer {
                    let result = eleven::result_text(&items);
                    let _ = self.socket.send(
                        json!({ "type": "client_tool_result", "tool_call_id": call.call_id, "result": result, "is_error": !success })
                            .to_string(),
                    );
                }
            }
        }
    }

    /// Everything ElevenLabs sends.
    fn server(&mut self, message: &Value) -> Result<(), String> {
        let kind = message["type"].as_str().unwrap_or_default().to_owned();
        if !kind.is_empty() && !self.counts.event_types.contains(&kind) {
            self.counts.event_types.insert(kind.clone());
            qa::publish(&self.counts);
        }
        match kind.as_str() {
            "conversation_initiation_metadata" => {
                let meta = &message["conversation_initiation_metadata_event"];
                let input = meta["user_input_audio_format"].as_str().unwrap_or("pcm_16000");
                let output = meta["agent_output_audio_format"].as_str().unwrap_or("pcm_16000");
                let (Some(send), Some(receive)) = (eleven::pcm_rate(input), eleven::pcm_rate(output)) else {
                    return Err(format!("ElevenLabs asked for audio Live can't use ({input}, {output})."));
                };
                self.send_rate = Some(send);
                self.to_server = Resampler::new(crate::media::RATE, send);
                self.receive_rate = receive;
                self.from_server = Resampler::new(receive, crate::media::RATE);
                self.open_devices()?;
                self.become_ready();
            }
            "ping" => {
                let id = message["ping_event"]["event_id"].clone();
                self.socket.send(json!({ "type": "pong", "event_id": id }).to_string())?;
            }
            "audio" => {
                let event = &message["audio_event"];
                let id = event["event_id"].as_i64().unwrap_or(i64::MAX);
                if id <= self.cut_through {
                    return Ok(());
                }
                let Some(encoded) = event["audio_base_64"].as_str() else { return Ok(()) };
                let Ok(bytes) = B64.decode(encoded) else { return Ok(()) };
                let samples: Vec<f32> =
                    bytes.as_chunks::<2>().0.iter().map(|&b| f32::from(i16::from_le_bytes(b)) / 32768.0).collect();
                self.scratch.clear();
                self.from_server.process(&samples, &mut self.scratch);
                let frame: Vec<i16> = self.scratch.iter().map(|&s| audio::to_i16(s)).collect();
                self.counts.received_frames += 1;
                if audio::audible(&frame) {
                    self.counts.voiced_frames += 1;
                    self.last_activity = Instant::now();
                }
                if let Some(sink) = &mut self.sink {
                    sink.play(&frame);
                }
            }
            "interruption" => {
                self.cut_through = message["interruption_event"]["event_id"].as_i64().unwrap_or(self.cut_through);
                self.interrupt_reply();
            }
            "user_transcript" => {
                let text = message["user_transcription_event"]["user_transcript"].as_str().unwrap_or("").trim();
                self.transcript("user", text);
            }
            "agent_response" => {
                let text = message["agent_response_event"]["agent_response"].as_str().unwrap_or("").trim();
                self.transcript("assistant", text);
            }
            "client_tool_call" => {
                let call = &message["client_tool_call"];
                let name = call["tool_name"].as_str().unwrap_or_default().to_owned();
                let call_id = call["tool_call_id"].as_str().unwrap_or_default().to_owned();
                let answer = call["expects_response"].as_bool().unwrap_or(true);
                if !self.setup.names.contains(&name) {
                    if answer {
                        self.socket.send(
                            json!({ "type": "client_tool_result", "tool_call_id": call_id, "result": "That tool isn't available.", "is_error": true })
                                .to_string(),
                        )?;
                    }
                    return Ok(());
                }
                self.tool_count += 1;
                let id = format!("tool-{}", self.tool_count);
                self.last_activity = Instant::now();
                let arguments = if call["parameters"].is_object() { call["parameters"].clone() } else { json!({}) };
                self.tools.insert(id.clone(), ToolCall { call_id, asked: Instant::now(), answer });
                self.emit(Event::Tool { id, name, arguments });
            }
            "client_error" => {
                let text = message["client_error_event"]["message"]
                    .as_str()
                    .or(message["message"].as_str())
                    .unwrap_or("ElevenLabs reported an error.");
                self.emit(Event::Error(text.chars().take(200).collect()));
            }
            _ => {}
        }
        Ok(())
    }

    fn transcript(&mut self, role: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        self.last_activity = Instant::now();
        self.emit(Event::Transcript { role: role.into(), text: text.into() });
    }

    fn open_devices(&mut self) -> Result<(), String> {
        if self.sink.is_some() {
            return Ok(());
        }
        self.source =
            Some(Source::mic(self.mic_tx.clone(), self.device_lost_tx.clone(), self.setup.microphone.as_deref())?);
        if let Some(source) = &mut self.source {
            // It opens with the call already up: nothing was said early.
            source.go_live();
        }
        let (sink, echo) = Sink::speaker(self.device_lost_tx.clone())?;
        self.sink = Some(sink);
        self.echo = Some(echo);
        Ok(())
    }

    fn become_ready(&mut self) {
        if self.ready {
            return;
        }
        self.ready = true;
        self.last_activity = Instant::now();
        self.next_frame = Instant::now();
        self.recording_at = Some(Instant::now() + RECORDING_DELAY);
        self.emit(Event::Ready);
        for text in std::mem::take(&mut self.waiting_text) {
            let _ = self.socket.send(json!({ "type": "user_message", "text": text }).to_string());
        }
    }

    fn interrupt_reply(&mut self) {
        if let Some(sink) = &mut self.sink
            && sink.interrupt()
        {
            self.counts.interruptions += 1;
        }
    }

    /// One 20 ms frame per tick once ready; every CHUNK_FRAMES go out as one message.
    fn send_due_audio(&mut self) -> Result<(), String> {
        let now = Instant::now();
        if !self.ready || now < self.next_frame {
            return Ok(());
        }
        let Some(rate) = self.send_rate else { return Ok(()) };
        if let Some(at) = self.recording_at
            && now >= at
            && let Some(source) = &mut self.source
        {
            source.begin();
            self.recording_at = None;
        }
        match &mut self.source {
            Some(source) => source.next_frame(&mut self.frame),
            None => self.frame.fill(0),
        }
        if self.muted {
            self.frame.fill(0);
        }
        if audio::audible(&self.frame) {
            self.last_activity = now;
        }
        let input: Vec<f32> = self.frame.iter().map(|&s| f32::from(s) / 32768.0).collect();
        self.to_server.process(&input, &mut self.chunk);
        self.counts.sent_frames += 1;
        if self.chunk.len() >= (rate as usize * CHUNK_FRAMES) / 50 {
            let mut bytes = Vec::with_capacity(self.chunk.len() * 2);
            for &sample in &self.chunk {
                bytes.extend_from_slice(&audio::to_i16(sample).to_le_bytes());
            }
            self.chunk.clear();
            self.socket.send(json!({ "user_audio_chunk": B64.encode(&bytes) }).to_string())?;
        }
        if !self.muted {
            self.level_samples.extend_from_slice(&self.frame);
            if self.level_samples.len() >= FRAME * 2 {
                let level = audio::level(&self.level_samples);
                self.level_samples.clear();
                self.emit(Event::Level(level));
            }
        }
        if self.counts.sent_frames.is_multiple_of(50) {
            qa::publish(&self.counts);
        }
        self.next_frame = (self.next_frame + TICK).max(now + Duration::from_millis(4));
        Ok(())
    }

    fn check_clocks(&mut self) -> Result<(), String> {
        let now = Instant::now();
        if !self.ready && now.duration_since(self.started) > STARTUP_LIMIT {
            return Err("Live didn't connect within 30 seconds.".into());
        }
        if now.duration_since(self.started) > CALL_LIMIT {
            return Err("Live ended after 30 minutes. Start it again to keep going.".into());
        }
        let late: Vec<String> = self
            .tools
            .iter()
            .filter(|(_, call)| now.duration_since(call.asked) > TOOL_LIMIT)
            .map(|(id, _)| id.clone())
            .collect();
        for id in late {
            if let Some(call) = self.tools.remove(&id) {
                if call.answer {
                    let _ = self.socket.send(
                        json!({ "type": "client_tool_result", "tool_call_id": call.call_id, "result": "The tool took too long and was cancelled.", "is_error": true, "error_type": "client_timeout" })
                            .to_string(),
                    );
                }
                self.late.insert(id);
            }
        }
        if self.ready && self.tools.is_empty() && now.duration_since(self.last_activity) > QUIET_LIMIT {
            return Err("Live ended after 2 minutes of quiet.".into());
        }
        Ok(())
    }

    fn close(mut self, end: End) {
        // The mic and speaker close first.
        self.source = None;
        self.sink = None;
        if let End::Failed(reason) = end {
            let _ = self.events.send(Event::Error(reason));
        }
        for (_, call) in self.tools.drain() {
            if call.answer {
                let _ = self.socket.send(
                    json!({ "type": "client_tool_result", "tool_call_id": call.call_id, "result": "Live ended.", "is_error": true }).to_string(),
                );
            }
        }
        self.socket.close();
        qa::publish(&self.counts);
    }

    fn emit(&mut self, event: Event) {
        if self.events.send(event).is_err() {
            self.stopping = true;
        }
    }
}
