//! likh-desktop: accessibility-first computer use for likh Live.
//!
//! The model gets three client tools (`Desktop::tools`): look, take a picture,
//! and do a list of steps (`run`). Each reads or acts
//! on the window in front through the OS's accessibility layer (Windows UI
//! Automation, macOS Accessibility) and falls back to synthetic input only
//! inside the window it confirmed, after asking the person. A named window
//! behind it can be read and used too, through its own controls only: mouse
//! and keyboard never reach a window that isn't in front.
//!
//! Contract with the parent:
//!
//! - Create `Desktop`, call `execute`, `approval` and `reset` on one dedicated
//!   tool thread. It holds COM and Accessibility handles, so it isn't `Send`.
//! - Before `execute`, call `approval` with the same name and args. When it
//!   returns `Some(text)`, show the text and call `execute` only after the
//!   person says yes. `execute` refuses a call that needs approval unless
//!   `approval` returned that exact text for that exact call just before.
//!   `Err` from `approval` means: don't ask, report the error to the model.
//! - `desktop_do` goes through `Run::parse` and `advance` instead: the same
//!   checks, one step at a time, stopping with `Turn::Ask` when a step needs
//!   the person. `Ask::said` marks the ones their own words can answer.
//! - Coordinates are logical pixels, origin at the primary display's
//!   top-left, y down (see `geometry`). `Desktop::target` gives an overlay a
//!   target's rect by id.
//! - Nothing runs while idle: no threads, timers, hooks or polling.
//! - Every tool refuses while the screen is locked. `screen_locked` lets the
//!   parent end a conversation when the person locks the computer.

#![cfg_attr(test, allow(clippy::panic, clippy::unwrap_used, clippy::expect_used))]

mod consent;
mod geometry;
mod image;
mod look;
mod os;
mod policy;
mod run;
mod takeover;
mod targets;
mod tools;

use std::cell::Cell;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

pub use consent::{Said, doubts, takes_back};
pub use geometry::Rect;
use geometry::{Display, display_for, point_to_native, to_logical};
use policy::{Combo, KeyVerdict, Mod, Platform};
pub use run::{Ask, Note, Run, Turn, Yes};
use takeover::InputWatch;
use targets::{Snapshot, clip};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollDir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Button {
    Left,
    Right,
    Middle,
}

/// A listed target as an overlay needs it.
#[derive(Clone, Debug, PartialEq)]
pub struct TargetInfo {
    pub id: String,
    pub role: String,
    pub name: String,
    /// Logical pixels, origin at the primary display's top-left.
    pub rect: Rect,
    /// Device pixels per logical pixel on the display that shows it.
    pub scale: f64,
}

/// Where a call is about to act, for the pointer Live draws. Native units, the
/// same as `Desktop::annotation_rect`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aim {
    /// Where a drag starts.
    pub from: Option<(f64, f64)>,
    pub to: (f64, f64),
    /// Native units per logical pixel on that display.
    pub unit: f64,
}

/// What the parent shows the model and the person about the coordinate system.
pub const COORDINATES: &str = "logical pixels, origin at the primary display's top-left, y down";

/// Targets older than this are re-read before anything uses them.
const OBSERVATION_TTL: Duration = Duration::from_secs(300);
/// Most controls one look walks.
const WALK_BUDGET: usize = 1500;
const DEFAULT_TARGETS: usize = 80;
/// After an action likh looks this often, and answers once what changed has
/// held still this long.
const SETTLE_STEP: Duration = Duration::from_millis(25);
const SETTLE_QUIET: Duration = Duration::from_millis(90);
/// Nothing changed yet: how long a press may still be on its way (a page that
/// asks a server first). A look too early costs the model another round trip,
/// which is seconds.
const PRESS_LIMIT: Duration = Duration::from_millis(700);
/// The same for typing, scrolling and settings, which show at once.
const EDIT_LIMIT: Duration = Duration::from_millis(250);
/// Fewer named controls than this say too little about a window to work from,
/// so a picture goes along with the list.
const THIN: usize = 8;
/// The longest a key is held down in one step.
const HOLD_LIMIT: f64 = 10.0;
/// The app gets at most this long to hold still, longer while it says it's loading.
const SETTLE_LIMIT: Duration = Duration::from_millis(1500);
const LOADING_LIMIT: Duration = Duration::from_millis(4000);
/// How long a link or an open app may take to come to the front, and a new app to start.
const LINK_LIMIT: Duration = Duration::from_millis(3000);
const LAUNCH_LIMIT: Duration = Duration::from_millis(8000);
/// How long a field may take to get the keyboard once it's asked.
const FOCUS_LIMIT: Duration = Duration::from_millis(400);
/// Text fields whose text one look reads: a round trip each.
const VALUES_READ: usize = 40;
const LOCKED: &str = "The screen is locked. Nothing was read or done. Unlock it, then ask again.";

/// When likh last pressed Esc itself. The system reports it back to likh like
/// anyone's, and Esc is also how a person ends the call.
static OWN_ESCAPE: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// How long after pressing it an Esc that arrives is still likh's own.
const ESCAPE_ECHO: Duration = Duration::from_millis(300);

fn note_escape(combo: &Combo) {
    if combo.key == policy::Key::Escape {
        *OWN_ESCAPE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
}

/// The Esc that just arrived is one likh pressed in the app in front.
pub fn escape_was_ours() -> bool {
    OWN_ESCAPE.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|at| at.elapsed() < ESCAPE_ECHO)
}

/// May likh see other apps' windows, not only their controls? macOS keeps
/// that behind the Screen Recording permission.
pub fn pictures_allowed() -> bool {
    os::pictures_allowed()
}

/// Has macOS ask for that permission. It asks once; after that the person
/// changes it in System Settings.
pub fn ask_for_pictures() {
    os::ask_for_pictures();
}

/// The lock screen (on Windows also the sign-in screen or a UAC prompt) has
/// the keyboard and mouse: nothing on the desktop is the person's to act on.
pub fn screen_locked() -> bool {
    os::screen_locked()
}

struct Target {
    id: String,
    element: os::Element,
    snap: Snapshot,
}

struct Bound {
    window: os::Window,
    displays: Vec<Display>,
    targets: Vec<Target>,
    /// Every control as the model would read it, listed or not, for the diff
    /// after the next action.
    lines: Vec<look::Line>,
    /// `signature` of the walk this look came from.
    signature: u64,
    /// The look listed static text too.
    include_text: bool,
    /// The whole look, as text.
    full: String,
    /// Asked for by name and not in front: only its controls' own actions
    /// work, and every change asks, since the person may not see it.
    behind: bool,
    at: Instant,
}

#[derive(Clone, Copy)]
struct Guards {
    /// The window in front must still be the one observed.
    foreground: bool,
    /// Recent keyboard or mouse use by the person stops an action.
    input: bool,
}

/// The last picture the model was given, so it can say where to click in the
/// picture's own pixels instead of working out the screen's.
struct Shot {
    window: os::Window,
    /// What it shows, in logical pixels.
    area: Rect,
    /// Logical pixels per picture pixel.
    per_px: f64,
}

impl Shot {
    /// A pixel of it, as a logical point on the screen with the window where it
    /// is `now`. `unit`: native units per logical one there.
    fn on_screen(&self, now: &Rect, unit: f64, x: f64, y: f64) -> Result<(f64, f64), String> {
        let then = &self.window.rect;
        if (then.w - now.w).abs() > 2.0 || (then.h - now.h).abs() > 2.0 {
            return Err(
                "The window changed size since the last picture. Take a new one with desktop_screenshot.".into()
            );
        }
        let (w, h) = (self.area.w / self.per_px, self.area.h / self.per_px);
        if !(0.0..=w).contains(&x) || !(0.0..=h).contains(&y) {
            return Err(format!("({x:.0}, {y:.0}) is outside the picture, which is {w:.0}x{h:.0}."));
        }
        Ok((
            self.area.x + x * self.per_px + (now.x - then.x) / unit,
            self.area.y + y * self.per_px + (now.y - then.y) / unit,
        ))
    }
}

/// Puts text in the field that has the keyboard, by way of the clipboard.
pub type Paste = fn(&str) -> Result<(), String>;

/// The last look the model was given: what "changed" is measured from.
struct Shown {
    window: os::Window,
    lines: Vec<look::Line>,
}

pub struct Desktop {
    os: os::Os,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    bound: Option<Bound>,
    shown: Option<Shown>,
    shot: Option<Shot>,
    /// The app's own paste. Without it every line is typed, and an editor
    /// indents each one again.
    paste: Option<Paste>,
    /// What likh last typed, and where: a countdown shows it before it's sent.
    draft: Option<(os::Window, String)>,
    /// Likh's last step selected text: typing now would take its place.
    selected: bool,
    watch: InputWatch,
    /// Hash of the call and the exact text `approval` last asked about.
    pending: Cell<Option<u64>>,
    guards: Guards,
    /// `screen_locked`, read before every tool. A test swaps in a fixed answer.
    locked: fn() -> bool,
    /// How long ago the OS saw the keyboard or mouse. A test swaps it too.
    last_input: fn(&os::Os) -> Option<Duration>,
}

impl Default for Desktop {
    fn default() -> Self {
        Self::new()
    }
}

enum ClickAt {
    Target(String),
    /// What the model says is there, if it said.
    Point(f64, f64, Option<String>),
}

enum Open {
    App(String),
    Url(String),
}

/// What `desktop_set` changes, through the control's own accessibility API.
enum Setting {
    Expanded(bool),
    Number(f64),
}

enum Call {
    Observe {
        app: Option<String>,
        query: Option<String>,
        include_text: bool,
        max: usize,
    },
    Screenshot {
        target: Option<String>,
    },
    Click {
        at: ClickAt,
        button: Button,
        clicks: u32,
        held: Vec<Mod>,
    },
    Move {
        at: ClickAt,
    },
    Type {
        target: Option<String>,
        text: String,
        replace: bool,
    },
    /// `hold`: keep it down this long, as games and cameras in 3D editors need.
    Key {
        combo: Combo,
        target: Option<String>,
        repeat: u32,
        hold: Option<Duration>,
    },
    /// An item in the app's own menu bar, from the menu to the item.
    Menu {
        path: Vec<String>,
    },
    Scroll {
        at: Option<ClickAt>,
        dir: ScrollDir,
        amount: u32,
    },
    Set {
        target: String,
        setting: Setting,
    },
    Drag {
        from: ClickAt,
        to: ClickAt,
        button: Button,
        held: Vec<Mod>,
    },
    Open(Open),
}

/// An app the model named: a name, never a path, never a shell.
fn app_name(name: &str) -> Result<String, String> {
    let app = policy::check_app_name(name)?;
    if policy::is_shell_program(&app) {
        return Err(format!("likh doesn't open or use {app}: it runs commands"));
    }
    Ok(app)
}

/// A target, or a point given as two numbers.
fn place(m: &Map<String, Value>, target: &str, x: &str, y: &str) -> Result<ClickAt, String> {
    match (opt_str(m, target)?, opt_num(m, x)?, opt_num(m, y)?) {
        (Some(t), None, None) => Ok(ClickAt::Target(t)),
        (there, Some(x), Some(y)) => Ok(ClickAt::Point(x, y, there)),
        _ => Err(format!("give either {target}, or both {x} and {y}")),
    }
}

fn button(m: &Map<String, Value>) -> Result<Button, String> {
    match opt_str(m, "button")?.as_deref() {
        None | Some("left") => Ok(Button::Left),
        Some("right") => Ok(Button::Right),
        Some("middle") => Ok(Button::Middle),
        Some(other) => Err(format!("button \"{other}\" isn't left, right or middle")),
    }
}

/// Keys held while the mouse does something.
fn held(m: &Map<String, Value>) -> Result<Vec<Mod>, String> {
    opt_str(m, "keys")?.map_or(Ok(Vec::new()), |keys| policy::parse_held(&keys))
}

fn args_object<'a>(args: &'a Value, allowed: &[&str]) -> Result<&'a Map<String, Value>, String> {
    let empty: &'static Map<String, Value> = {
        static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
        EMPTY.get_or_init(Map::new)
    };
    let map = match args {
        Value::Object(m) => m,
        Value::Null => empty,
        _ => return Err("arguments must be an object".into()),
    };
    if let Some(bad) = map.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!("unknown argument \"{bad}\"; this tool takes {}", allowed.join(", ")));
    }
    Ok(map)
}

fn opt_str(map: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn opt_bool(map: &Map<String, Value>, key: &str) -> Result<bool, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("{key} must be true or false")),
    }
}

fn opt_int(map: &Map<String, Value>, key: &str, default: u64, max: u64) -> Result<u64, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => match v.as_u64() {
            Some(n) if (1..=max).contains(&n) => Ok(n),
            _ => Err(format!("{key} must be a whole number from 1 to {max}")),
        },
    }
}

fn opt_num(map: &Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_f64().filter(|n| n.is_finite()).map(Some).ok_or_else(|| format!("{key} must be a number")),
    }
}

impl Call {
    fn parse(name: &str, args: &Value) -> Result<Call, String> {
        Ok(match name {
            "desktop_observe" => {
                let m = args_object(args, &["app", "query", "include_text", "max_targets"])?;
                let query = opt_str(m, "query")?.map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty());
                Call::Observe {
                    app: opt_str(m, "app")?.map(|name| app_name(&name)).transpose()?,
                    query,
                    include_text: opt_bool(m, "include_text")?,
                    max: opt_int(m, "max_targets", DEFAULT_TARGETS as u64, 200)? as usize,
                }
            }
            "desktop_screenshot" => {
                let m = args_object(args, &["target"])?;
                Call::Screenshot { target: opt_str(m, "target")? }
            }
            "desktop_click" => {
                let m = args_object(args, &["target", "x", "y", "button", "clicks", "keys"])?;
                let at = place(m, "target", "x", "y")?;
                Call::Click { at, button: button(m)?, clicks: opt_int(m, "clicks", 1, 3)? as u32, held: held(m)? }
            }
            "desktop_menu" => {
                let m = args_object(args, &["path"])?;
                let path = opt_str(m, "path")?.ok_or("path is required, like \"File > Export\"")?;
                let path: Vec<String> =
                    path.split('>').map(|p| p.trim().to_owned()).filter(|p| !p.is_empty()).collect();
                if path.len() < 2 {
                    return Err("path goes from the menu to the item, like \"File > Export\"".into());
                }
                Call::Menu { path }
            }
            "desktop_move" => {
                let m = args_object(args, &["target", "x", "y"])?;
                Call::Move { at: place(m, "target", "x", "y")? }
            }
            "desktop_type" => {
                let m = args_object(args, &["target", "text", "replace"])?;
                let text = opt_str(m, "text")?.ok_or("text is required")?;
                policy::check_text(&text)?;
                Call::Type { target: opt_str(m, "target")?, text, replace: opt_bool(m, "replace")? }
            }
            "desktop_key" => {
                let m = args_object(args, &["keys", "target", "repeat", "seconds"])?;
                let keys = opt_str(m, "keys")?.ok_or("keys is required")?;
                let hold = match opt_num(m, "seconds")? {
                    None => None,
                    Some(s) if s > 0.0 && s <= HOLD_LIMIT => Some(Duration::from_secs_f64(s)),
                    Some(_) => return Err(format!("seconds must be more than 0 and at most {HOLD_LIMIT}")),
                };
                Call::Key {
                    combo: policy::parse_combo(&keys)?,
                    target: opt_str(m, "target")?,
                    repeat: opt_int(m, "repeat", 1, 20)? as u32,
                    hold,
                }
            }
            "desktop_scroll" => {
                let m = args_object(args, &["direction", "amount", "target", "x", "y"])?;
                let dir = match opt_str(m, "direction")?.as_deref() {
                    Some("up") => ScrollDir::Up,
                    Some("down") => ScrollDir::Down,
                    Some("left") => ScrollDir::Left,
                    Some("right") => ScrollDir::Right,
                    _ => return Err("direction must be up, down, left or right".into()),
                };
                let somewhere = ["target", "x", "y"].iter().any(|k| m.get(*k).is_some_and(|v| !v.is_null()));
                let at = somewhere.then(|| place(m, "target", "x", "y")).transpose()?;
                Call::Scroll { at, dir, amount: opt_int(m, "amount", 3, 15)? as u32 }
            }
            "desktop_set" => {
                let m = args_object(args, &["target", "expanded", "value"])?;
                let target = opt_str(m, "target")?.ok_or("target is required")?;
                let setting = match (m.get("expanded"), opt_num(m, "value")?) {
                    (Some(Value::Bool(open)), None) => Setting::Expanded(*open),
                    (None | Some(Value::Null), Some(n)) => Setting::Number(n),
                    (Some(Value::Bool(_)), Some(_)) => return Err("give expanded or value, not both".into()),
                    (Some(v), _) if !v.is_null() => return Err("expanded must be true or false".into()),
                    _ => return Err("give expanded (true or false) or value (a number)".into()),
                };
                Call::Set { target, setting }
            }
            "desktop_drag" => {
                let m = args_object(args, &["target", "x", "y", "to_target", "to_x", "to_y", "button", "keys"])?;
                Call::Drag {
                    from: place(m, "target", "x", "y")?,
                    to: place(m, "to_target", "to_x", "to_y")?,
                    button: button(m)?,
                    held: held(m)?,
                }
            }
            "desktop_open" => {
                let m = args_object(args, &["app", "url"])?;
                match (opt_str(m, "app")?, opt_str(m, "url")?) {
                    (Some(app), None) => Call::Open(Open::App(app_name(&app)?)),
                    (None, Some(url)) => Call::Open(Open::Url(policy::check_url(&url)?)),
                    _ => return Err("give either app or url".into()),
                }
            }
            other => return Err(format!("no tool named {other}")),
        })
    }
}

fn call_hash(name: &str, args: &Value, ask: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let text = format!("{name}\u{1f}{args}\u{1f}{ask}");
    for b in text.bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// What a walk saw, so two walks of the same screen compare equal. Values
/// aren't in it: reading them costs a round trip each.
fn signature(window: &os::Window, walk: &os::Walk<os::Element>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (window.pid, &window.title).hash(&mut h);
    for (_, s) in &walk.items {
        (s.role, &s.name, s.enabled, s.focused, s.state.expanded, s.state.checked).hash(&mut h);
        (s.state.selected, s.rect.x as i64, s.rect.y as i64).hash(&mut h);
    }
    h.finish()
}

fn text_item(text: impl Into<String>) -> Value {
    json!({"type": "inputText", "text": text.into()})
}

fn quoted(name: &str) -> String {
    if name.is_empty() { "the unnamed control".into() } else { format!("“{}”", clip(name, 60)) }
}

fn app_label(w: &os::Window) -> String {
    clip(&w.app, 40)
}

/// The app in an approval question. The person can't check a covered window,
/// so the question says it's covered.
fn asked_app(b: &Bound) -> String {
    let app = app_label(&b.window);
    if b.behind { format!("{app}, behind your other windows") } else { app }
}

/// The mouse and keyboard go to whatever is in front.
fn in_front(b: &Bound) -> Result<(), String> {
    if b.behind {
        return Err(format!(
            "{} isn't in front, so likh can only use its controls' own actions there. For the mouse or keyboard, bring it forward with desktop_open and look again.",
            app_label(&b.window)
        ));
    }
    Ok(())
}

/// A window whose controls say next to nothing about what's in it.
fn thin(b: &Bound) -> bool {
    b.targets.iter().filter(|t| !t.snap.name.trim().is_empty()).take(THIN).count() < THIN
}

impl Desktop {
    /// Cheap: no OS calls until the first `execute` or `approval`.
    pub fn new() -> Self {
        Desktop {
            os: os::Os::new(),
            cancelled: Default::default(),
            bound: None,
            shown: None,
            shot: None,
            paste: None,
            draft: None,
            selected: false,
            watch: InputWatch::default(),
            pending: Cell::new(None),
            guards: Guards { foreground: true, input: true },
            locked: screen_locked,
            last_input: os::Os::since_last_input,
        }
    }

    /// Checked again at the OS boundary. A slow accessibility lookup can
    /// outlive the user's tap on Stop or their switch back to dictation.
    pub fn with_cancellation(mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.cancelled = flag;
        self
    }

    fn check_live(&self) -> Result<(), String> {
        if self.cancelled.load(std::sync::atomic::Ordering::Acquire) { Err("Live stopped.".into()) } else { Ok(()) }
    }

    /// Asked again on every call: an approval given before the lock can't
    /// run behind it.
    fn check_unlocked(&self) -> Result<(), String> {
        if (self.locked)() {
            return Err(LOCKED.into());
        }
        Ok(())
    }

    pub fn tools() -> Vec<Value> {
        tools::specs()
    }

    /// Forget the confirmed window, its targets and any pending approval.
    /// Call when Live ends, the person presses Esc, or Dictate starts.
    pub fn reset(&mut self) {
        self.bound = None;
        self.shown = None;
        self.shot = None;
        self.draft = None;
        self.selected = false;
        self.watch.reset();
        self.pending.set(None);
        self.os.rest();
    }

    /// Several lines at once go in through this instead of the keyboard.
    pub fn with_paste(mut self, paste: Paste) -> Self {
        self.paste = Some(paste);
        self
    }

    /// The person is talking, so the app in front is about to be read: have it
    /// get its controls ready now. Nothing is read, and nothing leaves likh.
    pub fn warm(&self) {
        if self.check_live().is_ok() && self.check_unlocked().is_ok() {
            self.os.warm();
        }
    }

    /// A target from the last look, with its logical rect, for the overlay.
    pub fn target(&self, id: &str) -> Option<TargetInfo> {
        let bound = self.bound.as_ref()?;
        let t = bound.targets.iter().find(|t| t.id == id)?;
        let scale = display_for(&bound.displays, &t.snap.rect).map_or(1.0, |d| d.scale);
        Some(TargetInfo {
            id: t.id.clone(),
            role: t.snap.role.to_string(),
            name: t.snap.name.clone(),
            rect: to_logical(&bound.displays, &t.snap.rect),
            scale,
        })
    }

    /// Resolve an annotation against the current control, in true desktop units.
    /// No screenshot or content is returned to the model on this path.
    pub fn annotation_rect(&self, id: &str) -> Result<Rect, String> {
        let _dpi = self.os.thread_scope();
        let bound = self.guard()?;
        let (_, now) = self.live_target(bound, id)?;
        let (x, y) = now.rect.center();
        if self.covered(bound, x, y) {
            return Err(format!(
                "{} is under another window. Bring {} forward with desktop_open to point at it.",
                quoted(&now.name),
                app_label(&bound.window)
            ));
        }
        Ok(now.rect)
    }

    /// Another app's window is on top of this point of a window that isn't in front.
    fn covered(&self, bound: &Bound, x: f64, y: f64) -> bool {
        bound.behind && self.os.pid_at(x, y) != Some(bound.window.pid)
    }

    /// Where this call will act, or None when it has no place (a shortcut, a
    /// covered control). Only for showing the person: `execute` checks again.
    pub fn aim(&self, name: &str, args: &Value) -> Option<Aim> {
        let _dpi = self.os.thread_scope();
        self.check_unlocked().ok()?;
        let bound = self.bound().ok()?;
        let (from, to) = match Call::parse(name, args).ok()? {
            Call::Click { at, .. } | Call::Move { at } | Call::Scroll { at: Some(at), .. } => (None, at),
            Call::Type { target: Some(id), .. } | Call::Key { target: Some(id), .. } | Call::Set { target: id, .. } => {
                (None, ClickAt::Target(id))
            }
            Call::Drag { from, to, .. } => (Some(from), to),
            _ => return None,
        };
        let point = |at: &ClickAt| self.place_native(bound, at).ok().map(|(x, y, _)| (x, y));
        let to = point(&to)?;
        if self.covered(bound, to.0, to.1) {
            return None;
        }
        let from = from.as_ref().and_then(point);
        let unit = display_for(&bound.displays, &Rect::new(to.0, to.1, 1.0, 1.0)).map_or(1.0, |d| d.native_per_logical);
        Some(Aim { from, to, unit })
    }

    /// Raw coordinate annotations must use the same monitor as the observation.
    /// Prefer the bound display where Windows' per-monitor logical ranges overlap.
    pub fn annotation_scale(&self, x: f64, y: f64) -> Result<f64, String> {
        let _dpi = self.os.thread_scope();
        let displays = self.os.displays()?;
        let d = self
            .bound
            .as_ref()
            .and_then(|b| display_for(&displays, &b.window.rect))
            .filter(|display| display.logical().contains(x, y))
            .or_else(|| displays.iter().find(|display| display.logical().contains(x, y)))
            .ok_or("No screen covers that point.")?;
        Ok(d.native_per_logical)
    }

    /// The confirmed window's logical rect, for the overlay.
    pub fn window_rect(&self) -> Option<Rect> {
        let bound = self.bound.as_ref()?;
        Some(to_logical(&bound.displays, &bound.window.rect))
    }

    /// `Some(text)` when the person must approve this exact call first.
    pub fn approval(&self, name: &str, args: &Value) -> Result<Option<String>, String> {
        self.check_live()?;
        let call = Call::parse(name, args)?;
        self.check_unlocked()?;
        let _dpi = self.os.thread_scope();
        let ask = self.plan(&call)?;
        self.pending.set(ask.as_ref().map(|text| call_hash(name, args, text)));
        Ok(ask)
    }

    pub fn execute(&mut self, name: &str, args: &Value) -> Result<Vec<Value>, String> {
        let _dpi = self.os.thread_scope();
        if self.pending.get().is_some() {
            // The person just answered the approval, maybe with a click or a
            // key: that input is theirs on purpose, not a takeover. A wrong
            // or missing approval is still refused below.
            self.watch.note_own_input(Instant::now());
        }
        match self.cleared(name, args)? {
            Call::Observe { app, query, include_text, max } => {
                self.observe(app.as_deref(), query.as_deref(), include_text, max)
            }
            Call::Screenshot { target } => self.screenshot(target.as_deref()),
            call => {
                let done = self.act(call, false)?;
                Ok(self.report_seen(done))
            }
        }
    }

    /// The call, once every check and the person's approval let it run now.
    fn cleared(&mut self, name: &str, args: &Value) -> Result<Call, String> {
        self.check_live()?;
        let call = Call::parse(name, args)?;
        self.check_unlocked()?;
        // The approval must be for this call, and the question must still be
        // the same one: a renamed control or a new window in front changes it.
        let pending = self.pending.take();
        if let Some(ask) = self.plan(&call)?
            && pending != Some(call_hash(name, args, &ask))
        {
            return Err(format!("This needs the person's approval first: {ask}"));
        }
        self.check_live()?;
        Ok(call)
    }

    /// Do one step and look again, quietly. `more`: another step follows, and
    /// it waits for its own control, so don't wait long for a change here.
    fn act(&mut self, call: Call, more: bool) -> Result<String, String> {
        // A game engine's viewport never says in its controls what changed, so
        // a long wait for them only costs time.
        let press = if more || self.bound.as_ref().is_some_and(thin) { EDIT_LIMIT } else { PRESS_LIMIT };
        let edit = EDIT_LIMIT;
        let selects = match &call {
            Call::Click { clicks, .. } => *clicks > 1,
            Call::Drag { .. } => true,
            Call::Key { combo, .. } => {
                let p = Platform::host();
                policy::selects(combo, p) || (self.selected && policy::copies(combo, p))
            }
            Call::Scroll { .. } => self.selected,
            _ => false,
        };
        let (done, patience) = match call {
            Call::Observe { .. } | Call::Screenshot { .. } => return Err("that only looks".into()),
            Call::Click { at, button, clicks, held } => (self.click(at, button, clicks, &held)?, press),
            Call::Move { at } => (self.hover(&at)?, edit),
            Call::Menu { path } => (self.menu(&path)?, press),
            Call::Type { target, text, replace } => (self.type_text(target.as_deref(), &text, replace)?, edit),
            Call::Key { combo, target, repeat, hold } => (self.key(&combo, target.as_deref(), repeat, hold)?, press),
            Call::Scroll { at, dir, amount } => (self.scroll(at.as_ref(), dir, amount)?, edit),
            Call::Set { target, setting } => (self.set(&target, &setting)?, edit),
            Call::Drag { from, to, button, held } => (self.drag(&from, &to, button, &held)?, press),
            Call::Open(open) => (self.open(open, more)?, PRESS_LIMIT),
        };
        self.selected = selects;
        Ok(match self.settle(patience) {
            Ok(()) => done,
            Err(why) => format!("{done}\n{why}"),
        })
    }

    // ---- shared checks -------------------------------------------------

    fn bound(&self) -> Result<&Bound, String> {
        let bound = self.bound.as_ref().ok_or("Look first: call desktop_observe.")?;
        if bound.at.elapsed() > OBSERVATION_TTL {
            return Err("The last look is more than 5 minutes old. Call desktop_observe again.".into());
        }
        Ok(bound)
    }

    /// The window in front is still the confirmed one and the person isn't
    /// driving. Runs before every action and every approval question.
    fn guard(&self) -> Result<&Bound, String> {
        let bound = self.bound()?;
        if bound.behind {
            let now = self.os.refresh(&bound.window).ok_or_else(|| {
                format!("{}'s window was closed or minimized. Call desktop_observe again.", app_label(&bound.window))
            })?;
            // Typing in the app in front isn't a takeover of the one behind.
            if !self.is_front(&now) {
                return Ok(bound);
            }
        } else if self.guards.foreground {
            let now = self.os.foreground()?;
            if !self.os.same_window(&now, &bound.window) {
                return Err(format!(
                    "The window in front changed to {} “{}”. Call desktop_observe again.",
                    app_label(&now),
                    clip(&now.title, 60)
                ));
            }
        }
        if self.guards.input {
            self.watch.check(Instant::now(), (self.last_input)(&self.os))?;
        }
        Ok(bound)
    }

    /// The first of an app's names that the OS knows.
    fn known_as<T>(name: &str, look: impl Fn(&str) -> Result<Option<T>, String>) -> Result<Option<T>, String> {
        for name in std::iter::once(name).chain(policy::also_called(name).iter().copied()) {
            if let Some(found) = look(name)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    fn running(&self, name: &str) -> Result<Option<os::RunningApp>, String> {
        Self::known_as(name, |n| self.os.running_app(n))
    }

    fn installed(&self, name: &str) -> Result<Option<os::Installed>, String> {
        Self::known_as(name, |n| self.os.find_installed(n))
    }

    fn window_of(&self, name: &str) -> Result<Option<os::Window>, String> {
        Self::known_as(name, |n| self.os.window_of(n))
    }

    /// The model wasn't given the last report, so the next one is a whole look.
    pub fn unseen(&mut self) {
        self.shown = None;
    }

    fn is_front(&self, window: &os::Window) -> bool {
        self.os.foreground().is_ok_and(|front| self.os.same_window(&front, window))
    }

    /// The target by id, re-read now and still the control that was listed.
    fn live_target<'a>(&self, bound: &'a Bound, id: &str) -> Result<(&'a Target, Snapshot), String> {
        let t = bound
            .targets
            .iter()
            .find(|t| t.id == id)
            .ok_or_else(|| format!("No target {id} in the last look. Call desktop_observe again."))?;
        let now = self.os.snapshot(&t.element);
        if let Some(why) = targets::changed(&t.snap, now.as_ref()) {
            return Err(format!(
                "{} changed since the last look: {why}. Call desktop_observe again.",
                quoted(&t.snap.name)
            ));
        }
        let now = now.ok_or("the target is gone")?;
        if !geometry::rect_on_screen(&bound.displays, &now.rect) {
            return Err(format!("{} is off screen. Scroll to it and look again.", quoted(&t.snap.name)));
        }
        Ok((t, now))
    }

    fn no_held_keys(&self) -> Result<(), String> {
        // Someone letting go of a shortcut, or likh's own last key still arriving.
        let started = Instant::now();
        while self.os.modifiers_down() && started.elapsed() < Duration::from_millis(400) {
            std::thread::sleep(Duration::from_millis(10));
        }
        if self.os.modifiers_down() {
            return Err("A modifier key (Ctrl, Alt, Shift, Cmd or Win) is held down. Let go and ask again.".into());
        }
        Ok(())
    }

    /// A native point is inside the confirmed window and the window there
    /// belongs to its app (its own popups count).
    fn point_in_window(&self, bound: &Bound, x: f64, y: f64) -> Result<(), String> {
        if !bound.window.rect.contains(x, y) {
            return Err("That point is outside the window in front.".into());
        }
        if !geometry::on_screen(&bound.displays, x, y) {
            return Err("That point is off every display.".into());
        }
        match self.os.pid_at(x, y) {
            Some(pid) if pid == bound.window.pid => Ok(()),
            Some(_) => Err("Another window covers that point.".into()),
            None => Err("likh couldn't tell which window is at that point.".into()),
        }
    }

    /// The smallest listed control at a native point.
    fn under(bound: &Bound, x: f64, y: f64) -> Option<&Target> {
        let there = bound.targets.iter().filter(|t| t.snap.rect.contains(x, y));
        there.min_by(|a, b| a.snap.rect.area().total_cmp(&b.snap.rect.area()))
    }

    /// Clicking this without asking is fine: it's still the control the last
    /// look saw there (the page may have moved), and its name does no harm.
    fn is_harmless(&self, bound: &Bound, t: &Target, clicks: u32) -> bool {
        self.live_target(bound, &t.id).is_ok_and(|(_, now)| {
            policy::asks_first(&now.name, &bound.window.app).is_none()
                && !(clicks == 2 && policy::is_file_manager(&bound.window.app))
                && !policy::is_shell_program(&bound.window.app)
        })
    }

    fn sent_input(&mut self) {
        self.watch.note_own_input(Instant::now());
    }

    // ---- approval ------------------------------------------------------

    /// What the person must approve, if anything. Read-only.
    fn plan(&self, call: &Call) -> Result<Option<String>, String> {
        let p = Platform::host();
        Ok(match call {
            Call::Observe { .. } => None,
            Call::Scroll { at, .. } => {
                let bound = self.guard()?;
                match at {
                    Some(ClickAt::Target(id)) => {
                        self.live_target(bound, id)?;
                    }
                    Some(at) => {
                        in_front(bound)?;
                        let (x, y, _) = self.place_native(bound, at)?;
                        self.point_in_window(bound, x, y)?;
                    }
                    None => in_front(bound)?,
                }
                None
            }
            Call::Screenshot { target } => {
                let window = match &self.bound {
                    Some(_) => self.guard()?.window.clone(),
                    None => self.os.foreground()?,
                };
                let what = match target {
                    Some(id) => {
                        let bound = self.bound()?;
                        let (t, _) = self.live_target(bound, id)?;
                        format!("the area around {}", quoted(&t.snap.name))
                    }
                    None => "its window".into(),
                };
                policy::keeps_secrets(&window.app)
                    .then(|| format!("Let likh see a picture of {what} in {}?", app_label(&window)))
            }
            Call::Move { at } => {
                let bound = self.guard()?;
                in_front(bound)?;
                let (x, y, _) = self.place_native(bound, at)?;
                self.point_in_window(bound, x, y)?;
                None
            }
            Call::Menu { path } => {
                let bound = self.guard()?;
                in_front(bound)?;
                let item = path.last().map(String::as_str).unwrap_or_default();
                let ask = policy::asks_first(item, &bound.window.app).is_some()
                    || policy::is_shell_program(&bound.window.app);
                ask.then(|| format!("Choose {} in {}?", quoted(&path.join(" > ")), app_label(&bound.window)))
            }
            Call::Click { at, button, clicks, .. } => {
                let bound = self.guard()?;
                let how = match (button, clicks) {
                    (Button::Right, _) => "Right-click",
                    (Button::Middle, _) => "Middle-click",
                    (Button::Left, 3) => "Triple-click",
                    (Button::Left, 2) => "Double-click",
                    (Button::Left, _) => "Click",
                };
                match at {
                    ClickAt::Target(id) => {
                        let (t, now) = self.live_target(bound, id)?;
                        let risky = policy::asks_first(&now.name, &bound.window.app);
                        let semantic = *button == Button::Left && *clicks == 1 && self.os.can_press(&t.element);
                        // Pressing a text field only moves the keyboard there.
                        if !semantic || targets::is_text_input(now.role) {
                            in_front(bound)?;
                        }
                        // Opening a file can start a program, and its name may not show which.
                        let opens_files =
                            *button == Button::Left && *clicks == 2 && policy::is_file_manager(&bound.window.app);
                        (risky.is_some() || opens_files || bound.behind || policy::is_shell_program(&bound.window.app))
                            .then(|| format!("{how} {} in {}?", quoted(&now.name), asked_app(bound)))
                    }
                    ClickAt::Point(x, y, there) => {
                        in_front(bound)?;
                        let (nx, ny) =
                            point_to_native(&bound.displays, *x, *y).ok_or("That point is off every display.")?;
                        self.point_in_window(bound, nx, ny)?;
                        let under = Self::under(bound, nx, ny);
                        let said =
                            there.as_deref().filter(|name| policy::asks_first(name, &bound.window.app).is_some());
                        match under {
                            _ if said.is_some() => Some(format!(
                                "{how} {} in {}?",
                                quoted(said.unwrap_or_default()),
                                app_label(&bound.window)
                            )),
                            Some(t) if self.is_harmless(bound, t, *clicks) => None,
                            Some(t) => Some(format!(
                                "{how} {} in {} at ({x:.0}, {y:.0})?",
                                quoted(&t.snap.name),
                                app_label(&bound.window)
                            )),
                            // Nothing to read there: a viewport, a canvas, a timeline.
                            None => policy::is_shell_program(&bound.window.app)
                                .then(|| format!("{how} at ({x:.0}, {y:.0}) in {}?", app_label(&bound.window))),
                        }
                    }
                }
            }
            Call::Type { target, text, replace } => {
                let bound = self.guard()?;
                let preview = clip(text, 80);
                match target {
                    Some(id) => {
                        let (t, now) = self.live_target(bound, id)?;
                        if now.secure {
                            return Err("That's a password field. likh never types passwords.".into());
                        }
                        if bound.behind && !replace && !self.os.value(&t.element).is_some_and(|v| v.is_empty()) {
                            return Err(format!(
                                "{} isn't empty, and likh can't put a caret in a window that isn't in front. Use replace=true, or bring it forward with desktop_open.",
                                quoted(&now.name)
                            ));
                        }
                        // Undo brings text back. A line that's sent stays sent.
                        let over = *replace || self.selected;
                        let ask = bound.behind
                            || self.types_enter(bound, text, &now.name)
                            || policy::risky_word(&now.name).is_some()
                            || policy::is_shell_program(&bound.window.app);
                        ask.then(|| {
                            let verb = if over { "Replace the text in" } else { "Type into" };
                            format!("{verb} {} in {}: “{preview}”?", quoted(&now.name), asked_app(bound))
                        })
                    }
                    None => {
                        in_front(bound)?;
                        let field = self.os.focused()?.map(|(_, f)| f).filter(|f| f.pid == bound.window.pid);
                        let name = field.map(|f| f.name).unwrap_or_default();
                        let ask = self.types_enter(bound, text, &name)
                            || policy::risky_word(&name).is_some()
                            || policy::is_shell_program(&bound.window.app);
                        ask.then(|| format!("Type “{preview}” in {}?", app_label(&bound.window)))
                    }
                }
            }
            Call::Key { combo, target, .. } => {
                let verdict = policy::classify_combo(combo, p);
                if let KeyVerdict::Deny(why) = verdict {
                    return Err(format!("likh never presses {}: it {why}.", combo.label(p)));
                }
                let bound = self.guard()?;
                in_front(bound)?;
                if let Some(id) = target {
                    self.live_target(bound, id)?;
                }
                let runs = verdict == KeyVerdict::Allow
                    || (policy::is_plain_enter(combo) && target.is_none() && self.searches(bound)?)
                    || !policy::combo_asks(
                        combo,
                        p,
                        combo.key == policy::Key::Enter && self.enter_matters(bound, target.as_deref())?
                            || consent::is_mail(&bound.window.app),
                        policy::is_file_manager(&bound.window.app),
                    );
                (!runs || policy::is_shell_program(&bound.window.app) && !combo.is_navigation())
                    .then(|| format!("Press {} in {}?", combo.label(p), app_label(&bound.window)))
            }
            Call::Set { target, setting } => {
                let bound = self.guard()?;
                let (_, now) = self.live_target(bound, target)?;
                let what = Self::setting_check(&now, setting)?;
                (bound.behind || policy::asks_first(&now.name, &bound.window.app).is_some())
                    .then(|| format!("{what} in {}?", asked_app(bound)))
            }
            // Undo takes back a drag, but not one onto the Trash or between folders.
            Call::Drag { from, to, .. } => {
                let bound = self.guard()?;
                in_front(bound)?;
                let (fx, fy, from) = self.place_native(bound, from)?;
                let (tx, ty, to) = self.place_native(bound, to)?;
                self.point_in_window(bound, fx, fy)?;
                self.point_in_window(bound, tx, ty)?;
                let ask = policy::is_file_manager(&bound.window.app)
                    || policy::is_shell_program(&bound.window.app)
                    || policy::asks_first(&to, &bound.window.app).is_some();
                ask.then(|| format!("Drag {from} to {to} in {}?", app_label(&bound.window)))
            }
            Call::Open(Open::Url(url)) => Some(format!("Open {} in your browser?", clip(url, 120))),
            Call::Open(Open::App(name)) => {
                if self.running(name)?.is_none() {
                    self.installed(name)?.ok_or_else(|| format!("No app named “{name}” is installed."))?;
                }
                None
            }
        })
    }

    /// Enter here only looks something up: the keyboard is in a search or
    /// address field, and what's in it isn't an address.
    fn searches(&self, bound: &Bound) -> Result<bool, String> {
        let Some((element, field)) = self.os.focused()? else { return Ok(false) };
        if field.pid != bound.window.pid || field.secure || !targets::is_text_input(field.role) {
            return Ok(false);
        }
        Ok(policy::is_search_field(&field.name)
            && self.os.value(&element).is_some_and(|v| !v.is_empty() && !policy::reads_as_address(&v)))
    }

    /// Enter would do more than add a line or press a harmless button: send
    /// words to someone, open a link the person hasn't named, run a command.
    fn enter_matters(&self, bound: &Bound, target: Option<&str>) -> Result<bool, String> {
        let window = &bound.window;
        let in_app = |field: &str| {
            policy::sends_on_enter(&window.app, &window.title, field)
                || policy::risky_word(field).is_some()
                || policy::mentions_money(&window.title)
        };
        if let Some(id) = target {
            return Ok(in_app(&self.live_target(bound, id)?.1.name));
        }
        // A small window with "Delete" on a button is a question, and Enter may
        // be its answer wherever the keyboard is.
        const DIALOG: usize = 12;
        if bound.targets.len() <= DIALOG
            && bound
                .targets
                .iter()
                .any(|t| t.snap.role == "button" && policy::asks_first(&t.snap.name, &window.app).is_some())
        {
            return Ok(true);
        }
        let Some((element, field)) = self.os.focused()? else { return Ok(in_app("")) };
        let goes_somewhere = policy::is_search_field(&field.name)
            && !field.secure
            && self.os.value(&element).is_none_or(|v| policy::reads_as_address(&v));
        Ok(goes_somewhere || in_app(&field.name))
    }

    /// Typing this presses Enter or Tab on the way, where that sends or leaves
    /// the field. Pasted text presses nothing.
    fn types_enter(&self, bound: &Bound, text: &str, field: &str) -> bool {
        text.contains(['\n', '\t'])
            && self.paste.is_none()
            && (text.contains('\t') || policy::sends_on_enter(&bound.window.app, &bound.window.title, field))
    }

    // ---- tools ---------------------------------------------------------

    fn observe(
        &mut self,
        app: Option<&str>,
        query: Option<&str>,
        include_text: bool,
        max: usize,
    ) -> Result<Vec<Value>, String> {
        let (window, behind) = match app {
            None => (self.os.foreground()?, false),
            Some(name) => {
                let window = self
                    .window_of(name)?
                    .ok_or_else(|| format!("No open window of “{name}”. desktop_open can open it."))?;
                let behind = !self.is_front(&window);
                (window, behind)
            }
        };
        self.observe_window(window, behind, query, include_text, max)
    }

    fn observe_window(
        &mut self,
        window: os::Window,
        behind: bool,
        query: Option<&str>,
        include_text: bool,
        max: usize,
    ) -> Result<Vec<Value>, String> {
        let window = self.not_likh(window)?;
        let walk = self.os.controls(&window, include_text, WALK_BUDGET)?;
        self.look(window, behind, walk, include_text, query, max)?;
        let mut items = self.show();
        self.add_picture(&mut items);
        Ok(items)
    }

    /// A window that lists next to nothing is shown as well: a game engine or
    /// a canvas says everything in its pixels. Only when that can go without
    /// a question; if it can't, the list still answers the call.
    fn add_picture(&mut self, items: &mut Vec<Value>) {
        let wanted = self
            .bound
            .as_ref()
            .is_some_and(|b| !b.behind && !b.full.is_empty() && thin(b) && !policy::keeps_secrets(&b.window.app));
        if wanted {
            match self.screenshot(None) {
                Ok(picture) => items.extend(picture),
                Err(why) => items.push(text_item(format!("No picture of it: {why}"))),
            }
        }
    }

    /// `report`, with a picture when the controls can't tell what changed.
    fn report_seen(&mut self, done: String) -> Vec<Value> {
        let mut items = self.report(done);
        self.add_picture(&mut items);
        items
    }

    /// The person started Live from likh's own window: the app they mean is the
    /// one behind it, so bring that forward.
    fn not_likh(&self, window: os::Window) -> Result<os::Window, String> {
        if window.pid != std::process::id() {
            return Ok(window);
        }
        self.check_live()?;
        self.os.step_aside()?;
        let window = self.os.foreground()?;
        if window.pid == std::process::id() {
            return Err("likh's own window is in front. Switch to the app you want help with.".into());
        }
        Ok(window)
    }

    /// The whole of the last look, for the model.
    fn show(&mut self) -> Vec<Value> {
        let Some(bound) = &self.bound else { return vec![text_item("Nothing to show.")] };
        self.shown = Some(Shown { window: bound.window.clone(), lines: bound.lines.clone() });
        vec![text_item(bound.full.clone())]
    }

    /// What was done, and what changed since the model last looked.
    fn report(&mut self, done: String) -> Vec<Value> {
        let Some(bound) = &self.bound else { return vec![text_item(done)] };
        let same = self.shown.as_ref().filter(|s| self.os.same_window(&s.window, &bound.window));
        let report = match same.map(|s| look::diff(&s.lines, &bound.lines)) {
            Some(Some(changes)) => format!("{done}\nAfter it, in the same window: {changes}"),
            Some(None) => format!("{done}\nAfter it:\n{}", bound.full),
            None if self.shown.is_none() => format!("{done}\nIn front now:\n{}", bound.full),
            None => format!("{done}\nA different window is in front now:\n{}", bound.full),
        };
        self.shown = Some(Shown { window: bound.window.clone(), lines: bound.lines.clone() });
        vec![text_item(report)]
    }

    /// One look from a walk already made: list it, bind its targets.
    fn look(
        &mut self,
        window: os::Window,
        behind: bool,
        walk: os::Walk<os::Element>,
        include_text: bool,
        query: Option<&str>,
        max: usize,
    ) -> Result<(), String> {
        let signature = signature(&window, &walk);
        let displays = self.os.displays()?;
        let mut items: Vec<(os::Element, Snapshot)> =
            walk.items.into_iter().filter(|(_, s)| s.rect.intersect(&window.rect).is_some()).collect();
        items.sort_by(|a, b| targets::order(&a.1, &b.1));
        let snaps: Vec<Snapshot> = items.iter().map(|(_, s)| s.clone()).collect();
        let ids = targets::assign_ids(&window.app, &snaps);
        let focused = self.os.focused().ok().flatten().map(|(_, s)| s);
        let targets: Vec<Target> =
            items.into_iter().zip(ids).map(|((element, snap), id)| Target { id, element, snap }).collect();

        let mut lines: Vec<look::Line> = Vec::new();
        let mut listed: Vec<usize> = Vec::new();
        let mut matched = 0usize;
        let mut values_read = 0usize;
        let mut focused_id = None;
        for t in &targets {
            let is_focused = focused
                .as_ref()
                .is_some_and(|f| f.pid == t.snap.pid && f.role == t.snap.role && f.rect.close_to(&t.snap.rect, 1.0));
            if is_focused {
                focused_id = Some(t.id.clone());
            }
            // Never for a password field.
            let has_value = targets::is_text_input(t.snap.role) && !t.snap.secure && values_read < VALUES_READ;
            values_read += usize::from(has_value);
            let value = has_value.then(|| self.os.value(&t.element)).flatten().map(|v| clip(&v, targets::VALUE_LIMIT));
            let wanted = query.is_none_or(|q| {
                format!("{} {}", t.snap.name, t.snap.role).to_lowercase().contains(q)
                    || value.as_ref().is_some_and(|v| v.to_lowercase().contains(q))
            });
            if wanted {
                matched += 1;
                if listed.len() < max {
                    listed.push(lines.len());
                }
            }
            let name = clip(&t.snap.name, targets::NAME_LIMIT);
            lines.push(look::line(&look::Control {
                id: &t.id,
                role: t.snap.role,
                name: &name,
                value: value.as_deref(),
                disabled: !t.snap.enabled,
                secure: t.snap.secure,
                focused: is_focused,
                state: t.snap.state,
                rect: to_logical(&displays, &t.snap.rect),
            }));
        }
        let mut out = format!(
            "{} “{}”, window {}\nUnits: {COORDINATES}\nDisplays: {}",
            app_label(&window),
            clip(&window.title, 120),
            look::at(&to_logical(&displays, &window.rect)),
            displays.iter().map(Display::label).collect::<Vec<_>>().join("; ")
        );
        if behind {
            out.push_str(
                "\nNot in front: its controls can be pressed, set and filled here; the mouse and keyboard can't reach it.",
            );
        }
        if let Some(id) = &focused_id {
            out.push_str(&format!("\nFocused: {id}"));
        } else if focused.as_ref().is_some_and(|f| f.secure) {
            out.push_str("\nFocused: a password field");
        }
        let others = targets::other_apps(self.os.open_apps(), &window.app);
        if !others.is_empty() {
            out.push_str(&format!("\nOther open apps (desktop_open takes these names): {}", others.join(", ")));
        }
        if targets.is_empty() {
            out.push_str("\nThis app exposes no accessible controls here. desktop_screenshot can show it.");
        } else {
            out.push_str("\nControls (id role \"name\" = \"value\" states x,y wxh):");
            for line in listed.iter().filter_map(|i| lines.get(*i)) {
                out.push('\n');
                out.push_str(&line.text);
            }
        }
        if matched > max {
            out.push_str(&format!("\n({} more; use query to find one)", matched - max));
        }
        if walk.truncated {
            out.push_str("\n(The window has more controls than one look reads; use query to narrow it.)");
        }
        self.bound = Some(Bound {
            window,
            displays,
            targets,
            lines,
            signature,
            include_text,
            full: out,
            behind,
            at: Instant::now(),
        });
        Ok(())
    }

    /// After an action: wait for the app to settle and look again, so acting
    /// and looking take one tool call. `patience` is how long a change that
    /// hasn't started may still take to show. Err says why there's no new look.
    fn settle(&mut self, patience: Duration) -> Result<(), String> {
        let before = self.bound.take();
        let include_text = before.as_ref().is_some_and(|b| b.include_text);
        let started = Instant::now();
        let mut last = before.as_ref().map(|b| b.signature);
        let mut changed_at = None;
        let (window, walk) = loop {
            std::thread::sleep(SETTLE_STEP);
            let looked = Instant::now();
            // Without the foreground guard (tests drive a window that isn't
            // in front) look at the same window again.
            let window = match &before {
                // The window behind is still the one being worked in.
                Some(b) if b.behind => self.os.refresh(&b.window).ok_or("Its window closed.")?,
                Some(b) if !self.guards.foreground => b.window.clone(),
                _ => match self.os.foreground() {
                    Ok(window) => window,
                    // Between two windows, nothing is in front for a moment.
                    Err(_) if started.elapsed() < SETTLE_LIMIT => continue,
                    Err(why) => return Err(format!("Couldn't look again: {why}")),
                },
            };
            let walk = self.os.controls(&window, include_text, WALK_BUDGET);
            let now = walk.as_ref().ok().map(|w| signature(&window, w));
            if now != last {
                last = now;
                changed_at = Some(looked);
            }
            let settled = match changed_at {
                Some(at) => at.elapsed() >= SETTLE_QUIET && now.is_some(),
                // The look has to begin after the wait: one that began before it
                // may have just missed the change.
                None => looked.duration_since(started) >= patience,
            };
            let loading = changed_at.is_some()
                && walk.as_ref().is_ok_and(|w| w.items.iter().any(|(_, s)| targets::says_loading(&s.name)));
            let limit = if loading { LOADING_LIMIT } else { SETTLE_LIMIT };
            if (settled && !loading) || started.elapsed() >= limit || self.check_live().is_err() {
                break (window, walk);
            }
        };
        let behind = before.as_ref().is_some_and(|b| b.behind) && !self.is_front(&window);
        if window.pid == std::process::id() {
            return Err("Couldn't look again: likh's own window is in front.".into());
        }
        walk.and_then(|walk| self.look(window, behind, walk, include_text, None, DEFAULT_TARGETS))
            .map_err(|why| format!("Couldn't look again: {why}"))
    }

    fn screenshot(&mut self, target: Option<&str>) -> Result<Vec<Value>, String> {
        if self.bound.is_none() {
            let window = self.os.foreground()?;
            self.observe_window(window, false, None, false, 1)?;
        }
        let bound = self.guard()?;
        if self.os.secure_input_on() {
            return Err("A password is being typed somewhere, so likh won't take a picture now.".into());
        }
        if let Some((_, f)) = self.os.focused()?
            && f.secure
        {
            return Err("A password field has focus, so likh won't take a picture now.".into());
        }
        let window = &bound.window;
        let region = match target {
            Some(id) => {
                let (_, now) = self.live_target(bound, id)?;
                let pad = 48.0 * display_for(&bound.displays, &now.rect).map_or(1.0, |d| d.native_per_logical);
                now.rect.inflate(pad).intersect(&window.rect).ok_or("That target is outside the window.")?
            }
            None => window.rect,
        };
        let (pixels, masked) = self.masked_capture(window, &region)?;
        let shrunk = pixels.shrink_to(image::MAX_SIDE);
        let logical = to_logical(&bound.displays, &region);
        let per_px = logical.w / shrunk.w as f64;
        let url = shrunk.data_url(image::JPEG_QUALITY)?;
        let note = format!(
            "Picture of {} “{}”, area {} in {COORDINATES}. To act on something in it, give its x,y in this picture ({}x{}) with picture: true{}.",
            app_label(window),
            clip(&window.title, 60),
            logical.to_json(),
            shrunk.w,
            shrunk.h,
            if masked == 0 { String::new() } else { format!("; {masked} password field(s) blacked out") },
        );
        self.shot = Some(Shot { window: window.clone(), area: logical, per_px });
        Ok(vec![text_item(note), json!({"type": "inputImage", "imageUrl": url})])
    }

    /// The region's pixels with every password field in the window, read
    /// fresh, painted black. If that read fails, no picture.
    fn masked_capture(&self, window: &os::Window, region: &Rect) -> Result<(image::Pixels, usize), String> {
        let secure: Vec<Rect> = self
            .os
            .controls(window, false, WALK_BUDGET)?
            .items
            .into_iter()
            .filter(|(_, s)| s.secure)
            .map(|(_, s)| s.rect)
            .collect();
        self.check_live()?;
        if !os::pictures_allowed() {
            os::ask_for_pictures();
        }
        let mut pixels = self.os.capture(window, region)?;
        let kx = pixels.w as f64 / region.w;
        let ky = pixels.h as f64 / region.h;
        let mut masked = 0;
        for r in &secure {
            if let Some(hit) = r.inflate(2.0).intersect(region) {
                masked += 1;
                pixels.black_out(
                    ((hit.x - region.x) * kx).floor() as i64,
                    ((hit.y - region.y) * ky).floor() as i64,
                    (hit.w * kx).ceil() as i64 + 1,
                    (hit.h * ky).ceil() as i64 + 1,
                );
            }
        }
        Ok((pixels, masked))
    }

    /// A point in the last picture, as a logical point on the screen now.
    fn picture_point(&self, x: f64, y: f64) -> Result<(f64, f64), String> {
        let shot = self.shot.as_ref().ok_or("There's no picture yet. Take one with desktop_screenshot.")?;
        let front = self.os.foreground()?;
        if !self.os.same_window(&front, &shot.window) {
            return Err("The last picture was of another window. Take a new one with desktop_screenshot.".into());
        }
        let displays = self.os.displays()?;
        let unit = display_for(&displays, &front.rect).map_or(1.0, |d| d.native_per_logical);
        shot.on_screen(&front.rect, unit, x, y)
    }

    fn menu(&mut self, path: &[String]) -> Result<String, String> {
        let bound = self.guard()?;
        in_front(bound)?;
        let (window, app) = (bound.window.clone(), app_label(&bound.window));
        self.check_live()?;
        self.os.menu(&window, path)?;
        self.sent_input();
        Ok(format!("Chose {} in {app}.", quoted(&path.join(" > "))))
    }

    /// The pointer goes there and presses nothing: menus and tips that open on hover.
    fn hover(&mut self, at: &ClickAt) -> Result<String, String> {
        let bound = self.guard()?;
        in_front(bound)?;
        let app = app_label(&bound.window);
        let (x, y, label) = self.place_native(bound, at)?;
        self.point_in_window(bound, x, y)?;
        self.check_live()?;
        self.os.move_to(x, y)?;
        self.sent_input();
        Ok(format!("Moved the pointer to {label} in {app}."))
    }

    fn click(&mut self, at: ClickAt, button: Button, clicks: u32, held: &[Mod]) -> Result<String, String> {
        let bound = self.guard()?;
        let app = app_label(&bound.window);
        let (x, y, label) = match at {
            ClickAt::Target(id) => {
                let (t, now) = self.live_target(bound, &id)?;
                if !now.enabled {
                    return Err(format!("{} is disabled.", quoted(&now.name)));
                }
                self.check_live()?;
                if targets::is_text_input(now.role) {
                    in_front(bound)?;
                }
                if button == Button::Left
                    && clicks == 1
                    && held.is_empty()
                    && let Some(how) = self.os.press(&t.element)?
                {
                    return Ok(format!("Pressed {} in {app} ({how}).", quoted(&now.name)));
                }
                let (cx, cy) = now.rect.center();
                (cx, cy, quoted(&now.name))
            }
            ClickAt::Point(lx, ly, _) => {
                let (nx, ny) = point_to_native(&bound.displays, lx, ly).ok_or("That point is off every display.")?;
                (nx, ny, format!("({lx:.0}, {ly:.0})"))
            }
        };
        in_front(bound)?;
        self.point_in_window(bound, x, y)?;
        self.no_held_keys()?;
        self.check_live()?;
        self.os.click(x, y, button, clicks, held)?;
        self.sent_input();
        let how = match (button, clicks) {
            (Button::Right, _) => "Right-clicked",
            (Button::Middle, _) => "Middle-clicked",
            (Button::Left, 3) => "Triple-clicked",
            (Button::Left, 2) => "Double-clicked",
            (Button::Left, _) => "Clicked",
        };
        Ok(format!("{how} {label} in {app} with the mouse."))
    }

    /// A target's centre or a logical point, in native units, with a label.
    fn place_native(&self, bound: &Bound, at: &ClickAt) -> Result<(f64, f64, String), String> {
        match at {
            ClickAt::Target(id) => {
                let (_, now) = self.live_target(bound, id)?;
                let (x, y) = now.rect.center();
                Ok((x, y, quoted(&now.name)))
            }
            ClickAt::Point(lx, ly, _) => {
                let (x, y) = point_to_native(&bound.displays, *lx, *ly).ok_or("That point is off every display.")?;
                Ok((x, y, format!("({lx:.0}, {ly:.0})")))
            }
        }
    }

    /// The sentence for a setting, or why this control can't take it.
    fn setting_check(now: &Snapshot, setting: &Setting) -> Result<String, String> {
        if now.secure {
            return Err("That's a password field. likh never changes passwords.".into());
        }
        Ok(match setting {
            Setting::Expanded(true) => format!("Expand {}", quoted(&now.name)),
            Setting::Expanded(false) => format!("Collapse {}", quoted(&now.name)),
            Setting::Number(n) => {
                if !matches!(now.role, "slider" | "spinner") {
                    return Err(format!(
                        "{} is a {}; only sliders and spinners take a number. Use desktop_type for text.",
                        quoted(&now.name),
                        now.role
                    ));
                }
                format!("Set {} to {n}", quoted(&now.name))
            }
        })
    }

    fn set(&mut self, id: &str, setting: &Setting) -> Result<String, String> {
        let bound = self.guard()?;
        let app = app_label(&bound.window);
        let (t, now) = self.live_target(bound, id)?;
        if !now.enabled {
            return Err(format!("{} is disabled.", quoted(&now.name)));
        }
        Self::setting_check(&now, setting)?;
        self.check_live()?;
        let how = match setting {
            Setting::Expanded(open) => self.os.set_expanded(&t.element, *open)?.ok_or_else(|| {
                format!("{} doesn't open or close. Press it with desktop_click instead.", quoted(&now.name))
            })?,
            Setting::Number(n) => self
                .os
                .set_number(&t.element, *n)?
                .ok_or_else(|| format!("{} doesn't take a number it can be set to.", quoted(&now.name)))?,
        };
        let name = quoted(&now.name);
        let done = match setting {
            Setting::Expanded(true) => format!("Expanded {name}"),
            Setting::Expanded(false) => format!("Collapsed {name}"),
            Setting::Number(n) => format!("Set {name} to {n}"),
        };
        Ok(format!("{done} in {app} ({how})."))
    }

    fn drag(&mut self, from: &ClickAt, to: &ClickAt, button: Button, held: &[Mod]) -> Result<String, String> {
        let bound = self.guard()?;
        in_front(bound)?;
        let app = app_label(&bound.window);
        let (fx, fy, from) = self.place_native(bound, from)?;
        let (tx, ty, to) = self.place_native(bound, to)?;
        self.point_in_window(bound, fx, fy)?;
        self.point_in_window(bound, tx, ty)?;
        self.no_held_keys()?;
        self.check_live()?;
        self.os.drag((fx, fy), (tx, ty), button, held)?;
        self.sent_input();
        Ok(format!("Dragged {from} to {to} in {app} with the mouse."))
    }

    /// Focus the target and check focus landed on it.
    fn focus_target(&self, bound: &Bound, id: &str) -> Result<Snapshot, String> {
        let (t, now) = self.live_target(bound, id)?;
        if !now.enabled {
            return Err(format!("{} is disabled.", quoted(&now.name)));
        }
        self.check_live()?;
        self.os.focus(&t.element)?;
        // A web page moves focus a moment after it's asked to.
        let started = Instant::now();
        let landed = loop {
            let landed = self.os.focused()?.is_some_and(|(_, f)| {
                f.pid == now.pid && f.role == now.role && f.rect.close_to(&now.rect, targets::RECT_TOLERANCE)
            });
            if landed || started.elapsed() > FOCUS_LIMIT {
                break landed;
            }
            std::thread::sleep(Duration::from_millis(15));
        };
        if !landed {
            return Err(format!("{} didn't take focus.", quoted(&now.name)));
        }
        Ok(now)
    }

    fn type_text(&mut self, target: Option<&str>, text: &str, replace: bool) -> Result<String, String> {
        let bound = self.guard()?;
        let app = app_label(&bound.window);
        if self.os.secure_input_on() {
            return Err("A password is being typed somewhere, so likh won't type now.".into());
        }
        let label = match target {
            Some(id) => {
                let (t, now) = self.live_target(bound, id)?;
                if now.secure {
                    return Err("That's a password field. likh never types passwords.".into());
                }
                self.check_live()?;
                // `plan` let a window behind through only to replace the text
                // or to fill an empty field: both are a plain set.
                if (replace || bound.behind) && self.os.set_value(&t.element, text)? {
                    let back = self.os.value(&t.element);
                    if back.as_deref() != Some(text) {
                        return Err(format!("{} didn't take the text.", quoted(&now.name)));
                    }
                    let done = format!("Set {} in {app} to the text.", quoted(&now.name));
                    self.draft = Some((bound.window.clone(), text.to_owned()));
                    return Ok(done);
                }
                in_front(bound)?;
                let now = self.focus_target(bound, id)?;
                quoted(&now.name)
            }
            None => {
                in_front(bound)?;
                match self.os.focused()? {
                    // A game engine draws its own fields and can't say which has the keyboard.
                    None if thin(bound) => "the window".into(),
                    None => return Err("Nothing has keyboard focus.".into()),
                    Some((_, f)) if f.pid != bound.window.pid => {
                        return Err("Keyboard focus isn't in the window in front.".into());
                    }
                    Some((_, f)) if f.secure => {
                        return Err("A password field has focus. likh never types passwords.".into());
                    }
                    Some((_, f)) if f.name.is_empty() => "the focused field".into(),
                    Some((_, f)) => quoted(&f.name),
                }
            }
        };
        self.no_held_keys()?;
        if replace {
            let all = policy::parse_combo(if Platform::host() == Platform::Macos { "cmd+a" } else { "ctrl+a" })?;
            self.check_live()?;
            self.os.press_combo(&all)?;
        }
        if text.contains(['\n', '\t'])
            && let Some(paste) = self.paste
        {
            self.check_live()?;
            paste(text)?;
            self.draft = Some((bound.window.clone(), text.to_owned()));
            self.sent_input();
            return Ok(format!("Pasted {} characters into {label} in {app}.", text.chars().count()));
        }
        // Stop can arrive mid-paragraph. Bound how much gets dispatched at
        // once, preserve full Unicode scalars and recheck focus between chunks.
        for (part, chunk) in text_chunks(text).enumerate() {
            self.check_live()?;
            if part > 0 {
                self.no_held_keys()?;
                let window = self.os.foreground()?;
                if !self.os.same_window(&window, &bound.window) || self.os.secure_input_on() {
                    return Err("Typing stopped because the window or secure input changed.".into());
                }
                let field = match self.os.focused()? {
                    Some((_, field)) if field.secure || field.pid != bound.window.pid => {
                        return Err("Typing stopped because keyboard focus changed.".into());
                    }
                    Some((_, field)) => Some(field),
                    None if target.is_none() && thin(bound) => None,
                    None => return Err("The text field lost focus.".into()),
                };
                if let (Some(id), Some(field)) = (target, field) {
                    let (_, expected) = self.live_target(bound, id)?;
                    if expected.name != field.name || expected.role != field.role || expected.rect != field.rect {
                        return Err("Typing stopped because the text field changed.".into());
                    }
                }
            }
            self.check_live()?;
            self.os.type_text(chunk)?;
        }
        self.draft = Some((bound.window.clone(), text.to_owned()));
        self.sent_input();
        Ok(format!("Typed {} characters into {label} in {app}.", text.chars().count()))
    }

    fn key(
        &mut self,
        combo: &Combo,
        target: Option<&str>,
        repeat: u32,
        hold: Option<Duration>,
    ) -> Result<String, String> {
        let p = Platform::host();
        if let KeyVerdict::Deny(why) = policy::classify_combo(combo, p) {
            return Err(format!("likh never presses {}: it {why}.", combo.label(p)));
        }
        let bound = self.guard()?;
        in_front(bound)?;
        let app = app_label(&bound.window);
        if let Some(id) = target {
            self.focus_target(bound, id)?;
        }
        self.no_held_keys()?;
        for _ in 0..repeat {
            self.check_live()?;
            note_escape(combo);
            match hold {
                None => self.os.press_combo(combo)?,
                Some(time) => self.hold(combo, time)?,
            }
        }
        self.sent_input();
        let times = if repeat > 1 { format!(" {repeat} times") } else { String::new() };
        let how = hold.map_or("Pressed".into(), |time| format!("Held for {:.1} s:", time.as_secs_f64()));
        Ok(format!("{how} {}{times} in {app}.", combo.label(p)))
    }

    /// Key down, wait, key up. Stop lets go at once, and so does another window
    /// coming to the front. The key always comes up.
    fn hold(&mut self, combo: &Combo, time: Duration) -> Result<(), String> {
        let started = Instant::now();
        self.os.key_down(combo, true)?;
        self.sent_input();
        let mut went = Ok(());
        while went.is_ok() && started.elapsed() < time {
            std::thread::sleep(Duration::from_millis(30).min(time.saturating_sub(started.elapsed())));
            went = self.check_live().and_then(|()| self.check_unlocked()).and_then(|()| self.guard().map(|_| ()));
        }
        self.os.key_down(combo, false).and(went)
    }

    fn scroll(&mut self, at: Option<&ClickAt>, dir: ScrollDir, amount: u32) -> Result<String, String> {
        let bound = self.guard()?;
        let app = app_label(&bound.window);
        let (x, y, label) = match at {
            Some(ClickAt::Target(id)) => {
                let (t, now) = self.live_target(bound, id)?;
                self.check_live()?;
                if self.os.scroll(&t.element, dir, amount)? {
                    return Ok(format!("Scrolled {} in {app}.", quoted(&now.name)));
                }
                let (x, y) = now.rect.center();
                (x, y, quoted(&now.name))
            }
            Some(at) => self.place_native(bound, at)?,
            None => {
                let (x, y) = bound.window.rect.center();
                (x, y, "the window".to_string())
            }
        };
        in_front(bound)?;
        self.point_in_window(bound, x, y)?;
        self.no_held_keys()?;
        self.check_live()?;
        self.os.wheel(x, y, dir, amount)?;
        self.sent_input();
        Ok(format!("Scrolled {label} in {app}."))
    }

    /// Opens it and waits until it's in front, so the look that follows is of
    /// it and not of the app the person was in.
    /// `more`: the steps after it are for what opens, not for what was there.
    fn open(&mut self, open: Open, more: bool) -> Result<String, String> {
        let before = self.os.foreground().ok();
        let (done, limit) = match &open {
            Open::Url(url) => {
                self.check_live()?;
                self.os.open_url(url)?;
                ("Opened the link in the browser.".to_string(), LINK_LIMIT)
            }
            Open::App(name) => match self.running(name)? {
                Some(app) => {
                    self.check_live()?;
                    self.os.activate(&app)?;
                    (format!("Brought {} to the front.", clip(&app.label, 60)), LINK_LIMIT)
                }
                None => {
                    let found = self.installed(name)?.ok_or_else(|| format!("No app named “{name}” is installed."))?;
                    self.check_live()?;
                    self.os.launch(&found)?;
                    (format!("Opened {}.", clip(&found.label, 60)), LAUNCH_LIMIT)
                }
            },
        };
        // Whatever was confirmed before isn't in front any more.
        self.bound = None;
        let started = Instant::now();
        while started.elapsed() < limit {
            self.check_live()?;
            let there = self.os.foreground().ok().is_some_and(|front| {
                let moved = before.as_ref().is_none_or(|b| !self.os.same_window(b, &front) || b.title != front.title);
                match &open {
                    Open::Url(_) => moved,
                    Open::App(name) => self.window_of(name).is_ok_and(|w| w.is_some_and(|w| self.is_front(&w))),
                }
            });
            if there {
                return Ok(done);
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        let done = format!("{done} It isn't in front yet.");
        if more { Err(done) } else { Ok(done) }
    }
}

fn text_chunks(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        // A tab or a new line can move the keyboard to another field, even a
        // password: end there, so focus is checked before the rest.
        let moves = text.find(['\t', '\n']).map_or(text.len(), |at| at + 1);
        let end = text.char_indices().nth(96).map_or(text.len(), |(pos, _)| pos).min(moves);
        let (part, rest) = text.split_at(end);
        text = rest;
        Some(part)
    })
}

#[cfg(test)]
mod tests;
