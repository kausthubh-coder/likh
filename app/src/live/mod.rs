//! The physical Live shortcut toggles one call. No tasks, polling, mic or model
//! are running for Live while Likh is idle. A dedicated actor keeps platform
//! calls off the audio, hotkey and display threads.
mod instant;
#[cfg(test)]
mod tests;
mod tools;

use crate::diagnostics::Span;
use crate::dictation::Input;
use crate::pill::live::{self, Badge, Board, Change, Plane, Pointer, Tap};
use crate::pill::{Pill, Show};
use crate::settings::Settings;
use likh_desktop::{Ask, Note, Said, Yes, doubts, takes_back};
use likh_voice::{Command, Event};
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::{self, Receiver, RecvTimeoutError, Sender},
};
use std::time::{Duration, Instant};
use tools::{Answer, BY_LIKH, Call, Reply, Worker, message};

/// Words count as the end of a sentence once nothing was said for this long.
const SENTENCE_GAP: Duration = Duration::from_millis(300);
/// The mic's level above which someone is talking.
const TALKING: f32 = 0.45;
/// The model may still ask for something likh already did, this long after.
const ECHO_OF_INSTANT: Duration = Duration::from_secs(8);
/// Whom and what the person named counts for this long.
const REMEMBERED: Duration = Duration::from_secs(120);
/// A countdown that keeps being talked over this long becomes a question.
const TALKED_OVER: Duration = Duration::from_secs(15);

static SERIAL: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
pub struct Options {
    desktop: bool,
    sessions: bool,
    visuals: bool,
}
impl From<&Settings> for Options {
    fn from(s: &Settings) -> Self {
        Self { desktop: s.live_desktop, sessions: s.live_sessions, visuals: s.live_visuals }
    }
}

#[derive(Clone, Copy, Serialize)]
pub struct Status {
    phase: &'static str,
    muted: bool,
    showing: bool,
    tools_completed: u64,
    tools_failed: u64,
}
impl Status {
    const IDLE: Self = Self { phase: "idle", muted: false, showing: false, tools_completed: 0, tools_failed: 0 };
}

static STATUS: Mutex<Status> = Mutex::new(Status::IDLE);
pub fn idle() -> bool {
    status().phase == "idle"
}
pub fn status() -> Status {
    *STATUS.lock().unwrap_or_else(|err| err.into_inner())
}

#[derive(Clone)]
struct Stop {
    voice: Sender<Command>,
    ended: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
}
impl Stop {
    fn now(&self) {
        if !self.cancelled.swap(true, Ordering::AcqRel) {
            let _ = self.voice.send(Command::Stop);
        }
    }
    fn wait(&self) {
        self.now();
        let deadline = Instant::now() + Duration::from_millis(2400);
        while !self.ended.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
static CURRENT: Mutex<Option<Stop>> = Mutex::new(None);

pub fn shutdown() {
    let stop = CURRENT.lock().unwrap_or_else(|err| err.into_inner()).clone();
    if let Some(stop) = stop {
        stop.wait();
    }
}

pub struct Active {
    pub id: u64,
    taps: Sender<Tap>,
    stop: Stop,
}

impl Active {
    pub fn start(inputs: Sender<Input>, pill: Pill, settings: &Settings) -> Result<Self, String> {
        let options = Options::from(settings);
        if !pill.available() {
            return Err("Live needs a visible pill. Try restarting Likh.".into());
        }
        if likh_desktop::screen_locked() {
            return Err("Unlock the screen to start Live.".into());
        }
        let id = SERIAL.fetch_add(1, Ordering::Relaxed);
        let (taps, presses) = mpsc::channel();
        let worker = Worker::start(options)?;
        let specs = tools::specs(options);
        let (voice, events) = likh_voice::start_with_mic(
            specs,
            tools::rules(options),
            settings.microphone.as_ref().map(|m| m.id.clone()),
            Some(settings.live_model.id()),
        )?;
        let stop = Stop { voice: voice.clone(), ended: Arc::default(), cancelled: worker.cancellation() };
        let cancel = stop.clone();
        *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop.clone());
        let task = std::thread::Builder::new().name("likh-live".into()).spawn(move || {
            let mut room = Room::new(pill, voice, worker, options);
            room.run(events, presses, &cancel);
            cancel.ended.store(true, Ordering::Release);
            let _ = inputs.send(Input::LiveEnded(id));
        });
        if task.is_err() {
            stop.now();
            *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return Err("Could not start Live.".into());
        }
        crate::hotkey::watch_escape_for_action(true);
        Ok(Self { id, taps, stop })
    }
    pub fn tap(&self, tap: Tap) {
        if tap == Tap::Stop {
            self.stop.now();
        } else {
            let _ = self.taps.send(tap);
        }
    }
    pub fn finish_before_dictation(&self) -> bool {
        self.stop.wait();
        self.stop.ended.load(Ordering::Acquire)
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        self.stop.now();
        *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        crate::hotkey::watch_escape_for_action(false);
    }
}

struct Approval {
    serial: u64,
    call: Call,
    request: String,
    /// The person's own words can answer this one.
    said: Option<Said>,
    /// It goes by itself at this moment, unless they stop it.
    goes_at: Option<Instant>,
    since: Instant,
    /// How much of their sentence was said before the question came up.
    from: usize,
}

/// A sentence the person said.
struct Sentence {
    at: Instant,
    text: String,
    /// The people it already sent a message to: one wish, one message.
    sent: Vec<String>,
}

/// What the person is saying and has said, for deciding what they asked for.
struct Heard {
    /// The sentence still being said.
    partial: String,
    partial_sent: Vec<String>,
    grew: Instant,
    /// When the mic last heard a voice.
    loud: Instant,
    said: VecDeque<Sentence>,
    /// Likh or the model already acted on this sentence.
    acted: bool,
    /// When the model last asked for something on the desktop.
    asked: Option<Instant>,
    /// The model has taken its first step since they last spoke.
    answered: bool,
}

impl Default for Heard {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            partial: String::new(),
            partial_sent: Vec::new(),
            grew: now,
            loud: now,
            said: VecDeque::new(),
            acted: false,
            asked: None,
            answered: true,
        }
    }
}

impl Heard {
    fn more(&mut self, text: &str) {
        if self.partial.is_empty() {
            self.acted = false;
        }
        self.answered = false;
        // One sentence, however long: keep the memory bounded.
        if self.partial.len() < 4000 {
            self.partial.push_str(text);
        }
        self.grew = Instant::now();
    }
    /// The sentence is over, and this is all of it.
    fn whole(&mut self, text: &str) {
        if self.partial.is_empty() {
            // It never came in pieces, so the model may have been first.
            self.acted = self.asked.is_some_and(|at| at.elapsed() < ECHO_OF_INSTANT);
        }
        text.clone_into(&mut self.partial);
    }
    fn next_sentence(&mut self) {
        let text = std::mem::take(&mut self.partial);
        let sent = std::mem::take(&mut self.partial_sent);
        if takes_back(&text) {
            self.said.clear();
        }
        self.said.push_back(Sentence { at: Instant::now(), text, sent });
        self.said.retain(|s| s.at.elapsed() < REMEMBERED);
    }
    /// Did they ask for this lately, and not take it back?
    fn asked_for(&self, what: &Said) -> bool {
        let wish = |text: &str, sent: &[String]| {
            what.heard(text) && !matches!(what, Said::Person { name, .. } if sent.contains(name))
        };
        wish(&self.partial, &self.partial_sent)
            || (!takes_back(&self.partial)
                && self.said.iter().any(|s| s.at.elapsed() < REMEMBERED && wish(&s.text, &s.sent)))
    }
    /// A message to this person went: what they said so far has had its effect.
    fn sent_to(&mut self, name: &str) {
        self.partial_sent.push(name.to_owned());
        for sentence in &mut self.said {
            sentence.sent.push(name.to_owned());
        }
    }
}

/// Which of the known ways a tool failed. The reason itself can hold what's on
/// screen, so it never goes in the trace.
fn kind_of(reason: &str) -> &'static str {
    const KINDS: &[(&str, &str)] = &[
        ("Accessibility permission", "no Accessibility permission"),
        ("Screen Recording permission", "no Screen Recording permission"),
        ("likh's own window", "likh's own window was in front"),
        ("no window open", "the app shows no window"),
        ("window in front changed", "another window came to the front"),
        ("picture", "the picture was out of date"),
        ("there's no ", "no such control"),
        ("There's no ", "no such menu item"),
        ("controls are called", "several controls with that name"),
        ("keyboard focus", "the keyboard was elsewhere"),
        ("Skipped", "the person said no"),
        ("needs the person", "it needed the person"),
        ("long enough", "it took too long"),
    ];
    KINDS.iter().find(|(words, _)| reason.contains(words)).map_or("another reason", |(_, kind)| kind)
}

/// Something likh did by itself as the person said it.
struct Deed {
    id: String,
    step: serde_json::Value,
    at: Instant,
    /// What the screen said after it, once it's done.
    after: Option<Vec<serde_json::Value>>,
}

struct Room {
    pill: Pill,
    voice: Sender<Command>,
    worker: Worker,
    options: Options,
    online: bool,
    /// The mic is on, though the call isn't up yet.
    early: bool,
    muted: bool,
    pending: Option<Approval>,
    running: Option<&'static str>,
    queue: VecDeque<Call>,
    board: Board,
    pointer: Pointer,
    pointer_drawn: Instant,
    choice: Option<(String, Instant)>,
    heard: Heard,
    deeds: Vec<Deed>,
    /// Likh is waiting for the person to let go of the mouse.
    paused: bool,
    info: Status,
    levels: [f32; 7],
    last: Option<(Badge, bool)>,
    last_signal: Instant,
    error: Option<String>,
    /// `likh_desktop::screen_locked`, asked once a second while a call is up. A test swaps it.
    locked: fn() -> bool,
    lock_checked: Option<Instant>,
    /// The tool under way, for the trace.
    timing: Option<Span>,
    /// Why Live ended by itself, when it wasn't an error.
    ended: Option<&'static str>,
}

impl Room {
    fn new(pill: Pill, voice: Sender<Command>, worker: Worker, options: Options) -> Self {
        Self {
            pill,
            voice,
            worker,
            options,
            online: false,
            early: false,
            muted: false,
            pending: None,
            running: None,
            queue: VecDeque::new(),
            board: Board::default(),
            pointer: Pointer::default(),
            pointer_drawn: Instant::now(),
            choice: None,
            heard: Heard::default(),
            deeds: Vec::new(),
            paused: false,
            info: Status::IDLE,
            levels: [0.; 7],
            last: None,
            last_signal: Instant::now(),
            error: None,
            locked: likh_desktop::screen_locked,
            lock_checked: None,
            timing: None,
            ended: None,
        }
    }

    fn run(&mut self, events: Receiver<Event>, presses: Receiver<Tap>, stop: &Stop) {
        self.pill.show(Show::Hidden);
        self.redraw(false);
        let mut connecting = Some(Span::start("live.connect"));
        loop {
            if stop.cancelled.load(Ordering::Acquire) {
                break;
            }
            // A locked computer has nobody at it: the mic closes rather than
            // keep listening to the room. Coding jobs it started carry on.
            if self.lock_checked.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
                self.lock_checked = Some(Instant::now());
                if (self.locked)() {
                    self.ended = Some("Live ended when the screen locked.");
                    break;
                }
                self.warm();
            }
            while let Ok(tap) = presses.try_recv() {
                self.tap(tap);
            }
            while let Ok(reply) = self.worker.replies.try_recv() {
                self.receive(reply);
            }
            if self.pending.as_ref().is_some_and(|p| p.call.since.elapsed() >= Duration::from_secs(60)) {
                self.dismiss("Approval expired. Do not retry without asking.");
            }
            if self.choice.as_ref().is_some_and(|(_, at)| at.elapsed() >= Duration::from_secs(55)) {
                self.tap(Tap::Clear);
            }
            self.weigh();
            self.at_once(false);
            self.next();
            self.redraw(false);
            self.point();
            // Windows rounds a wait up to its next 15.6 ms tick: asking for 16
            // would show the pointer at half the frames.
            let wait = if self.pointer.moving() { 8 } else { 16 };
            match events.recv_timeout(Duration::from_millis(wait)) {
                Ok(Event::Ready) => {
                    self.online = true;
                    if let Some(span) = connecting.take() {
                        span.end(Ok(()));
                    }
                }
                Ok(Event::Level(level)) => {
                    self.early = true;
                    if !self.muted {
                        self.levels.rotate_left(1);
                        self.levels[6] = level;
                        if level > TALKING {
                            self.heard.loud = Instant::now();
                        }
                        self.redraw(true);
                    }
                }
                Ok(Event::Tool { id, name, arguments }) => {
                    let call = Call::new(id, name, arguments);
                    // From the last sound they made to the model's first step.
                    if !self.heard.answered {
                        self.heard.answered = true;
                        Span::since("live.first_step", self.heard.loud).with("tool", call.name.as_str()).end(Ok(()));
                    }
                    // Whatever this sentence asked for, the model has it now.
                    if call.name == "desktop_do" {
                        self.heard.acted = true;
                        self.heard.asked = Some(Instant::now());
                    }
                    if self.queue.len() >= 8 {
                        self.reply(call.id, Err("Finish current steps first.".into()));
                    } else {
                        self.queue.push_back(call);
                    }
                }
                Ok(Event::Hearing(more)) => {
                    self.heard.more(&more);
                    self.hesitate();
                }
                Ok(Event::Transcript { role, text }) if role == "user" => {
                    if stop_phrase(&text) {
                        stop.now();
                        break;
                    }
                    self.heard.whole(&text);
                    // It may be the end of what they said before the question.
                    if self.pending.as_ref().is_some_and(|p| self.heard.loud >= p.since) {
                        self.hesitate();
                    }
                    self.at_once(true);
                    self.heard.next_sentence();
                    if let Some(p) = &mut self.pending {
                        p.from = 0;
                    }
                }
                Ok(Event::Transcript { .. }) => {}
                Ok(Event::Error(reason)) => {
                    self.error = Some(reason);
                    break;
                }
                Ok(Event::Closed) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        stop.now();
        self.pending = None;
        self.queue.clear();
        self.pill.paint(Plane::Art, vec![]);
        self.pill.paint(Plane::Voice, vec![]);
        self.pill.paint(Plane::Pointer, vec![]);
        if let Some(reason) = self.error.take() {
            crate::diagnostics::warn("live", "Live ended with an error. The pill shows the reason.");
            self.pill.show(Show::Error(reason));
        } else if let Some(why) = self.ended {
            self.pill.show(Show::Note(why.into()));
        }
        // Synchronize mic ownership before the dictation key can open it.
        let deadline = Instant::now() + Duration::from_secs(2);
        while let Some(wait) = deadline.checked_duration_since(Instant::now()) {
            if matches!(events.recv_timeout(wait), Ok(Event::Closed) | Err(_)) {
                break;
            }
        }
        self.info.phase = "idle";
        self.info.muted = false;
        self.info.showing = false;
        *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = self.info;
    }

    fn next(&mut self) {
        if self.running.is_some() || self.pending.is_some() {
            return;
        }
        let Some(mut call) = self.queue.pop_front() else { return };
        if self.already_done(&mut call) {
            return;
        }
        if call.since.elapsed() >= Duration::from_secs(60) {
            self.reply(call.id, Err("Too late to run that step. Check the current screen first.".into()));
            return;
        }
        if call.name == "show" {
            if !self.options.visuals {
                self.reply(call.id, Err("Drawing is off for this conversation".into()));
                return;
            }
            if self.options.desktop && (call.args["action"] == "draw" || call.args.get("x").is_some()) {
                self.send_job(call, None);
            } else {
                self.draw(call.id, call.args);
            }
            return;
        }
        self.send_job(call, None);
    }
    /// Do a short command the moment it's said. `finished`: the sentence is over
    /// for sure, not only quiet for a moment.
    fn at_once(&mut self, finished: bool) {
        let free = self.running.is_none() && self.pending.is_none() && self.queue.is_empty();
        if !self.options.desktop || self.muted || self.heard.acted || self.heard.partial.is_empty() || !free {
            return;
        }
        let over = finished || (self.heard.grew.elapsed() >= SENTENCE_GAP && self.heard.loud.elapsed() >= SENTENCE_GAP);
        let step = if over { instant::step(&self.heard.partial) } else { None };
        let Some(step) = step.or_else(|| instant::opening(&self.heard.partial)) else { return };
        self.heard.acted = true;
        let id = format!("{BY_LIKH}{}", SERIAL.fetch_add(1, Ordering::Relaxed));
        self.deeds.retain(|d| d.at.elapsed() < ECHO_OF_INSTANT);
        self.deeds.push(Deed { id: id.clone(), step: step.clone(), at: Instant::now(), after: None });
        self.send_job(Call::new(id, "desktop_do".into(), serde_json::json!({"steps": [step]})), None);
    }

    /// The model heard it too. Take the step likh already did out of its call,
    /// and answer the call when that was all of it.
    fn already_done(&mut self, call: &mut Call) -> bool {
        if call.name != "desktop_do" {
            return false;
        }
        let Some(steps) = call.args.get_mut("steps").and_then(|v| v.as_array_mut()) else { return false };
        let mut after = None;
        while let Some(first) = steps.first() {
            let fresh = |d: &Deed| d.at.elapsed() < ECHO_OF_INSTANT && d.after.is_some();
            let Some(at) = self.deeds.iter().position(|d| fresh(d) && instant::same_deed(&d.step, first)) else {
                break;
            };
            after = self.deeds.remove(at).after;
            // The steps after an app opens are for that app: opening it again
            // does nothing, or brings it back if the person went elsewhere.
            if first["do"] == "open" && steps.len() > 1 {
                return false;
            }
            steps.remove(0);
        }
        let Some(after) = after.filter(|_| steps.is_empty()) else { return false };
        let items = [message("Likh already did this as the person said it, once."), after].concat();
        self.reply(call.id.clone(), Ok(items));
        true
    }

    /// Does what the person said answer the question on the pill?
    fn weigh(&mut self) {
        let talking = self.heard.loud.elapsed() < Duration::from_secs(1);
        let Some(p) = &mut self.pending else { return };
        let Some(said) = &p.said else { return };
        let Some(goes_at) = p.goes_at else {
            if self.heard.asked_for(said) {
                match said.hold() {
                    Some(hold) => p.goes_at = Some(Instant::now() + hold),
                    None => self.allow(Yes::Words),
                }
            }
            return;
        };
        // They may be saying "no": their words arrive a moment after their voice.
        if talking && p.since.elapsed() > TALKED_OVER {
            p.said = None;
            p.goes_at = None;
        } else if talking {
            p.goes_at = Some(goes_at.max(Instant::now() + Duration::from_secs(2)));
        } else if Instant::now() >= goes_at {
            self.allow(Yes::Words);
        }
    }

    /// A "no" or "wait" since the question came up: from now on only a tap answers it.
    fn hesitate(&mut self) {
        if let Some(p) = &mut self.pending
            && doubts(since(&self.heard.partial, p.from))
        {
            p.said = None;
            p.goes_at = None;
        }
    }

    /// The step on the pill goes ahead.
    fn allow(&mut self, yes: Yes) {
        let Some(request) = self.pending.take() else { return };
        if request.call.since.elapsed() < Duration::from_secs(60) {
            if let Some(Said::Person { name, .. }) = &request.said {
                self.heard.sent_to(name);
            }
            self.send_job(request.call, Some(yes));
        } else {
            self.skip(request.call, "Too late: the person's answer came after a minute. Do not retry unless they ask.");
        }
    }

    fn skip(&mut self, call: Call, why: &str) {
        if call.name == "desktop_do" {
            self.running = Some(call.title());
            self.worker.skip(call, why.into());
        } else {
            self.reply(call.id, Err(why.into()));
        }
    }

    fn draw(&mut self, id: String, args: serde_json::Value) {
        let expects_choice = args["action"] == "card" && args["choices"].as_array().is_some_and(|v| !v.is_empty());
        match self.board.update(args) {
            Ok(frames) => {
                self.end_choice("Replaced without choosing");
                self.pill.paint(Plane::Art, frames);
                // Keep the original tool call open: a real choice is its result,
                // never an invented user message or an approval for a write.
                if expects_choice {
                    self.choice = Some((id, Instant::now()));
                } else {
                    self.reply(id, Ok(message(if self.board.visible() { "Shown on screen" } else { "Cleared" })));
                }
            }
            Err(e) => self.reply(id, Err(e)),
        }
    }
    /// The app in front gets its controls ready before anyone asks for them: a
    /// browser takes over two seconds. Nothing is read or sent.
    fn warm(&self) {
        if self.options.desktop && self.running.is_none() {
            self.worker.warm();
        }
    }
    fn send_job(&mut self, call: Call, yes: Option<Yes>) {
        let id = call.id.clone();
        let steps = call.args["steps"].as_array().map_or(1, Vec::len);
        self.timing = Some(Span::start("live.tool").with("tool", call.name.as_str()).with("steps", steps));
        self.running = Some(call.title());
        if let Err(reason) = self.worker.submit(call, yes) {
            self.running = None;
            self.reply(id, Err(reason));
        }
    }
    fn receive(&mut self, reply: Reply) {
        // A note comes ahead of its call's answer: that call is still running.
        if !matches!(reply, Reply::Note(_)) {
            self.running = None;
            self.paused = false;
            let timing = self.timing.take();
            if let (Some(span), Reply::Answer(_, result)) = (timing, &reply) {
                span.end(result.as_ref().map(|_| ()).map_err(|reason| kind_of(reason).to_owned()));
            }
        }
        match reply {
            Reply::Note(Note::Paused) => self.paused = true,
            Reply::Note(Note::Resumed) => self.paused = false,
            Reply::Note(Note::Aim(aim)) => {
                let native = |(x, y): (f64, f64)| [x as f32, y as f32];
                self.pointer.go(aim.from.map(native), native(aim.to), aim.unit as f32, crate::pill::animations_off());
                self.pointer_drawn = Instant::now();
            }
            // Nothing likh does by itself is worth a question: the model asks for it.
            Reply::Review(call, _) if call.by_likh() => {
                self.deeds.retain(|d| d.id != call.id);
                self.skip(call, "It needs the person.");
            }
            Reply::Review(call, Ask { text, said }) => {
                let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
                let since = Instant::now();
                let from = self.heard.partial.len();
                self.pending = Some(Approval { serial, call, request: text, said, goes_at: None, since, from });
            }
            Reply::Answer(id, result) if id.starts_with(BY_LIKH) => match result {
                Ok(items) => {
                    if let Some(deed) = self.deeds.iter_mut().find(|d| d.id == id) {
                        deed.after = Some(items);
                    }
                }
                // It didn't work, so the model's own try is the first.
                Err(_) => {
                    self.deeds.retain(|d| d.id != id);
                    self.pointer.leave();
                }
            },
            Reply::Answer(id, result) => {
                if result.is_err() {
                    self.pointer.leave();
                }
                self.reply(id, result);
            }
            Reply::Drawing(id, Ok(args)) => self.draw(id, args),
            Reply::Drawing(id, Err(reason)) => self.reply(id, Err(reason)),
        }
    }
    /// One frame of the pointer, at most every 12 ms.
    fn point(&mut self) {
        let dt = self.pointer_drawn.elapsed();
        if dt < Duration::from_millis(12) {
            return;
        }
        self.pointer_drawn = Instant::now();
        match self.pointer.step(dt.as_secs_f32().min(0.05)) {
            Ok(Change::Nothing) => {}
            Ok(Change::Moved(frame)) => self.pill.paint(Plane::Pointer, vec![frame]),
            // Only a picture: without it the step still runs.
            Ok(Change::Gone) | Err(_) => self.pill.paint(Plane::Pointer, vec![]),
        }
    }
    fn reply(&mut self, id: String, result: Answer) {
        let success = result.is_ok();
        let items = match result {
            Ok(items) => {
                self.info.tools_completed += 1;
                items
            }
            Err(reason) => {
                self.info.tools_failed += 1;
                // A run that stopped partway says what's on screen now.
                message(&reason.chars().take(8000).collect::<String>())
            }
        };
        let _ = self.voice.send(Command::ToolResult { id, success, items });
    }
    fn dismiss(&mut self, why: &str) {
        if let Some(p) = self.pending.take() {
            self.skip(p.call, why);
        }
    }

    fn end_choice(&mut self, reason: &str) {
        if let Some((id, _)) = self.choice.take() {
            self.reply(id, Err(reason.into()));
        }
    }

    fn tap(&mut self, tap: Tap) {
        match tap {
            Tap::Stop => {
                let _ = self.voice.send(Command::Stop);
            }
            Tap::Mute => {
                self.muted = !self.muted;
                self.levels.fill(0.);
                let _ = self.voice.send(Command::Mute(self.muted));
            }
            Tap::Allow(n) | Tap::Deny(n) => {
                if self.pending.as_ref().is_some_and(|p| p.serial == n) {
                    if matches!(tap, Tap::Allow(_)) {
                        self.allow(Yes::Tap);
                    } else {
                        self.dismiss("Skipped. Do not retry unless the person asks.");
                    }
                }
            }
            Tap::Clear => {
                self.end_choice("Dismissed without choosing.");
                let _ = self.board.update(serde_json::json!({"action":"clear"}));
                self.pill.paint(Plane::Art, vec![]);
            }
            Tap::Turn(dir) => {
                if let Ok(frame) = self.board.turn(dir) {
                    self.pill.paint(Plane::Art, vec![frame]);
                }
            }
            Tap::Choice { revision, index } => {
                if let Some(choice) = self.board.choose(revision, index)
                    && let Some((id, _)) = self.choice.take()
                {
                    let selected = serde_json::json!({"choice":choice,"index":index,"permission_granted":false});
                    self.reply(id, Ok(message(&selected.to_string())));
                    self.tap(Tap::Clear);
                }
            }
        }
    }
    fn redraw(&mut self, level_changed: bool) {
        let (state, phase) = if let Some(p) = &self.pending {
            // Rounded up, so the last second shows as 1.
            let goes_in =
                p.goes_at.map(|at| at.saturating_duration_since(Instant::now()).as_millis().div_ceil(1000) as u8);
            (Badge::Confirm { serial: p.serial, request: p.request.clone(), goes_in }, "review")
        } else if self.muted {
            (Badge::Muted, "muted")
        } else if self.paused {
            (Badge::Working("Waiting for you"), "paused")
        } else if let Some(title) = self.running {
            (Badge::Working(title), "working")
        } else if !self.online {
            // The mic is already on: what's said now is heard once the call is up.
            (if self.early { Badge::Early } else { Badge::Starting }, "connecting")
        } else {
            (Badge::Listening, "listening")
        };
        let art = self.board.visible();
        self.info.phase = phase;
        self.info.muted = self.muted;
        self.info.showing = art;
        *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = self.info;
        if self.last.as_ref().is_some_and(|(last, shown)| *last == state && *shown == art)
            && (!level_changed
                || self.muted
                || self.pending.is_some()
                || self.last_signal.elapsed() < Duration::from_millis(36))
        {
            return;
        }
        match live::badge(&state, &self.levels, art) {
            Ok(frame) => {
                self.pill.paint(Plane::Voice, vec![frame]);
                self.last = Some((state, art));
                self.last_signal = Instant::now();
            }
            Err(e) => self.dismiss(&e),
        }
    }
}

/// What was said after the first `from` bytes, from the start of its word.
fn since(text: &str, from: usize) -> &str {
    let from = (0..=from.min(text.len())).rev().find(|&at| text.is_char_boundary(at)).unwrap_or(0);
    let start = text.get(..from).and_then(|before| before.rfind(char::is_whitespace)).unwrap_or(0);
    text.get(start..).unwrap_or_default()
}

fn stop_phrase(text: &str) -> bool {
    let s = text.trim().trim_matches(|v: char| v.is_ascii_punctuation()).trim().to_lowercase();
    matches!(
        s.as_str(),
        "stop" | "stop live" | "end live" | "stop listening" | "likh stop" | "likh, stop" | "cancel live"
    )
}
