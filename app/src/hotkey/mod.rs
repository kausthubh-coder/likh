//! The global shortcut (Ctrl+Space unless the user picks another), and Esc to
//! cancel while recording.
//!
//! On Windows the shortcut is a system hotkey (`RegisterHotKey`, `windows.rs`):
//! Windows swallows the keystroke for us, it can't time out, and nothing runs
//! while idle. A low-level keyboard hook was tried first; Windows silently
//! removes those when the machine is busy, and the shortcut stopped working.
//! Letting go is noticed by looking at the keys every 15ms, only while held.
//!
//! A mouse button can start dictations too (`MouseTrigger`). That needs a
//! low-level mouse hook, which wakes likh on every mouse move, so it is
//! installed only while a button is picked; with none picked nothing runs.
//!
//! Caps Lock can be the shortcut too, on Windows only. No system hotkey stops it
//! toggling capitals, so it takes the keyboard hook above after all: installed
//! only while Caps Lock is the shortcut, with the risk that note describes. macOS
//! reports its on/off state rather than the key, so it can't be held there.
//!
//! The action key (`ACTION_KEY`, and its own mouse button) works the same way
//! but sends `Input::ActionHold`: what's said next runs an action (`actions/`).
//! It's Windows only for now.

use crate::dictation::Input;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

pub mod capture;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(test)]
mod tests;

/// A shortcut: some modifiers and one key. Saved as text, like `Ctrl+Space`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Binding {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub key: KeyName,
}

impl Default for Binding {
    fn default() -> Self {
        Self { ctrl: true, alt: false, shift: false, win: false, key: KeyName("Space") }
    }
}

/// Pastes the last dictation again, out of the box. Wispr Flow uses the same
/// keys, so people coming from it already know them.
pub const PASTE_LAST: Binding = Binding { ctrl: false, alt: true, shift: true, win: false, key: KeyName("Z") };

/// The Live toggle uses the dictation shortcut plus Shift on a fresh installation.
pub const ACTION_KEY: Binding = Binding { ctrl: true, alt: false, shift: true, win: false, key: KeyName("Space") };

/// The window in front: where an action's result goes, and what `{app}` and `{title}` say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    /// Its handle, only for telling whether the window in front changed.
    pub id: isize,
    /// The program's file name, like `chrome.exe`.
    pub app: String,
    pub title: String,
}

/// The window in front now. None where likh can't tell (macOS for now).
/// `LIKH_WINDOW=<program>|<title>` stands in for it, for tests and agents.
pub fn foreground() -> Option<Window> {
    if let Ok(fake) = std::env::var("LIKH_WINDOW") {
        let (app, title) = fake.split_once('|').unwrap_or((fake.as_str(), ""));
        return Some(Window { id: 1, app: app.to_owned(), title: title.to_owned() });
    }
    #[cfg(target_os = "windows")]
    {
        windows::foreground()
    }
    // macOS gives the app, not its window: `app` is its bundle id
    // (`com.tinyspeck.slackmacgap`), `title` its name, `id` its process.
    #[cfg(target_os = "macos")]
    {
        let app = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()?;
        Some(Window {
            id: app.processIdentifier() as isize,
            app: app.bundleIdentifier().map(|id| id.to_string()).unwrap_or_default(),
            title: app.localizedName().map(|name| name.to_string()).unwrap_or_default(),
        })
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

/// A mouse button that works like the shortcut: hold to talk, or tap for hands-free.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MouseTrigger {
    #[default]
    Off,
    Middle,
    /// The side button nearer you (mouse 4), "back" in browsers.
    Back,
    /// The other side button (mouse 5), "forward" in browsers.
    Forward,
}

impl MouseTrigger {
    pub const ALL: [MouseTrigger; 4] =
        [MouseTrigger::Off, MouseTrigger::Middle, MouseTrigger::Back, MouseTrigger::Forward];

    pub fn name(self) -> &'static str {
        match self {
            MouseTrigger::Off => "Off",
            MouseTrigger::Middle => "Middle",
            MouseTrigger::Back => "Back",
            MouseTrigger::Forward => "Forward",
        }
    }
}

/// One non-modifier key, by the name likh shows and saves. Only keys in `KEYS` exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyName(pub &'static str);

/// Every key a shortcut can end on, with its Windows virtual-key code.
pub const KEYS: [(&str, u16); 59] = [
    ("Space", 0x20),
    ("Caps Lock", 0x14),
    ("Enter", 0x0D),
    ("Tab", 0x09),
    ("Backspace", 0x08),
    ("Insert", 0x2D),
    ("Delete", 0x2E),
    ("Home", 0x24),
    ("End", 0x23),
    ("PageUp", 0x21),
    ("PageDown", 0x22),
    ("A", 0x41),
    ("B", 0x42),
    ("C", 0x43),
    ("D", 0x44),
    ("E", 0x45),
    ("F", 0x46),
    ("G", 0x47),
    ("H", 0x48),
    ("I", 0x49),
    ("J", 0x4A),
    ("K", 0x4B),
    ("L", 0x4C),
    ("M", 0x4D),
    ("N", 0x4E),
    ("O", 0x4F),
    ("P", 0x50),
    ("Q", 0x51),
    ("R", 0x52),
    ("S", 0x53),
    ("T", 0x54),
    ("U", 0x55),
    ("V", 0x56),
    ("W", 0x57),
    ("X", 0x58),
    ("Y", 0x59),
    ("Z", 0x5A),
    ("0", 0x30),
    ("1", 0x31),
    ("2", 0x32),
    ("3", 0x33),
    ("4", 0x34),
    ("5", 0x35),
    ("6", 0x36),
    ("7", 0x37),
    ("8", 0x38),
    ("9", 0x39),
    ("F1", 0x70),
    ("F2", 0x71),
    ("F3", 0x72),
    ("F4", 0x73),
    ("F5", 0x74),
    ("F6", 0x75),
    ("F7", 0x76),
    ("F8", 0x77),
    ("F9", 0x78),
    ("F10", 0x79),
    ("F11", 0x7A),
    ("F12", 0x7B),
];

/// Caps Lock on its own, as the dictation shortcut.
pub const CAPS_LOCK: Binding = Binding { ctrl: false, alt: false, shift: false, win: false, key: KeyName("Caps Lock") };

/// Only Windows lets likh hold Caps Lock back from turning on capitals (module docs).
pub const CAPS_LOCK_WORKS: bool = cfg!(target_os = "windows");

impl KeyName {
    pub fn find(name: &str) -> Option<Self> {
        KEYS.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(known, _)| KeyName(known))
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code, reason = "only the Windows backend needs key codes"))]
    pub fn virtual_key(self) -> u16 {
        KEYS.iter().find(|(known, _)| *known == self.0).map_or(0, |(_, code)| *code)
    }

    fn is_function_key(self) -> bool {
        self.0.len() > 1 && self.0.starts_with('F') && self.0[1..].chars().all(|c| c.is_ascii_digit())
    }
}

/// Alt and Win as the keyboard in front of the user calls them: Option and Cmd on a Mac.
/// Shown, and saved: every name parses on every platform.
pub const ALT: &str = if cfg!(target_os = "macos") { "Option" } else { "Alt" };
pub const WIN: &str = if cfg!(target_os = "macos") { "Cmd" } else { "Win" };

/// Why Caps Lock with other keys is refused: Shift + Caps Lock is how you still get capitals.
pub const CAPS_LOCK_ALONE: &str = "Caps Lock works on its own. Press it without other keys.";

/// Why a shortcut without a modifier is refused.
pub const NEEDS_MODIFIER: &str = if cfg!(target_os = "macos") {
    "Add Ctrl, Option or Cmd, so typing never sets it off."
} else {
    "Add Ctrl, Alt or Win, so typing never sets it off."
};

impl Binding {
    /// Builds a shortcut from what was pressed, or says why it can't be one.
    pub fn new(ctrl: bool, alt: bool, shift: bool, win: bool, key: KeyName) -> Result<Self, &'static str> {
        let binding = Self { ctrl, alt, shift, win, key };
        if binding.is_caps_lock() {
            return if binding == CAPS_LOCK { Ok(binding) } else { Err(CAPS_LOCK_ALONE) };
        }
        if !(ctrl || alt || win) && !key.is_function_key() {
            return Err(NEEDS_MODIFIER);
        }
        Ok(binding)
    }

    pub fn is_caps_lock(self) -> bool {
        self.key == CAPS_LOCK.key
    }

    /// The keys in the order people say them, for key caps.
    pub fn parts(self) -> Vec<&'static str> {
        [(self.ctrl, "Ctrl"), (self.alt, ALT), (self.shift, "Shift"), (self.win, WIN)]
            .into_iter()
            .filter_map(|(on, name)| on.then_some(name))
            .chain([self.key.0])
            .collect()
    }
}

impl fmt::Display for Binding {
    /// `Ctrl + Space`: how likh writes a shortcut in sentences.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.parts().join(" + "))
    }
}

impl From<Binding> for String {
    fn from(binding: Binding) -> String {
        binding.parts().join("+")
    }
}

impl TryFrom<String> for Binding {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let (mut ctrl, mut alt, mut shift, mut win, mut key) = (false, false, false, false, None);
        for part in text.split('+').map(str::trim) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" | "option" | "opt" => alt = true,
                "shift" => shift = true,
                "win" | "super" | "cmd" | "command" => win = true,
                _ => key = Some(KeyName::find(part).ok_or_else(|| format!("unknown key {part:?}"))?),
            }
        }
        let key = key.ok_or_else(|| format!("{text:?} has no key besides modifiers"))?;
        Binding::new(ctrl, alt, shift, win, key).map_err(str::to_owned)
    }
}

/// Starts listening for `binding` (and `mouse`, and `paste_last`) on its own
/// thread. Err says why the shortcut couldn't start (on Windows, usually that
/// another app already owns it); a paste-last shortcut that can't is only logged.
/// The keys and buttons `spawn` starts listening for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Triggers {
    pub shortcut: Binding,
    pub paste_last: Option<Binding>,
    pub mouse: MouseTrigger,
    pub action_key: Option<Binding>,
    pub action_mouse: MouseTrigger,
}

impl Triggers {
    pub fn from(settings: &crate::settings::Settings) -> Self {
        Self {
            shortcut: settings.shortcut,
            paste_last: settings.paste_last,
            mouse: settings.mouse,
            action_key: settings.action_key,
            action_mouse: settings.action_mouse,
        }
    }
}

pub fn spawn(dictation: Sender<Input>, triggers: Triggers) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let started = windows::spawn(dictation, triggers);
    #[cfg(not(target_os = "windows"))]
    let started = other::spawn(dictation, triggers);
    note_shortcut(started.is_err());
    started
}

/// Another app already had the shortcut's keys when likh started, so holding
/// them does nothing until they change. Onboarding, the Dictation tab and the
/// pill say so; only the trace knew before.
static SHORTCUT_TAKEN: AtomicBool = AtomicBool::new(false);
/// The same for paste last (the Shortcuts tab says so).
static PASTE_LAST_TAKEN: AtomicBool = AtomicBool::new(false);
/// Another app already had the action key's keys when likh started, so it does nothing until changed.
static ACTION_KEY_TAKEN: AtomicBool = AtomicBool::new(false);

fn note_shortcut(taken: bool) {
    SHORTCUT_TAKEN.store(taken, Ordering::SeqCst);
}

/// Why holding the keys does nothing, when they couldn't start (macOS: no Accessibility permission).
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "only macOS asks for Accessibility"))]
pub const NEEDS_ACCESSIBILITY: &str =
    "likh needs Accessibility access to hear its keys. Allow it in System Settings, Privacy & Security, Accessibility.";

/// macOS: puts likh on the Accessibility list, still off, with the system's own
/// prompt, then opens the list. Opening it alone shows no likh to turn on.
pub fn open_accessibility_settings() {
    // enigo asks for the permission as it starts; what it returns doesn't matter here.
    let _ = enigo::Enigo::new(&enigo::Settings::default());
    crate::shared::open_url(crate::shared::ACCESSIBILITY_SETTINGS);
}

/// macOS: starts every key the moment the Accessibility permission comes on,
/// whichever window it was turned on from, then calls `started`. It looks once
/// a second, only until then.
#[cfg(target_os = "macos")]
pub fn start_when_allowed(
    settings: std::sync::Arc<std::sync::RwLock<crate::settings::Settings>>,
    started: impl FnOnce() + Send + 'static,
) {
    let watch = move || {
        let mut told = false;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if !handy_keys::check_accessibility() {
                continue;
            }
            let triggers = Triggers::from(&settings.read().unwrap_or_else(|poisoned| poisoned.into_inner()));
            match other::start_all(triggers) {
                Ok(()) => break,
                Err(reason) if !told => {
                    told = true;
                    crate::diagnostics::warn("hotkey", format!("still can't hear the keys: {reason}"));
                }
                Err(_) => {}
            }
        }
        note_shortcut(false);
        crate::diagnostics::info("hotkey", "Accessibility is on; likh hears its keys.");
        started();
    };
    if let Err(error) = std::thread::Builder::new().name("likh-access".into()).spawn(watch) {
        crate::diagnostics::error("hotkey", format!("restart likh once Accessibility is on: {error}"));
    }
}

/// Why the shortcut does nothing when it can't start, in the views' few words.
pub fn why_unheard() -> &'static str {
    if cfg!(target_os = "macos") { "likh needs Accessibility access." } else { "Another app has these keys." }
}

/// The shortcut's keys belong to another app (macOS: likh can't listen for any keys yet).
pub fn shortcut_taken() -> bool {
    SHORTCUT_TAKEN.load(Ordering::SeqCst)
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code, reason = "only Windows registers paste last"))]
fn note_paste_last(taken: bool) {
    PASTE_LAST_TAKEN.store(taken, Ordering::SeqCst);
}

/// Paste last's keys belong to another app.
pub fn paste_last_taken() -> bool {
    PASTE_LAST_TAKEN.load(Ordering::SeqCst)
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code, reason = "only Windows registers the action key"))]
fn note_action_key(taken: bool) {
    ACTION_KEY_TAKEN.store(taken, Ordering::SeqCst);
}

/// The action key's keys belong to another app (the Actions tab says so).
pub fn action_key_taken() -> bool {
    ACTION_KEY_TAKEN.load(Ordering::SeqCst)
}

/// Swaps the action key, or turns it off with None. On error the old one stays.
pub fn set_action_key(binding: Option<Binding>) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        windows::set_action_key(binding)
    }
    #[cfg(not(target_os = "windows"))]
    {
        other::set(other::Slot::Action, binding.map(String::from))
    }
}

/// Swaps the mouse button that starts actions, or turns it off.
pub fn set_action_mouse(mouse: MouseTrigger) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        windows::set_action_mouse(mouse)
    }
    #[cfg(not(target_os = "windows"))]
    {
        other::set(other::Slot::ActionMouse, other::mouse_name(mouse))
    }
}

/// Swaps the paste-last shortcut, or turns it off with None. On error the old one stays.
pub fn set_paste_last(binding: Option<Binding>) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        windows::set_paste_last(binding)
    }
    #[cfg(not(target_os = "windows"))]
    {
        other::set(other::Slot::PasteLast, binding.map(String::from))
    }
}

/// Swaps the mouse button that starts dictations, or turns it off.
pub fn set_mouse(mouse: MouseTrigger) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        windows::set_mouse(mouse)
    }
    #[cfg(not(target_os = "windows"))]
    {
        other::set(other::Slot::Mouse, other::mouse_name(mouse))
    }
}

/// Swaps the shortcut for a new one. On error the old one stays.
pub fn rebind(binding: Binding) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        windows::rebind(binding)
    }
    #[cfg(not(target_os = "windows"))]
    {
        other::set(other::Slot::Shortcut, Some(String::from(binding)))
    }
}

/// Stops the shortcut working while someone types a new one, then brings it back.
pub fn pause(paused: bool) {
    #[cfg(target_os = "windows")]
    windows::pause(paused);
    #[cfg(not(target_os = "windows"))]
    other::pause(paused);
}

/// Where Caps Lock is, to the keyboard hook that holds it back from Windows.
#[cfg_attr(not(target_os = "windows"), allow(dead_code, reason = "only Windows hooks Caps Lock"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CapsKey {
    Up,
    /// Down and likh's: it started a dictation, and its coming up belongs to that.
    Ours,
    /// Down with another modifier: Windows' own, so Shift + Caps Lock still gives capitals.
    Theirs,
    /// Already down when the hook went in (picking it by pressing it): not a new press.
    Settling,
}

/// What the keyboard hook does with one Caps Lock event.
#[cfg_attr(not(target_os = "windows"), allow(dead_code, reason = "only Windows hooks Caps Lock"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CapsAnswer {
    /// Let Windows have it.
    Pass,
    /// Keep it from Windows and do nothing: the key repeating while held.
    Swallow,
    /// Keep it from Windows, and it's the shortcut going down.
    Pressed,
    /// Keep it from Windows, and it's the shortcut coming up.
    Released,
}

/// One Caps Lock event: down or up, and whether another modifier is held.
#[cfg_attr(not(target_os = "windows"), allow(dead_code, reason = "only Windows hooks Caps Lock"))]
fn caps_event(was: CapsKey, down: bool, other_modifier: bool) -> (CapsKey, CapsAnswer) {
    match (was, down) {
        (CapsKey::Up, true) if other_modifier => (CapsKey::Theirs, CapsAnswer::Pass),
        (CapsKey::Up, true) => (CapsKey::Ours, CapsAnswer::Pressed),
        (CapsKey::Up, false) => (CapsKey::Up, CapsAnswer::Pass),
        (CapsKey::Ours, true) => (CapsKey::Ours, CapsAnswer::Swallow),
        (CapsKey::Ours, false) => (CapsKey::Up, CapsAnswer::Released),
        (CapsKey::Theirs, true) => (CapsKey::Theirs, CapsAnswer::Pass),
        (CapsKey::Theirs, false) => (CapsKey::Up, CapsAnswer::Pass),
        (CapsKey::Settling, true) => (CapsKey::Settling, CapsAnswer::Swallow),
        (CapsKey::Settling, false) => (CapsKey::Up, CapsAnswer::Swallow),
    }
}

/// Who wants Esc right now: a recording that can be cancelled, an action that can be stopped.
static ESCAPE_FOR_DICTATION: AtomicBool = AtomicBool::new(false);
static ESCAPE_FOR_ACTION: AtomicBool = AtomicBool::new(false);

/// Esc belongs to likh only while a recording can be cancelled (or an action stopped).
pub fn watch_escape(on: bool) {
    ESCAPE_FOR_DICTATION.store(on, Ordering::SeqCst);
    apply_escape();
}

/// Esc belongs to likh while an action runs or waits to be confirmed.
pub fn watch_escape_for_action(on: bool) {
    ESCAPE_FOR_ACTION.store(on, Ordering::SeqCst);
    apply_escape();
}

fn apply_escape() {
    #[cfg(target_os = "windows")]
    windows::watch_escape(escape_wanted());
}

/// A recording can be cancelled or an action stopped: Esc does it.
fn escape_wanted() -> bool {
    ESCAPE_FOR_DICTATION.load(Ordering::SeqCst) || ESCAPE_FOR_ACTION.load(Ordering::SeqCst)
}

/// macOS: one handy-keys event tap for every key and button, on one thread
/// that sleeps until a key moves. handy-keys' own `HotkeyManager` wakes ten
/// times a second for as long as it lives, and each one is another tap every
/// keystroke on the Mac waits for, so likh does the matching itself (`Keys`).
/// Esc is heard but never taken, so it still reaches apps; it cancels only
/// while there's something to cancel. Taken keys aren't a thing here: the tap
/// needs the Accessibility permission, and without it nothing starts.
#[cfg(not(target_os = "windows"))]
mod other {
    use super::{MouseTrigger, Triggers};
    use crate::dictation::Input;
    use handy_keys::{BlockingHotkeys, Hotkey, Key, KeyEvent, KeyboardListener, Modifiers};
    use std::collections::HashSet;
    use std::sync::mpsc::Sender;
    use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock};

    /// What a key does.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Slot {
        Shortcut,
        PasteLast,
        Action,
        Mouse,
        ActionMouse,
    }

    impl Slot {
        fn pressed(self) -> Option<Input> {
            match self {
                Slot::Shortcut | Slot::Mouse => Some(Input::Hold),
                Slot::Action | Slot::ActionMouse => Some(Input::Live),
                Slot::PasteLast => None,
            }
        }

        /// Paste last waits for its keys to come up, so the paste isn't read as a shortcut.
        fn released(self) -> Option<Input> {
            match self {
                Slot::Shortcut | Slot::Mouse => Some(Input::Release(std::time::Instant::now())),
                Slot::Action | Slot::ActionMouse => None,
                Slot::PasteLast => Some(Input::PasteLast),
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Heard {
        Pressed(Slot),
        Released(Slot),
        Escape,
    }

    /// Which keys are likh's and which are down. Fed one event at a time.
    #[derive(Default)]
    pub struct Keys {
        slots: Vec<(Slot, Hotkey)>,
        /// Physically down: a key repeating while it's held isn't a new press.
        down: Vec<Key>,
        /// Went down as a shortcut and hasn't come up.
        pressed: Vec<(Slot, Key)>,
        /// Picking new keys in likh's window: they reach the window and do nothing.
        pub paused: bool,
    }

    impl Keys {
        pub fn put(&mut self, slot: Slot, hotkey: Option<Hotkey>) {
            self.slots.retain(|(taken, _)| *taken != slot);
            self.slots.extend(hotkey.map(|hotkey| (slot, hotkey)));
        }

        pub fn hear(&mut self, event: &KeyEvent) -> Vec<Heard> {
            let Some(key) = event.key else { return Vec::new() };
            if !event.is_key_down {
                self.down.retain(|held| *held != key);
                let up = self.pressed.iter().filter(|(_, held)| *held == key).map(|(slot, _)| Heard::Released(*slot));
                let up = up.collect();
                self.pressed.retain(|(_, held)| *held != key);
                return up;
            }
            if self.down.contains(&key) {
                return Vec::new();
            }
            self.down.push(key);
            if self.paused {
                return Vec::new();
            }
            // Any modifiers: while the shortcut is held, its own are down too.
            if key == Key::Escape {
                return vec![Heard::Escape];
            }
            // macOS adds Fn to F1-F12, Home and the like by itself.
            let modifiers = event.modifiers.difference(Modifiers::FN);
            let hit: Vec<Slot> = self
                .slots
                .iter()
                .filter(|(_, hotkey)| hotkey.key == Some(key) && hotkey.modifiers.matches(modifiers))
                .map(|(slot, _)| *slot)
                .collect();
            self.pressed.extend(hit.iter().map(|slot| (*slot, key)));
            hit.into_iter().map(Heard::Pressed).collect()
        }

        /// What the app in front mustn't see: likh's keys, and one that's held
        /// under any modifiers. Letting go of Ctrl before Space would otherwise
        /// type spaces until Space comes up too.
        pub fn blocked(&self) -> HashSet<Hotkey> {
            if self.paused {
                return HashSet::new();
            }
            let mut blocked = HashSet::new();
            let mut block = |modifiers: Modifiers, key: Option<Key>| {
                blocked.insert(Hotkey { modifiers, key });
                blocked.insert(Hotkey { modifiers: modifiers | Modifiers::FN, key });
            };
            for (_, hotkey) in &self.slots {
                block(hotkey.modifiers, hotkey.key);
            }
            let groups = [Modifiers::CTRL, Modifiers::OPT, Modifiers::SHIFT, Modifiers::CMD];
            for (_, key) in &self.pressed {
                for mix in 0..1u8 << groups.len() {
                    let held = groups.iter().enumerate().filter(|(bit, _)| mix & (1 << bit) != 0);
                    block(held.fold(Modifiers::empty(), |all, (_, group)| all | *group), Some(*key));
                }
            }
            blocked
        }
    }

    static KEYS: LazyLock<Mutex<Keys>> = LazyLock::new(Mutex::default);
    /// `Keys::blocked`, where the event tap reads it.
    static BLOCKED: LazyLock<BlockingHotkeys> = LazyLock::new(BlockingHotkeys::default);
    static LISTENING: Mutex<bool> = Mutex::new(false);
    static DICTATION: OnceLock<Mutex<Sender<Input>>> = OnceLock::new();

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Changes the keys, then what the tap holds back.
    fn change<T>(with: impl FnOnce(&mut Keys) -> T) -> T {
        let mut keys = lock(&KEYS);
        let result = with(&mut keys);
        *lock(&BLOCKED) = keys.blocked();
        result
    }

    pub fn spawn(dictation: Sender<Input>, triggers: Triggers) -> Result<(), String> {
        let _ = DICTATION.set(Mutex::new(dictation));
        start_all(triggers)
    }

    pub fn start_all(triggers: Triggers) -> Result<(), String> {
        let optional = [
            (Slot::PasteLast, triggers.paste_last.map(String::from), "pasting the last dictation"),
            (Slot::Action, triggers.action_key.map(String::from), "the Live shortcut"),
            (Slot::Mouse, mouse_name(triggers.mouse), "the mouse button"),
            (Slot::ActionMouse, mouse_name(triggers.action_mouse), "the Live mouse button"),
        ];
        for (slot, keys, what) in optional {
            let registered = set(slot, keys);
            if matches!(slot, Slot::Action) {
                super::note_action_key(registered.is_err());
            }
            if let Err(reason) = registered {
                crate::diagnostics::warn("hotkey", format!("{what} won't work: {reason}"));
            }
        }
        set(Slot::Shortcut, Some(String::from(triggers.shortcut)))
    }

    pub fn mouse_name(mouse: MouseTrigger) -> Option<String> {
        match mouse {
            MouseTrigger::Off => None,
            MouseTrigger::Middle => Some("MouseMiddle".into()),
            MouseTrigger::Back => Some("MouseX1".into()),
            MouseTrigger::Forward => Some("MouseX2".into()),
        }
    }

    pub fn pause(paused: bool) {
        change(|keys| keys.paused = paused);
    }

    /// Puts `keys` on `slot`, or turns it off with None. On error the old ones stay.
    pub fn set(slot: Slot, keys: Option<String>) -> Result<(), String> {
        let hotkey: Option<Hotkey> =
            keys.map(|keys| keys.parse()).transpose().map_err(|error: handy_keys::Error| error.to_string())?;
        if hotkey.is_some() {
            listen()?;
        }
        change(|keys| keys.put(slot, hotkey));
        Ok(())
    }

    /// Starts the one listener, unless it's already running.
    fn listen() -> Result<(), String> {
        let mut listening = lock(&LISTENING);
        if *listening {
            return Ok(());
        }
        let listener =
            KeyboardListener::new_with_blocking(BLOCKED.clone()).map_err(|error| explain(&error.to_string()))?;
        std::thread::Builder::new()
            .name("likh-hotkey".into())
            .spawn(move || {
                while let Ok(event) = listener.recv() {
                    // Every key typed anywhere passes here: only likh's own cost more than a look.
                    let mut keys = lock(&KEYS);
                    let heard = keys.hear(&event);
                    if !heard.is_empty() {
                        *lock(&BLOCKED) = keys.blocked();
                    }
                    drop(keys);
                    heard.into_iter().for_each(send);
                }
                *lock(&LISTENING) = false;
            })
            .map_err(|error| error.to_string())?;
        *listening = true;
        Ok(())
    }

    fn send(heard: Heard) {
        let input = match heard {
            Heard::Pressed(slot) => slot.pressed(),
            Heard::Released(slot) => slot.released(),
            Heard::Escape => (super::escape_wanted() && !likh_desktop::escape_was_ours()).then_some(Input::Cancel),
        };
        if let (Some(input), Some(dictation)) = (input, DICTATION.get()) {
            // Fails only while likh is quitting.
            let _ = lock(dictation).send(input);
        }
    }

    /// handy-keys' error, or what to do about the usual one.
    fn explain(error: &str) -> String {
        #[cfg(target_os = "macos")]
        if !handy_keys::check_accessibility() {
            return super::NEEDS_ACCESSIBILITY.into();
        }
        error.to_owned()
    }
}

/// Tests stand in for another app holding the keys, until the guard drops (even
/// when the test fails, so it never leaks into the next). Hold
/// `shared::test_ui::lock()` while it's set: every view that says so reads it.
#[cfg(test)]
pub fn pretend_taken(shortcut: bool, paste_last: bool) -> PretendTaken {
    note_shortcut(shortcut);
    note_paste_last(paste_last);
    PretendTaken
}

#[cfg(test)]
pub struct PretendTaken;

#[cfg(test)]
impl Drop for PretendTaken {
    fn drop(&mut self) {
        note_shortcut(false);
        note_paste_last(false);
    }
}
