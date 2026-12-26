//! One Live session, start to Closed, on the `likh-voice` thread. A single
//! loop owns Codex's pipes, the call and the devices, waking at least every
//! 20 ms while the session lives; nothing of it outlasts `run`.

use crate::audio::{self, MicAudio, Sink, Source};
use crate::codex::{self, AppServer, FromCodex};
use crate::media::{FRAME, Happened, Media};
use crate::qa::{self, Counts};
use crate::{Command, Event};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

/// Startup, from `start` to Ready.
const STARTUP_LIMIT: Duration = Duration::from_secs(30);
/// No voice, text, tool or reply for this long ends the call: never a
/// forgotten open mic.
const QUIET_LIMIT: Duration = Duration::from_secs(120);
/// The longest call.
const CALL_LIMIT: Duration = Duration::from_secs(30 * 60);
/// How long the app has to answer a tool call.
const TOOL_LIMIT: Duration = Duration::from_secs(90);
/// After Stop, how long Codex gets to confirm before it is shut down anyway.
const STOP_GRACE: Duration = Duration::from_millis(1200);
/// Codex gets this long to exit on its own once its stdin closes.
const EXIT_GRACE: Duration = Duration::from_millis(600);
/// The loop wakes at least this often, so Stop is never kept waiting.
const TICK: Duration = Duration::from_millis(20);
/// The recording starts this long after Ready, like a person drawing breath.
const RECORDING_DELAY: Duration = Duration::from_millis(440);
/// Ready without a session event, once the channel has been open this long.
const READY_FALLBACK: Duration = Duration::from_millis(1500);
/// Typed messages held until the call is up.
const MAX_WAITING_TEXT: usize = 8;
const MAX_TEXT_CHARS: usize = 4000;

/// The thread's standing rules, in place of the coding prompt Codex puts ahead
/// of everything: about 7,000 tokens on every step, about work this thread can't do.
const THREAD_RULES: &str = "You are the action side of likh Live, a voice assistant on the user's computer. \
Use only the tools likh supplies in this conversation. You have no shell, files, web or other apps. \
Never say something happened unless a tool result says so. Keep answers short; they are spoken.";

pub(crate) struct Setup {
    pub(crate) microphone: Option<String>,
    pub(crate) tools: Vec<Value>,
    pub(crate) names: HashSet<String>,
    pub(crate) instructions: String,
    pub(crate) model: Option<&'static str>,
}

/// Codex's faster lane for a model.
const FAST: &str = "priority";

/// Where startup is: each step waits for one response from Codex.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Initialize(i64),
    Account(i64),
    Thread(i64),
    Realtime(i64),
    Live,
}

/// Why a session ends. Anything but `Asked` is said as an Error first.
#[derive(Debug, PartialEq)]
enum End {
    Asked,
    Failed(String),
}

struct ToolCall {
    rpc_id: Value,
    asked: Instant,
}

/// After Stop: when to give up waiting, and the stop request's id.
struct Stopping {
    deadline: Instant,
    request: Option<i64>,
    end: End,
}

struct Session {
    setup: Setup,
    workdir: PathBuf,
    events: Sender<Event>,
    commands: Receiver<Command>,
    codex_lines: Receiver<FromCodex>,
    mic_audio: Receiver<MicAudio>,
    device_lost: Receiver<String>,
    device_lost_tx: Sender<String>,
    server: AppServer,
    media: Media,
    offer: Option<String>,
    step: Step,
    /// The `model/list` request, and what it said. A thread doesn't wait for it.
    listing: Option<i64>,
    models: Option<Value>,
    thread_id: Option<String>,
    source: Option<Source>,
    /// A recording stands in for the mic and the speaker.
    recorded: bool,
    sink: Option<Sink>,
    ready: bool,
    channel_open_at: Option<Instant>,
    recording_at: Option<Instant>,
    muted: bool,
    waiting_text: Vec<String>,
    tools: HashMap<String, ToolCall>,
    /// Calls the model was told had failed: their answers come too late.
    late: HashSet<String>,
    tool_count: u64,
    turn_running: bool,
    started: Instant,
    last_activity: Instant,
    next_frame: Option<Instant>,
    frame: [i16; FRAME],
    level_samples: Vec<i16>,
    stopping: Option<Stopping>,
    counts: Counts,
    scratch: Vec<f32>,
    /// Paired with the open speaker; None with a recording or no devices.
    echo: Option<likh_echo::echo::EchoCanceller>,
}

pub(crate) fn run(setup: Setup, commands: Receiver<Command>, events: Sender<Event>) {
    match empty_folder() {
        Ok(folder) => {
            match open(setup, commands, events.clone(), &folder) {
                Ok(mut session) => {
                    let end = session.live();
                    session.close(end);
                }
                // An empty reason: the app stopped it before Codex started.
                Err(reason) if reason.is_empty() => {}
                Err(reason) => {
                    let _ = events.send(Event::Error(reason));
                }
            }
            let _ = std::fs::remove_dir_all(&folder);
        }
        Err(reason) => {
            let _ = events.send(Event::Error(reason));
        }
    }
    let _ = events.send(Event::Closed);
}

/// An empty folder for Codex to run in, so it sees no project.
fn empty_folder() -> Result<PathBuf, String> {
    let stamp =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.as_nanos()).unwrap_or(0);
    let folder = std::env::temp_dir().join(format!("likh-voice-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&folder).map_err(|_| "Live couldn't make its temporary folder.".to_string())?;
    Ok(folder)
}

/// Finds Codex, locks it down, starts it and asks to initialize.
fn open(setup: Setup, commands: Receiver<Command>, events: Sender<Event>, workdir: &Path) -> Result<Session, String> {
    // A bad recording should fail before any network call.
    let recording = std::env::var_os("LIKH_LIVE_AUDIO").filter(|path| !path.is_empty()).map(PathBuf::from);
    let source = recording.as_deref().map(Source::recording).transpose()?;
    let codex_path = codex::find()?;
    let (mic_tx, mic_audio) = mpsc::channel();
    let (device_lost_tx, device_lost) = mpsc::channel();
    // The mic is on from the start: connecting takes seconds, and people talk
    // as soon as they've pressed the key. Nothing leaves before the call is up.
    let source = match source {
        Some(recording) => recording,
        None => Source::mic(mic_tx, device_lost_tx.clone(), setup.microphone.as_deref())?,
    };
    let (media, offer) = Media::offer()?;

    // Listing Codex's features takes a moment; Stop must still be heard.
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
    let flags = codex::lockdown_flags(&codex_path, workdir, &mut cancelled)?;
    if cancelled() {
        return Err(String::new());
    }

    let (codex_tx, codex_lines) = mpsc::channel();
    let mut server = AppServer::spawn(&codex_path, workdir, &flags, codex_tx)?;
    let initialize = server.request(
        "initialize",
        json!({
            "clientInfo": { "name": "likh_live", "title": "likh Live", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": { "experimentalApi": true }
        }),
    );
    let initialize = match initialize {
        Ok(id) => id,
        Err(reason) => {
            server.shut_down(EXIT_GRACE);
            return Err(reason);
        }
    };
    let now = Instant::now();
    let counts = Counts { codex_pid: Some(server.pid()), ..Counts::default() };
    qa::publish(&counts);
    let mut session = Session {
        setup,
        workdir: workdir.to_path_buf(),
        events,
        commands,
        codex_lines,
        mic_audio,
        device_lost,
        device_lost_tx,
        server,
        media,
        offer: Some(offer),
        step: Step::Initialize(initialize),
        listing: None,
        models: None,
        thread_id: None,
        source: Some(source),
        recorded: recording.is_some(),
        sink: None,
        ready: false,
        channel_open_at: None,
        recording_at: None,
        muted: false,
        waiting_text: Vec::new(),
        tools: HashMap::new(),
        late: HashSet::new(),
        tool_count: 0,
        turn_running: false,
        started: now,
        last_activity: now,
        next_frame: None,
        frame: [0; FRAME],
        level_samples: Vec::with_capacity(FRAME * 2),
        stopping: None,
        counts,
        scratch: Vec::new(),
        echo: None,
    };
    for command in held {
        session.command(command);
    }
    Ok(session)
}

impl Session {
    /// Runs until the call ends. Every pass handles what arrived, sends the
    /// audio that is due, checks the clocks, then sleeps on the socket.
    fn live(&mut self) -> End {
        let mut happened = Vec::new();
        loop {
            if let Err(reason) = self.pass(&mut happened) {
                // Already stopping: nothing more is coming, so don't wait out the grace.
                if let Some(stopping) = self.stopping.take() {
                    return stopping.end;
                }
                self.begin_stop(End::Failed(reason));
            }
            if let Some(stopping) = &self.stopping {
                let acknowledged = stopping.request.is_none();
                if acknowledged || Instant::now() >= stopping.deadline {
                    let Some(stopping) = self.stopping.take() else { return End::Asked };
                    return stopping.end;
                }
            }
        }
    }

    fn pass(&mut self, happened: &mut Vec<Happened>) -> Result<(), String> {
        loop {
            match self.commands.try_recv() {
                Ok(command) => self.command(command),
                Err(TryRecvError::Empty) => break,
                // The app dropped its sender: nobody can stop the call later.
                Err(TryRecvError::Disconnected) => {
                    self.begin_stop(End::Asked);
                    break;
                }
            }
        }
        while let Ok(line) = self.codex_lines.try_recv() {
            match line {
                FromCodex::Message(message) => self.handle_codex(message)?,
                FromCodex::Gone => match &mut self.stopping {
                    Some(stopping) => stopping.request = None,
                    None => return Err("Codex stopped unexpectedly.".into()),
                },
            }
        }
        while let Ok(audio) = self.mic_audio.try_recv() {
            if let Some(source) = &mut self.source {
                source.push(&audio, &mut self.scratch, self.echo.as_mut());
                if self.muted {
                    source.forget();
                }
            }
            if !self.ready && !self.muted {
                self.level_samples.extend(self.scratch.iter().map(|&s| audio::to_i16(s)));
                self.show_level();
            }
        }
        self.counts.echo = self.echo.as_ref().map(|echo| echo.stats());
        if let Ok(reason) = self.device_lost.try_recv() {
            return Err(reason);
        }

        let wake = self.media.drive(happened)?;
        for event in happened.drain(..) {
            self.on_call(event)?;
        }
        if self.stopping.is_none() && self.step == Step::Live && !self.media.alive() {
            return Err("The call dropped.".into());
        }
        self.send_due_audio()?;
        self.check_clocks()?;

        let mut until = wake.min(Instant::now() + TICK);
        if let Some(next) = self.next_frame {
            until = until.min(next);
        }
        self.media.wait(until)
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Stop => self.begin_stop(End::Asked),
            Command::Mute(muted) => {
                self.muted = muted;
                if muted {
                    if let Some(source) = &mut self.source {
                        source.forget();
                    }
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
                    self.append_text(text);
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
                let (success, items) = if items.iter().all(content_item_ok) {
                    (success, items)
                } else {
                    (false, vec![text_item("likh returned a result in a shape Codex can't read.")])
                };
                let _ = self.server.respond(&call.rpc_id, json!({ "success": success, "contentItems": items }));
            }
        }
    }

    fn append_text(&mut self, text: String) {
        let Some(thread_id) = self.thread_id.clone() else { return };
        let _ = self
            .server
            .request("thread/realtime/appendText", json!({ "threadId": thread_id, "text": text, "role": "user" }));
    }

    /// Everything Codex sends: responses to our requests, its notifications,
    /// and its requests (tool calls, approvals).
    fn handle_codex(&mut self, message: Value) -> Result<(), String> {
        let method = message["method"].as_str().map(str::to_owned);
        if let Some(name) = &method
            && !self.counts.codex_methods.contains(name)
        {
            self.counts.codex_methods.insert(name.clone());
            qa::publish(&self.counts);
        }
        let has_id = message.get("id").is_some_and(|id| !id.is_null());
        match (method, has_id) {
            (Some(method), true) => self.codex_request(&method, &message),
            (Some(method), false) => self.codex_notification(&method, &message["params"]),
            (None, true) => self.codex_response(&message),
            (None, false) => Ok(()),
        }
    }

    fn codex_response(&mut self, message: &Value) -> Result<(), String> {
        let id = message["id"].as_i64();
        if let Some(stopping) = &mut self.stopping
            && stopping.request.is_some()
            && stopping.request == id
        {
            stopping.request = None;
            return Ok(());
        }
        if self.listing.is_some() && self.listing == id {
            self.listing = None;
            self.models = Some(message["result"]["data"].clone());
            return Ok(());
        }
        let failure = message.get("error").map(|error| codex::readable(error["message"].as_str().unwrap_or("")));
        let result = &message["result"];
        match self.step {
            Step::Initialize(expected) if id == Some(expected) => {
                if let Some(reason) = failure {
                    return Err(format!("Codex didn't start Live: {reason}"));
                }
                self.server.notify("initialized", json!({}))?;
                if self.setup.model.is_some() {
                    self.listing = Some(self.server.request("model/list", json!({}))?);
                }
                let account = self.server.request("account/read", json!({ "refreshToken": false }))?;
                self.step = Step::Account(account);
            }
            Step::Account(expected) if id == Some(expected) => {
                if let Some(reason) = failure {
                    return Err(format!("Codex couldn't read its sign-in: {reason}"));
                }
                check_account(result)?;
                let thread = self.server.request("thread/start", self.thread_params())?;
                self.step = Step::Thread(thread);
            }
            Step::Thread(expected) if id == Some(expected) => {
                if let Some(reason) = failure {
                    return Err(format!("Codex didn't open a Live thread: {reason}"));
                }
                let thread_id =
                    result["thread"]["id"].as_str().ok_or("Codex opened a thread without an id.")?.to_owned();
                let offer = self.offer.take().ok_or("Live lost its call offer.")?;
                let realtime = self.server.request("thread/realtime/start", self.realtime_params(&thread_id, offer))?;
                self.thread_id = Some(thread_id);
                self.step = Step::Realtime(realtime);
            }
            Step::Realtime(expected) if id == Some(expected) => {
                if let Some(reason) = failure {
                    return Err(format!("Codex didn't start the voice call: {reason}"));
                }
                self.step = Step::Live;
            }
            // Responses to appendText: a failure there is worth saying, not ending on.
            _ => {
                if let Some(reason) = failure {
                    self.emit(Event::Error(reason));
                }
            }
        }
        Ok(())
    }

    fn thread_params(&self) -> Value {
        let mut params = json!({
            "cwd": self.workdir.to_string_lossy(),
            "ephemeral": true,
            "environments": [],
            "approvalPolicy": "never",
            "sandbox": "read-only",
            "dynamicTools": self.setup.tools,
            "useSearchMcp": false,
            // Not `isolatedDynamicTools`, though it saves 6,000 tokens a step:
            // Codex won't start a voice call on an isolated thread.
            "baseInstructions": THREAD_RULES,
            "developerInstructions": self.setup.instructions,
        });
        if let Some((model, fast)) = self.setup.model.and_then(|m| Some((m, offered(m, self.models.as_ref())?))) {
            params["model"] = json!(model);
            if fast {
                params["serviceTier"] = json!(FAST);
            }
        }
        params
    }

    fn realtime_params(&self, thread_id: &str, offer: String) -> Value {
        let instructions = self.setup.instructions.trim();
        let initial: Vec<Value> = if instructions.is_empty() {
            Vec::new()
        } else {
            vec![json!({ "role": "developer", "text": instructions })]
        };
        json!({
            "threadId": thread_id,
            "version": "v3",
            "outputModality": "audio",
            "delegationAckFiller": false,
            "includeStartupContext": false,
            "initialItems": initial,
            "transport": { "type": "webrtc", "sdp": offer },
        })
    }

    fn codex_notification(&mut self, method: &str, params: &Value) -> Result<(), String> {
        if let Some(thread_id) = params["threadId"].as_str()
            && self.thread_id.as_deref().is_some_and(|ours| ours != thread_id)
        {
            return Ok(());
        }
        match method {
            "thread/realtime/sdp" => {
                let sdp = params["sdp"].as_str().ok_or("Codex sent an empty call answer.")?;
                self.media.accept_answer(sdp)?;
            }
            "thread/realtime/transcript/delta" if params["role"] == "user" => {
                self.last_activity = Instant::now();
                if let Some(more) = params["delta"].as_str().filter(|d| !d.is_empty()) {
                    self.emit(Event::Hearing(more.to_owned()));
                }
            }
            "thread/realtime/transcript/done" => {
                let text = params["text"].as_str().unwrap_or("").trim().to_owned();
                if !text.is_empty() {
                    self.last_activity = Instant::now();
                    let role = params["role"].as_str().unwrap_or("assistant").to_owned();
                    self.emit(Event::Transcript { role, text });
                }
            }
            "thread/realtime/error" => {
                return Err(codex::readable(params["message"].as_str().unwrap_or("")));
            }
            "thread/realtime/closed" => {
                if let Some(stopping) = &mut self.stopping {
                    stopping.request = None;
                } else {
                    let reason = params["reason"].as_str().map(codex::readable);
                    return Err(reason.unwrap_or_else(|| "Codex ended the call.".into()));
                }
            }
            "turn/started" => {
                self.turn_running = true;
                self.last_activity = Instant::now();
            }
            "turn/completed" => {
                self.turn_running = false;
                self.last_activity = Instant::now();
            }
            "error" if params["willRetry"] != true => {
                self.emit(Event::Error(codex::readable(params["error"]["message"].as_str().unwrap_or(""))));
            }
            _ => {}
        }
        Ok(())
    }

    /// Codex asks: the supplied tools go to the app; everything else
    /// (commands, file changes, permissions, questions) is refused here.
    fn codex_request(&mut self, method: &str, message: &Value) -> Result<(), String> {
        let rpc_id = &message["id"];
        let params = &message["params"];
        if method != "item/tool/call" {
            return self.server.refuse(rpc_id, "Live doesn't allow that.");
        }
        let name = params["tool"].as_str().unwrap_or("");
        let ours = self.thread_id.as_deref().is_some_and(|thread| params["threadId"] == thread);
        if !ours || !self.setup.names.contains(name) || self.stopping.is_some() {
            return self.server.respond(
                rpc_id,
                json!({ "success": false, "contentItems": [text_item("That tool isn't available.")] }),
            );
        }
        self.tool_count += 1;
        let id = format!("tool-{}", self.tool_count);
        self.last_activity = Instant::now();
        self.tools.insert(id.clone(), ToolCall { rpc_id: rpc_id.clone(), asked: Instant::now() });
        self.emit(Event::Tool { id, name: name.to_owned(), arguments: params["arguments"].clone() });
        Ok(())
    }

    /// The call's own events: connection, the events channel, the reply's audio.
    fn on_call(&mut self, happened: Happened) -> Result<(), String> {
        match happened {
            Happened::Connected if self.stopping.is_none() => {
                self.next_frame = Some(Instant::now());
                self.open_speaker()?;
            }
            Happened::Connected => {}
            Happened::ChannelOpen => self.channel_open_at = Some(Instant::now()),
            Happened::Data(event) => {
                let kind = event["type"].as_str().unwrap_or("").to_owned();
                if kind.is_empty() {
                    return Ok(());
                }
                if !self.counts.event_types.contains(&kind) {
                    self.counts.event_types.insert(kind.clone());
                    qa::publish(&self.counts);
                }
                if kind == "session.started" || kind == "session.created" {
                    self.become_ready();
                }
                if interrupts_reply(&kind) {
                    self.interrupt_reply();
                }
                if kind == "error" {
                    let message = event["error"]["message"].as_str().or(event["message"].as_str()).unwrap_or("");
                    self.emit(Event::Error(codex::readable(message)));
                }
            }
            Happened::Audio(samples) => {
                self.counts.received_frames += 1;
                if audio::audible(&samples) {
                    self.counts.voiced_frames += 1;
                    self.last_activity = Instant::now();
                }
                if let Some(sink) = &mut self.sink {
                    sink.play(&samples);
                }
            }
        }
        Ok(())
    }

    /// The speaker opens once the call is up, and closes with it.
    fn open_speaker(&mut self) -> Result<(), String> {
        if self.sink.is_some() {
            return Ok(());
        }
        if self.recorded {
            // Nothing is played aloud.
            self.sink = Some(Sink::Nowhere);
            return Ok(());
        }
        let (sink, echo) = Sink::speaker(self.device_lost_tx.clone())?;
        self.sink = Some(sink);
        self.echo = Some(echo);
        Ok(())
    }

    fn become_ready(&mut self) {
        if self.ready || self.stopping.is_some() {
            return;
        }
        self.ready = true;
        self.level_samples.clear();
        if let Some(source) = &mut self.source {
            source.go_live();
        }
        self.last_activity = Instant::now();
        self.recording_at = Some(Instant::now() + RECORDING_DELAY);
        self.emit(Event::Ready);
        for text in std::mem::take(&mut self.waiting_text) {
            self.append_text(text);
        }
    }

    fn interrupt_reply(&mut self) {
        if let Some(sink) = &mut self.sink
            && sink.interrupt()
        {
            self.counts.interruptions += 1;
        }
    }

    /// One 20 ms frame per tick while connected: the mic (or silence when
    /// muted or not ready), and the level every other frame.
    fn send_due_audio(&mut self) -> Result<(), String> {
        let Some(due) = self.next_frame else { return Ok(()) };
        let now = Instant::now();
        if now < due || !self.media.connected() || self.stopping.is_some() {
            return Ok(());
        }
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
        if self.muted || !self.ready {
            self.frame.fill(0);
        }
        if self.ready && audio::audible(&self.frame) {
            self.last_activity = now;
        }
        self.media.send(&self.frame)?;
        self.counts.sent_frames += 1;
        if self.ready && !self.muted {
            self.level_samples.extend_from_slice(&self.frame);
            self.show_level();
        }
        if self.counts.sent_frames.is_multiple_of(50) {
            qa::publish(&self.counts);
        }
        // Never more than one frame per pass; a late loop doesn't burst.
        self.next_frame = Some((due + TICK).max(now + Duration::from_millis(4)));
        Ok(())
    }

    /// Every 40 ms of sound.
    fn show_level(&mut self) {
        if self.level_samples.len() >= FRAME * 2 {
            let level = audio::level(&self.level_samples);
            self.level_samples.clear();
            self.emit(Event::Level(level));
        }
    }

    fn check_clocks(&mut self) -> Result<(), String> {
        let now = Instant::now();
        if let Some(open_at) = self.channel_open_at
            && !self.ready
            && now.duration_since(open_at) >= READY_FALLBACK
        {
            self.become_ready();
        }
        if self.stopping.is_some() {
            return Ok(());
        }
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
                let _ = self.server.respond(&call.rpc_id, json!({ "success": false, "contentItems": [text_item("The tool took too long and was cancelled.")] }));
                self.late.insert(id);
            }
        }
        let busy = self.turn_running || !self.tools.is_empty();
        if self.ready && !busy && now.duration_since(self.last_activity) > QUIET_LIMIT {
            return Err("Live ended after 2 minutes of quiet.".into());
        }
        Ok(())
    }

    /// Asks Codex to end the call and stops sending audio. The loop gives it
    /// `STOP_GRACE` before closing regardless.
    fn begin_stop(&mut self, end: End) {
        if self.stopping.is_some() {
            return;
        }
        // The mic and speaker close the moment stopping starts.
        self.source = None;
        self.sink = None;
        let request = match &self.thread_id {
            Some(thread_id) if self.step == Step::Live || matches!(self.step, Step::Realtime(_)) => {
                self.server.request("thread/realtime/stop", json!({ "threadId": thread_id })).ok()
            }
            _ => None,
        };
        self.stopping = Some(Stopping { deadline: Instant::now() + STOP_GRACE, request, end });
    }

    /// Tells the app why, if it wasn't asked, and lets go of everything.
    fn close(mut self, end: End) {
        if let End::Failed(reason) = end {
            let _ = self.events.send(Event::Error(reason));
        }
        // Tool calls still waiting get a clean refusal rather than silence.
        for (_, call) in self.tools.drain() {
            let _ = self
                .server
                .respond(&call.rpc_id, json!({ "success": false, "contentItems": [text_item("Live ended.")] }));
        }
        self.source = None;
        self.sink = None;
        self.media.hang_up();
        self.server.shut_down(EXIT_GRACE);
        qa::publish(&self.counts);
    }

    /// Sends to the app; if the app has gone, the session ends.
    fn emit(&mut self, event: Event) {
        if self.events.send(event).is_err() {
            self.begin_stop(End::Asked);
        }
    }
}

/// Does this sign-in have `model`, and in the fast lane? None when it doesn't.
/// A list that didn't come in time isn't a no.
pub(crate) fn offered(model: &str, models: Option<&Value>) -> Option<bool> {
    let Some(list) = models.and_then(Value::as_array) else { return Some(true) };
    let found = list.iter().find(|m| m["id"] == model)?;
    Some(found["serviceTiers"].as_array().is_some_and(|tiers| tiers.iter().any(|t| t["id"] == FAST)))
}

/// Only a ChatGPT sign-in: Live never falls back to a paid API key.
pub(crate) fn check_account(result: &Value) -> Result<(), String> {
    match result["account"]["type"].as_str() {
        Some("chatgpt") => Ok(()),
        Some("apiKey") => {
            Err("Codex is signed in with an API key. Live only uses a ChatGPT sign-in: run `codex login`.".into())
        }
        _ => Err("Codex isn't signed in. Run `codex login` with your ChatGPT account.".into()),
    }
}

/// Server events after which the rest of the queued reply must not play: the
/// user started talking (Codex 0.178's v3 sends `input_transcript.added` as
/// they do), the reply was cut, or a new turn began.
pub(crate) fn interrupts_reply(kind: &str) -> bool {
    kind == "input_transcript.added"
        || kind.contains("speech_started")
        || kind.contains("speech.started")
        || kind.contains("interrupt")
        || kind.contains("cancel")
        || kind.contains("output_audio_buffer.cleared")
        || kind == "turn.created"
}

fn text_item(text: &str) -> Value {
    json!({ "type": "inputText", "text": text })
}

/// Codex's content items: text, an image URL or an audio URL.
pub(crate) fn content_item_ok(item: &Value) -> bool {
    match item["type"].as_str() {
        Some("inputText") => item["text"].is_string(),
        Some("inputImage") => item["imageUrl"].is_string(),
        Some("inputAudio") => item["audioUrl"].is_string(),
        _ => false,
    }
}
