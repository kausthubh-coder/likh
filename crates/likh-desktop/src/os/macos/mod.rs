//! macOS: the Accessibility API for reading and pressing, Quartz events as
//! the fallback, CGWindowList for hit tests and the window's own pixels,
//! Launch Services to open apps and links. Coordinates are global points,
//! top-left origin, so native == logical.

mod ffi;

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use ffi::{Ax, CGPoint, CGRect, CGSize, Cf};

use super::Walk;
use crate::geometry::{Display, Rect};
use crate::image::Pixels;
use crate::policy::{Combo, Key, Mod};
use crate::targets::{self, Snapshot};
use crate::{Button, ScrollDir};

const PERMISSION: &str = "likh needs the Accessibility permission to read and use other apps. Turn on likh in System Settings › Privacy & Security › Accessibility.";
const CAPTURE_PERMISSION: &str = "likh needs the Screen Recording permission to take a picture. Turn on likh in System Settings › Privacy & Security › Screen & System Audio Recording.";
/// One look stops after this long and says it's partial.
const WALK_TIME: Duration = Duration::from_millis(2500);

/// What sits outside the window (the rest of a long page) is looked into after
/// everything on show, and only this much longer: a few apps misplace a
/// container whose contents are on show.
const OFF_SCREEN_TIME: Duration = Duration::from_millis(100);
/// How long a browser gets to put its page in the tree after it's asked to.
/// Chrome waits two seconds before it starts.
const PAGE_TIME: Duration = Duration::from_millis(3500);

/// Nothing to restore on macOS: coordinates don't depend on the thread.
pub struct Scope;

#[derive(Clone)]
pub struct Element(Ax);

#[derive(Clone)]
pub struct Window {
    pub pid: u32,
    pub app: String,
    pub title: String,
    pub rect: Rect,
    ax: Ax,
    number: Option<u32>,
    /// The app says nothing about it (many games): `ax` is the app itself, and
    /// macOS' own window list is all likh knows.
    bare: bool,
}

pub struct RunningApp {
    pub label: String,
    pid: u32,
}

pub struct Installed {
    pub label: String,
    path: String,
}

#[derive(Default)]
pub struct Os {
    /// Apps already asked to build their web accessibility tree.
    woke: RefCell<HashMap<u32, Woke>>,
    timeout_set: RefCell<bool>,
}

/// Roles worth calling collapsed.
const OPENS: &[&str] = &["popup", "combobox", "disclosure", "listitem", "menuitem"];

struct Woke {
    at: Instant,
    /// It draws its windows as web pages, so there's a page to wait for.
    web: bool,
    /// likh switched this on, so likh switches it off.
    enhanced: bool,
}

const ATTRS: &[&str] = &[
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXPlaceholderValue",
    "AXIdentifier",
    "AXPosition",
    "AXSize",
    "AXEnabled",
    "AXFocused",
    "AXChildren",
    "AXExpanded",
    "AXSelected",
    "AXDisclosing",
];

fn role_of(role: &str, subrole: &str) -> &'static str {
    match (role, subrole) {
        (_, "AXSecureTextField") | ("AXSecureTextField", _) => "textfield",
        ("AXCheckBox", "AXSwitch") => "switch",
        ("AXRadioButton", "AXTabButton") => "tab",
        ("AXButton" | "AXMenuButton", _) => "button",
        ("AXCheckBox", _) => "checkbox",
        ("AXRadioButton", _) => "radio",
        ("AXTextField" | "AXSearchField", _) => "textfield",
        ("AXTextArea", _) => "textarea",
        ("AXComboBox", _) => "combobox",
        ("AXPopUpButton", _) => "popup",
        ("AXLink", _) => "link",
        ("AXMenuItem" | "AXMenuBarItem", _) => "menuitem",
        ("AXTab", _) => "tab",
        ("AXRow" | "AXOutlineRow", _) => "listitem",
        ("AXCell", _) => "cell",
        ("AXSlider", _) => "slider",
        ("AXIncrementor" | "AXStepper", _) => "spinner",
        ("AXDisclosureTriangle", _) => "disclosure",
        ("AXScrollBar", _) => "scrollbar",
        ("AXStaticText", _) => "text",
        ("AXHeading", _) => "heading",
        ("AXImage", _) => "image",
        ("AXWebArea", _) => "document",
        _ => "other",
    }
}

fn is_secure(role: &str, subrole: &str) -> bool {
    role == "AXSecureTextField" || subrole == "AXSecureTextField"
}

fn text(v: &Option<Cf>) -> String {
    v.as_ref().and_then(Cf::string).unwrap_or_default()
}

fn to_rect(pos: Option<CGPoint>, size: Option<CGSize>) -> Option<Rect> {
    let (p, s) = (pos?, size?);
    Some(Rect::new(p.x, p.y, s.width, s.height))
}

fn cg_rect(r: &Rect) -> CGRect {
    CGRect { origin: CGPoint { x: r.x, y: r.y }, size: CGSize { width: r.w, height: r.h } }
}

/// One element's attributes as a Snapshot, plus its children.
fn read(el: &Ax, names: &Cf, pid: u32, want_text: bool) -> Option<(Snapshot, Vec<Cf>, bool)> {
    let v = el.attrs(names, ATTRS.len()).ok()?;
    let role = text(&v[0]);
    let subrole = text(&v[1]);
    let secure = is_secure(&role, &subrole);
    let mut name = [&v[2], &v[3], &v[4]].iter().map(|x| text(x)).find(|s| !s.trim().is_empty()).unwrap_or_default();
    let canonical = role_of(&role, &subrole);
    if want_text && name.is_empty() && matches!(canonical, "text" | "heading") && !secure {
        name = el.attr("AXValue").ok().flatten().and_then(|v| v.string()).unwrap_or_default();
    }
    let rect = to_rect(v[6].as_ref().and_then(Cf::ax_point), v[7].as_ref().and_then(Cf::ax_size))
        .unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));
    let children = if secure { Vec::new() } else { v[10].as_ref().and_then(Cf::array).unwrap_or_default() };
    let snap = Snapshot {
        role: canonical,
        name: targets::clip(&name, targets::NAME_LIMIT),
        native_id: text(&v[5]),
        rect,
        enabled: v[8].as_ref().and_then(Cf::boolean).unwrap_or(true),
        focused: v[9].as_ref().and_then(Cf::boolean).unwrap_or(false),
        secure,
        pid,
        state: targets::State {
            // AXExpanded on menus and pop-ups, AXDisclosing on outline rows.
            // Chromium says "not expanded" about every link and text on a page.
            expanded: v[11]
                .as_ref()
                .and_then(Cf::boolean)
                .or_else(|| v[13].as_ref().and_then(Cf::boolean))
                .filter(|open| *open || OPENS.contains(&canonical)),
            // A checkbox's AXValue is 0, 1 or 2 (mixed). Read only for these
            // roles: a field's AXValue is its text.
            checked: matches!(canonical, "checkbox" | "switch" | "radio")
                .then(|| el.attr("AXValue").ok().flatten().and_then(|v| v.number()))
                .flatten()
                .and_then(|n| match n as i64 {
                    0 => Some(false),
                    1 => Some(true),
                    _ => None,
                }),
            selected: v[12].as_ref().and_then(Cf::boolean).unwrap_or(false),
        },
    };
    let is_window = role == "AXWindow";
    Some((snap, children, is_window))
}

fn ax_error(e: i32) -> String {
    if e == ffi::API_DISABLED { PERMISSION.into() } else { format!("macOS Accessibility didn't answer (error {e})") }
}

fn flags(mods: &[Mod]) -> u64 {
    mods.iter().fold(0u64, |f, m| {
        f | match m {
            Mod::Meta => 0x10_0000,
            Mod::Shift => 0x2_0000,
            Mod::Ctrl => 0x4_0000,
            Mod::Alt => 0x8_0000,
        }
    })
}

/// The kinds of app that draw with a web page, by where their renderer sits.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Web {
    Browser,
    Electron,
}

fn web_app(program: &str) -> Option<Web> {
    let (bundle, _) = program.split_once("/Contents/MacOS/")?;
    let entries = |dir: &str| -> Vec<String> {
        std::fs::read_dir(dir)
            .map(|rd| rd.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect())
            .unwrap_or_default()
    };
    let renderer = |names: &[String]| names.iter().any(|n| n.ends_with("Helper (Renderer).app"));
    let frameworks = format!("{bundle}/Contents/Frameworks");
    let inside = entries(&frameworks);
    if renderer(&inside) {
        return Some(Web::Electron);
    }
    inside
        .iter()
        .filter(|f| f.ends_with(".framework"))
        .any(|f| {
            let versions = format!("{frameworks}/{f}/Versions");
            entries(&versions).iter().any(|v| renderer(&entries(&format!("{versions}/{v}/Helpers"))))
        })
        .then_some(Web::Browser)
}

/// May likh take pictures of other apps' windows?
pub fn pictures_allowed() -> bool {
    ffi::screen_capture_allowed()
}

/// macOS asks the person, once.
pub fn ask_for_pictures() {
    ffi::request_screen_capture();
}

/// The login window has the screen.
pub fn screen_locked() -> bool {
    ffi::screen_locked()
}

impl Os {
    pub fn new() -> Os {
        Os::default()
    }

    pub fn thread_scope(&self) -> Scope {
        Scope
    }

    fn ready(&self) -> Result<(), String> {
        if !ffi::ax_trusted() {
            return Err(PERMISSION.into());
        }
        if !*self.timeout_set.borrow() {
            if let Some(sys) = Ax::system_wide() {
                sys.set_timeout(1.5);
            }
            *self.timeout_set.borrow_mut() = true;
        }
        Ok(())
    }

    pub fn displays(&self) -> Result<Vec<Display>, String> {
        let list = ffi::displays();
        if list.is_empty() {
            return Err("macOS reported no displays".into());
        }
        Ok(list
            .into_iter()
            .map(|d| Display {
                id: d.id,
                native: Rect::new(d.bounds.origin.x, d.bounds.origin.y, d.bounds.size.width, d.bounds.size.height),
                scale: d.scale,
                native_per_logical: 1.0,
                primary: d.main,
            })
            .collect())
    }

    fn front_pid(&self) -> Result<u32, String> {
        let sys = Ax::system_wide().ok_or("macOS Accessibility isn't available")?;
        if let Ok(Some(app)) = sys.attr("AXFocusedApplication")
            && app.is_ax_element()
            && let Some(pid) = Ax(app).pid()
        {
            return Ok(pid);
        }
        // Some apps don't answer the focused-app question: the frontmost
        // normal window's owner is the app in front.
        let (_, pid_key, _, layer_key, _, _) = ffi::keys();
        ffi::window_list()
            .iter()
            .find(|w| {
                w.get(layer_key).and_then(|l| l.number()) == Some(0.0)
                    && w.get(pid_key).and_then(|p| p.number()) != Some(f64::from(std::process::id()))
            })
            .and_then(|w| w.get(pid_key).and_then(|p| p.number()))
            .map(|p| p as u32)
            .ok_or_else(|| "No app is in front.".into())
    }

    /// Electron and Chromium build their accessibility tree only when asked:
    /// Electron through its own switch, browsers through VoiceOver's.
    fn wake(&self, app: &Ax, pid: u32) {
        let mut woke = self.woke.borrow_mut();
        if woke.contains_key(&pid) {
            return;
        }
        let Some(yes) = ffi::cf_true() else { return };
        let web = ffi::program_path(pid).and_then(|p| web_app(&p));
        app.set("AXManualAccessibility", &yes);
        let on = || app.attr("AXEnhancedUserInterface").ok().flatten().and_then(|v| v.boolean()) == Some(true);
        let enhanced = web == Some(Web::Browser) && !on() && {
            app.set("AXEnhancedUserInterface", &yes);
            true
        };
        woke.insert(pid, Woke { at: Instant::now(), web: web.is_some(), enhanced });
    }

    /// Asks the app in front to get its controls ready, so the first look at
    /// it doesn't wait.
    pub fn warm(&self) {
        if self.ready().is_ok()
            && let Ok(pid) = self.front_pid()
            && pid != std::process::id()
            && let Some(app) = Ax::application(pid as i32)
        {
            self.wake(&app, pid);
        }
    }

    /// The call is over: browsers go back to how they were.
    pub fn rest(&self) {
        for (pid, _) in self.woke.borrow_mut().drain().filter(|(_, w)| w.enhanced) {
            if let (Some(app), Some(no)) = (Ax::application(pid as i32), ffi::cf_bool(false)) {
                app.set("AXEnhancedUserInterface", &no);
            }
        }
    }

    /// Brings the first window that isn't likh's to the front.
    pub fn step_aside(&self) -> Result<(), String> {
        let name = self.open_apps().into_iter().next().ok_or("No other app has a window open.")?;
        let app = self.running_app(&name)?.ok_or("No other app has a window open.")?;
        self.activate(&app)
    }

    pub fn foreground(&self) -> Result<Window, String> {
        self.ready()?;
        self.main_window(self.front_pid()?)
    }

    /// The window an app would show first: its focused one, else its main one.
    fn main_window(&self, pid: u32) -> Result<Window, String> {
        let app = Ax::application(pid as i32).ok_or("couldn't reach the app")?;
        self.wake(&app, pid);
        let window = ["AXFocusedWindow", "AXMainWindow"]
            .iter()
            .find_map(|a| app.attr(a).ok().flatten().filter(Cf::is_ax_element))
            .map(Ax);
        match window {
            Some(window) => self.window(&app, window, pid),
            None => bare_window(app, pid, None).ok_or_else(|| "The app has no window open.".into()),
        }
    }

    fn window(&self, app: &Ax, window: Ax, pid: u32) -> Result<Window, String> {
        let names = ffi::cfstr_array(ATTRS).ok_or("out of memory")?;
        let (snap, _, _) = read(&window, &names, pid, false).ok_or("The window didn't answer.")?;
        if snap.rect.is_empty() {
            return Err("The window has no size.".into());
        }
        let app_name = app
            .attr("AXTitle")
            .ok()
            .flatten()
            .and_then(|t| t.string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| format!("app {pid}"));
        let number = window_number(pid, &snap.rect);
        Ok(Window { pid, app: app_name, title: snap.name, rect: snap.rect, ax: window, number, bare: false })
    }

    pub fn same_window(&self, a: &Window, b: &Window) -> bool {
        a.pid == b.pid && if a.bare || b.bare { a.number == b.number } else { a.ax.equal(&b.ax) }
    }

    /// The same window read again: None when it's closed or minimized.
    pub fn refresh(&self, window: &Window) -> Option<Window> {
        self.ready().ok()?;
        if window.bare {
            return bare_window(window.ax.clone(), window.pid, window.number);
        }
        let minimized = window.ax.attr("AXMinimized").ok().flatten().and_then(|v| v.boolean());
        if minimized == Some(true) {
            return None;
        }
        self.window(&Ax::application(window.pid as i32)?, window.ax.clone(), window.pid).ok()
    }

    /// The main window of a running app, wherever it is in the stack.
    pub fn window_of(&self, name: &str) -> Result<Option<Window>, String> {
        self.ready()?;
        self.running_app(name)?.map(|app| self.main_window(app.pid)).transpose()
    }

    pub fn controls(&self, window: &Window, include_context: bool, budget: usize) -> Result<Walk<Element>, String> {
        self.ready()?;
        if window.bare {
            return Ok(Walk { items: Vec::new(), truncated: false });
        }
        let page_by = self.woke.borrow().get(&window.pid).filter(|w| w.web).map(|w| w.at + PAGE_TIME);
        loop {
            let (walk, page) = self.walk(window, include_context, budget)?;
            if page || page_by.is_none_or(|by| Instant::now() >= by) {
                return Ok(walk);
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }

    /// The controls, and whether a web page with something in it is among them.
    fn walk(&self, window: &Window, include_context: bool, budget: usize) -> Result<(Walk<Element>, bool), String> {
        let names = ffi::cfstr_array(ATTRS).ok_or("out of memory")?;
        let started = Instant::now();
        let mut stack = vec![window.ax.clone()];
        let mut items = Vec::new();
        let mut seen = 0usize;
        let mut truncated = false;
        let mut page = false;
        let mut off_screen = Vec::new();
        // Set once everything on show has been read.
        let mut last_call: Option<Duration> = None;
        loop {
            if stack.is_empty() && last_call.is_none() {
                last_call = Some(started.elapsed() + OFF_SCREEN_TIME);
                stack = std::mem::take(&mut off_screen);
                stack.reverse();
            }
            let Some(el) = stack.pop() else { break };
            if seen >= budget || started.elapsed() > last_call.unwrap_or(WALK_TIME) {
                truncated = last_call.is_none();
                break;
            }
            seen += 1;
            let Some((snap, children, is_window)) = read(&el, &names, window.pid, include_context) else {
                if seen == 1 {
                    return Err("The window in front didn't answer.".into());
                }
                continue;
            };
            page |= snap.role == "document" && !children.is_empty();
            let hidden = !snap.rect.is_empty() && snap.rect.intersect(&window.rect).is_none();
            let listed =
                targets::INTERACTIVE.contains(&snap.role) || (include_context && targets::CONTEXT.contains(&snap.role));
            if listed && !is_window && !snap.rect.is_empty() {
                items.push((Element(el.clone()), snap));
            }
            let children = children.into_iter().filter(Cf::is_ax_element).map(Ax);
            if hidden && last_call.is_none() {
                off_screen.extend(children);
            } else {
                stack.extend(children.rev());
            }
        }
        Ok((Walk { items, truncated }, page))
    }

    pub fn snapshot(&self, e: &Element) -> Option<Snapshot> {
        let names = ffi::cfstr_array(ATTRS)?;
        let pid = e.0.pid()?;
        read(&e.0, &names, pid, true).map(|(s, _, _)| s)
    }

    pub fn value(&self, e: &Element) -> Option<String> {
        let role = e.0.attr("AXRole").ok().flatten().and_then(|v| v.string()).unwrap_or_default();
        let subrole = e.0.attr("AXSubrole").ok().flatten().and_then(|v| v.string()).unwrap_or_default();
        if is_secure(&role, &subrole) {
            return None;
        }
        e.0.attr("AXValue").ok().flatten().and_then(|v| v.string())
    }

    pub fn focused(&self) -> Result<Option<(Element, Snapshot)>, String> {
        self.ready()?;
        let sys = Ax::system_wide().ok_or("macOS Accessibility isn't available")?;
        let el = match sys.attr("AXFocusedUIElement") {
            Ok(Some(el)) if el.is_ax_element() => Ax(el),
            Ok(_) => return Ok(None),
            Err(e) => return Err(ax_error(e)),
        };
        let names = ffi::cfstr_array(ATTRS).ok_or("out of memory")?;
        let pid = el.pid().ok_or("The focused control didn't say which app it's in.")?;
        Ok(read(&el, &names, pid, false).map(|(s, _, _)| (Element(el), s)))
    }

    pub fn can_press(&self, e: &Element) -> bool {
        let Some(snap) = self.snapshot(e) else {
            return false;
        };
        if targets::is_text_input(snap.role) {
            return e.0.settable("AXFocused");
        }
        e.0.actions().iter().any(|a| a == "AXPress")
    }

    /// The app's own action: AXPress, or focus for a text field.
    pub fn press(&self, e: &Element) -> Result<Option<&'static str>, String> {
        self.ready()?;
        let snap = self.snapshot(e).ok_or("the control is gone")?;
        if targets::is_text_input(snap.role) {
            let yes = ffi::cf_true().ok_or("out of memory")?;
            return match e.0.set("AXFocused", &yes) {
                ffi::AX_SUCCESS => Ok(Some("Accessibility focus")),
                _ => Ok(None),
            };
        }
        if !e.0.actions().iter().any(|a| a == "AXPress") {
            return Ok(None);
        }
        match e.0.perform("AXPress") {
            ffi::AX_SUCCESS => Ok(Some("Accessibility press")),
            err => Err(ax_error(err)),
        }
    }

    pub fn set_value(&self, e: &Element, text: &str) -> Result<bool, String> {
        self.ready()?;
        if !e.0.settable("AXValue") {
            return Ok(false);
        }
        let value = ffi::cfstr(text).ok_or("out of memory")?;
        match e.0.set("AXValue", &value) {
            ffi::AX_SUCCESS => Ok(true),
            err => Err(ax_error(err)),
        }
    }

    pub fn focus(&self, e: &Element) -> Result<(), String> {
        self.ready()?;
        let yes = ffi::cf_true().ok_or("out of memory")?;
        match e.0.set("AXFocused", &yes) {
            ffi::AX_SUCCESS => Ok(()),
            err => Err(ax_error(err)),
        }
    }

    /// macOS has no general scroll action; the caller falls back to the wheel.
    pub fn scroll(&self, _e: &Element, _dir: ScrollDir, _amount: u32) -> Result<bool, String> {
        Ok(false)
    }

    /// Whose window a click at this point reaches. macOS' own hit test comes
    /// first: the window list also has overlays that let clicks through (the
    /// Dock keeps one over the whole screen, above every app).
    pub fn pid_at(&self, x: f64, y: f64) -> Option<u32> {
        let own = std::process::id();
        let hit = Ax::system_wide().and_then(|sys| sys.at(x, y)).and_then(|el| el.pid());
        if hit.is_some_and(|pid| pid != own) {
            return hit;
        }
        let screens: Vec<Rect> = self.displays().unwrap_or_default().iter().map(|d| d.native).collect();
        let (_, pid_key, _, layer_key, bounds_key, alpha_key) = ffi::keys();
        ffi::window_list().iter().find_map(|w| {
            let pid = w.get(pid_key)?.number()? as u32;
            let alpha = w.get(alpha_key).and_then(|a| a.number()).unwrap_or(1.0);
            let b = w.get(bounds_key)?.rect_from_dict()?;
            let r = Rect::new(b.origin.x, b.origin.y, b.size.width, b.size.height);
            let above = w.get(layer_key).and_then(|l| l.number()).is_some_and(|layer| layer > 0.0);
            let overlay = above && screens.iter().any(|screen| r.close_to(screen, 1.0));
            (pid != own && !overlay && alpha > 0.0 && r.contains(x, y)).then_some(pid)
        })
    }

    /// The pointer glides the last stretch: apps open hover menus on movement,
    /// not on a pointer that is suddenly there.
    pub fn move_to(&self, x: f64, y: f64) -> Result<(), String> {
        self.ready()?;
        let mut ok = true;
        for left in [6.0, 3.0, 0.0] {
            ok &= ffi::post_mouse(ffi::MOUSE_MOVED, CGPoint { x: x - left, y }, 0, 0, 0);
            std::thread::sleep(Duration::from_millis(12));
        }
        if ok { Ok(()) } else { Err("macOS didn't move the pointer".into()) }
    }

    pub fn click(&self, x: f64, y: f64, button: Button, clicks: u32, held: &[Mod]) -> Result<(), String> {
        self.ready()?;
        let at = CGPoint { x, y };
        let (down, _, up, b) = mouse(button);
        let ok = holding(held, |flags| {
            let mut ok = ffi::post_mouse(ffi::MOUSE_MOVED, at, 0, 0, flags);
            std::thread::sleep(Duration::from_millis(15));
            for nth in 1..=i64::from(clicks) {
                ok &= ffi::post_mouse(down, at, b, nth, flags);
                std::thread::sleep(Duration::from_millis(10));
                ok &= ffi::post_mouse(up, at, b, nth, flags);
            }
            ok
        });
        if ok { Ok(()) } else { Err("macOS didn't take the click".into()) }
    }

    /// Button down at `from`, glide to `to` with drag events, up. The button
    /// always comes up.
    pub fn drag(&self, from: (f64, f64), to: (f64, f64), button: Button, held: &[Mod]) -> Result<(), String> {
        const STEPS: u32 = 12;
        self.ready()?;
        let (down, dragged, up, b) = mouse(button);
        let start = CGPoint { x: from.0, y: from.1 };
        let ok = holding(held, |flags| {
            let mut ok = ffi::post_mouse(ffi::MOUSE_MOVED, start, 0, 0, flags);
            std::thread::sleep(Duration::from_millis(15));
            ok &= ffi::post_mouse(down, start, b, 1, flags);
            std::thread::sleep(Duration::from_millis(40));
            for i in 1..=STEPS {
                let t = f64::from(i) / f64::from(STEPS);
                let at = CGPoint { x: from.0 + (to.0 - from.0) * t, y: from.1 + (to.1 - from.1) * t };
                ok &= ffi::post_mouse(dragged, at, b, 0, flags);
                std::thread::sleep(Duration::from_millis(12));
            }
            std::thread::sleep(Duration::from_millis(40));
            ok &= ffi::post_mouse(up, CGPoint { x: to.0, y: to.1 }, b, 1, flags);
            ok
        });
        if ok { Ok(()) } else { Err("macOS didn't take the drag".into()) }
    }

    /// AXExpanded (menus, pop-ups) or AXDisclosing (outline rows), else the
    /// menu action. Ok(None) when the control doesn't open and close.
    pub fn set_expanded(&self, e: &Element, open: bool) -> Result<Option<&'static str>, String> {
        self.ready()?;
        for attr in ["AXExpanded", "AXDisclosing"] {
            if e.0.settable(attr) {
                let value = ffi::cf_bool(open).ok_or("out of memory")?;
                return match e.0.set(attr, &value) {
                    ffi::AX_SUCCESS => Ok(Some("Accessibility expand")),
                    err => Err(ax_error(err)),
                };
            }
        }
        if open && e.0.actions().iter().any(|a| a == "AXShowMenu") {
            return match e.0.perform("AXShowMenu") {
                ffi::AX_SUCCESS => Ok(Some("Accessibility show menu")),
                err => Err(ax_error(err)),
            };
        }
        Ok(None)
    }

    /// A slider or stepper's AXValue, inside AXMinValue..AXMaxValue.
    pub fn set_number(&self, e: &Element, n: f64) -> Result<Option<&'static str>, String> {
        self.ready()?;
        if !e.0.settable("AXValue") {
            return Ok(None);
        }
        let bound = |name: &str| e.0.attr(name).ok().flatten().and_then(|v| v.number());
        if let (Some(min), Some(max)) = (bound("AXMinValue"), bound("AXMaxValue"))
            && !(min..=max).contains(&n)
        {
            return Err(format!("it takes {min} to {max}"));
        }
        let value = ffi::cf_number(n).ok_or("out of memory")?;
        match e.0.set("AXValue", &value) {
            ffi::AX_SUCCESS => Ok(Some("Accessibility value")),
            err => Err(ax_error(err)),
        }
    }

    pub fn wheel(&self, x: f64, y: f64, dir: ScrollDir, amount: u32) -> Result<(), String> {
        self.ready()?;
        let at = CGPoint { x, y };
        let mut ok = ffi::post_mouse(ffi::MOUSE_MOVED, at, 0, 0, 0);
        let (v, h) = match dir {
            ScrollDir::Up => (3, 0),
            ScrollDir::Down => (-3, 0),
            ScrollDir::Left => (0, 3),
            ScrollDir::Right => (0, -3),
        };
        for _ in 0..amount {
            ok &= ffi::post_scroll(at, v, h);
            std::thread::sleep(Duration::from_millis(12));
        }
        if ok { Ok(()) } else { Err("macOS didn't take the scroll".into()) }
    }

    pub fn type_text(&self, text: &str) -> Result<(), String> {
        self.ready()?;
        let mut ok = true;
        let mut chunk: Vec<u16> = Vec::new();
        let flush = |chunk: &mut Vec<u16>, ok: &mut bool| {
            for part in chunk.chunks(16) {
                *ok &= ffi::post_key(0, true, 0, Some(part));
                *ok &= ffi::post_key(0, false, 0, Some(part));
                std::thread::sleep(Duration::from_millis(4));
            }
            chunk.clear();
        };
        for c in text.chars() {
            let special = match c {
                '\n' => Some(36),
                '\t' => Some(48),
                _ => None,
            };
            match special {
                Some(key) => {
                    flush(&mut chunk, &mut ok);
                    ok &= ffi::post_key(key, true, 0, None);
                    ok &= ffi::post_key(key, false, 0, None);
                }
                None => {
                    let mut buf = [0u16; 2];
                    chunk.extend_from_slice(c.encode_utf16(&mut buf));
                }
            }
        }
        flush(&mut chunk, &mut ok);
        if ok { Ok(()) } else { Err("macOS didn't take the typing".into()) }
    }

    pub fn press_combo(&self, combo: &Combo) -> Result<(), String> {
        self.ready()?;
        let key = mac_key(combo.key).ok_or("that key has no Mac key code")?;
        let ok = holding(&combo.mods, |flags| {
            ffi::post_key(key, true, flags, None) & ffi::post_key(key, false, flags, None)
        });
        std::thread::sleep(Duration::from_millis(10));
        if ok { Ok(()) } else { Err("macOS didn't take the key press".into()) }
    }

    /// One half of a key press, for a key that's held.
    pub fn key_down(&self, combo: &Combo, down: bool) -> Result<(), String> {
        self.ready()?;
        let key = mac_key(combo.key).ok_or("that key has no Mac key code")?;
        let press = || ffi::post_key(key, down, flags(&combo.mods), None);
        let ok = if down { modifiers(&combo.mods, true) & press() } else { press() & modifiers(&combo.mods, false) };
        if ok { Ok(()) } else { Err("macOS didn't take the key press".into()) }
    }

    /// Picks an item in the app's own menu bar, without opening the menus.
    /// `names` goes from the menu to the item.
    pub fn menu(&self, window: &Window, names: &[String]) -> Result<(), String> {
        self.ready()?;
        let app = Ax::application(window.pid as i32).ok_or("couldn't reach the app")?;
        let title = |item: &Ax| text(&item.attr("AXTitle").ok().flatten());
        let children = |el: &Ax| -> Vec<Ax> {
            let list = el.attr("AXChildren").ok().flatten().and_then(|c| c.array()).unwrap_or_default();
            list.into_iter().filter(Cf::is_ax_element).map(Ax).collect()
        };
        let mut level = app.attr("AXMenuBar").ok().flatten().filter(Cf::is_ax_element).map(Ax);
        let mut found: Option<Ax> = None;
        for name in names {
            let items = level.as_ref().map(children).unwrap_or_default();
            let titles: Vec<String> = items.iter().map(title).collect();
            let nth = targets::menu_item(&titles, name).ok_or_else(|| {
                let there: Vec<&str> = titles.iter().map(String::as_str).filter(|t| !t.is_empty()).take(40).collect();
                format!("There's no \"{name}\" there. The menu has: {}.", there.join(", "))
            })?;
            let item = items.into_iter().nth(nth).ok_or("the menu changed")?;
            level = children(&item).into_iter().next();
            found = Some(item);
        }
        let item = found.ok_or("path is required")?;
        if level.is_some() {
            let inside: Vec<String> =
                level.iter().flat_map(children).map(|i| title(&i)).filter(|t| !t.is_empty()).take(40).collect();
            return Err(format!("That's a menu, not an item. It has: {}.", inside.join(", ")));
        }
        if item.attr("AXEnabled").ok().flatten().and_then(|v| v.boolean()) == Some(false) {
            return Err("That menu item is greyed out right now.".into());
        }
        match item.perform("AXPress") {
            ffi::AX_SUCCESS => Ok(()),
            err => Err(ax_error(err)),
        }
    }

    pub fn modifiers_down(&self) -> bool {
        ffi::held_flags() & (0x10_0000 | 0x2_0000 | 0x4_0000 | 0x8_0000) != 0
    }

    pub fn since_last_input(&self) -> Option<Duration> {
        let s = ffi::seconds_since_input();
        (s.is_finite() && s >= 0.0).then(|| Duration::from_secs_f64(s))
    }

    pub fn secure_input_on(&self) -> bool {
        ffi::secure_input()
    }

    pub fn capture(&self, window: &Window, region: &Rect) -> Result<Pixels, String> {
        if !ffi::screen_capture_allowed() {
            return Err(CAPTURE_PERMISSION.into());
        }
        let number = window.number.ok_or("couldn't find the window in front among the windows on screen")?;
        let bmp = ffi::capture_window(number, cg_rect(region)).ok_or("macOS returned no picture of the window")?;
        to_bgra(&bmp)
    }

    pub fn running_app(&self, name: &str) -> Result<Option<RunningApp>, String> {
        let (_, pid_key, owner_key, layer_key, _, _) = ffi::keys();
        let want = name.to_lowercase();
        Ok(ffi::window_list().iter().find_map(|w| {
            let layer = w.get(layer_key)?.number()?;
            let owner = w.get(owner_key)?.string()?;
            let pid = w.get(pid_key)?.number()? as u32;
            (layer == 0.0 && owner.to_lowercase() == want && pid != std::process::id())
                .then_some(RunningApp { label: owner, pid })
        }))
    }

    /// The name of every app with a window, front to back.
    pub fn open_apps(&self) -> Vec<String> {
        let (_, pid_key, owner_key, layer_key, _, _) = ffi::keys();
        ffi::window_list()
            .iter()
            .filter_map(|w| {
                let layer = w.get(layer_key)?.number()?;
                let owner = w.get(owner_key)?.string()?;
                let pid = w.get(pid_key)?.number()? as u32;
                (layer == 0.0 && pid != std::process::id()).then_some(owner)
            })
            .collect()
    }

    pub fn activate(&self, app: &RunningApp) -> Result<(), String> {
        self.ready()?;
        let el = Ax::application(app.pid as i32).ok_or("couldn't reach the app")?;
        let yes = ffi::cf_true().ok_or("out of memory")?;
        let err = el.set("AXFrontmost", &yes);
        if err != ffi::AX_SUCCESS {
            return Err(ax_error(err));
        }
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            if self.front_pid().ok() == Some(app.pid) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(format!("{} didn't come to the front.", app.label))
    }

    pub fn find_installed(&self, name: &str) -> Result<Option<Installed>, String> {
        let home = std::env::var("HOME").unwrap_or_default();
        let found = find_app_bundle(name, &app_dirs(&home), |dir| {
            std::fs::read_dir(dir)
                .map(|rd| {
                    rd.filter_map(|e| e.ok()).take(2000).filter_map(|e| e.file_name().into_string().ok()).collect()
                })
                .unwrap_or_default()
        });
        if let Some(app) = &found
            && (crate::policy::is_shell_program(&app.label) || crate::policy::is_shell_name(&app.label))
        {
            return Err(format!("likh doesn't open {}: it runs commands", app.label));
        }
        Ok(found)
    }

    pub fn launch(&self, app: &Installed) -> Result<(), String> {
        ffi::open_path(&app.path).map_err(|e| format!("macOS couldn't open {} (error {e})", app.label))
    }

    pub fn open_url(&self, url: &str) -> Result<(), String> {
        ffi::open_url(url).map_err(|e| format!("macOS couldn't open the link (error {e})"))
    }
}

fn app_dirs(home: &str) -> Vec<String> {
    let mut dirs: Vec<String> =
        ["/Applications", "/Applications/Utilities", "/System/Applications", "/System/Applications/Utilities"]
            .iter()
            .map(|s| s.to_string())
            .collect();
    if !home.is_empty() {
        dirs.push(format!("{home}/Applications"));
    }
    dirs
}

/// `<name>.app` in the usual folders, any case. Never a path the model chose.
fn find_app_bundle(name: &str, dirs: &[String], list: impl Fn(&str) -> Vec<String>) -> Option<Installed> {
    let lower = name.to_lowercase();
    let want = if lower.ends_with(".app") { lower } else { format!("{lower}.app") };
    dirs.iter().find_map(|dir| {
        list(dir).into_iter().find(|entry| entry.to_lowercase() == want).map(|entry| Installed {
            label: entry.trim_end_matches(".app").to_string(),
            path: format!("{dir}/{entry}"),
        })
    })
}

/// Presses the modifiers in order, or lets go of them in reverse. Real presses,
/// not only flags on the event: macOS otherwise still counts Cmd as held after
/// Cmd+A, and games only see keys that go down.
fn modifiers(mods: &[Mod], down: bool) -> bool {
    let press = |n: usize| {
        let held = if down { n + 1 } else { n };
        ffi::post_key(mod_key(mods[n]), down, flags(&mods[..held]), None)
    };
    if down { (0..mods.len()).all(press) } else { (0..mods.len()).rev().fold(true, |ok, n| press(n) & ok) }
}

/// Runs `act` with the modifiers held, and always lets go of them.
fn holding(mods: &[Mod], act: impl FnOnce(u64) -> bool) -> bool {
    let done = modifiers(mods, true) && act(flags(mods));
    modifiers(mods, false) & done
}

fn mod_key(m: Mod) -> u16 {
    match m {
        Mod::Meta => 55,
        Mod::Shift => 56,
        Mod::Alt => 58,
        Mod::Ctrl => 59,
    }
}

/// Down, dragged, up, and the button's number.
fn mouse(button: Button) -> (u32, u32, u32, u32) {
    match button {
        Button::Left => (ffi::MOUSE_LEFT_DOWN, ffi::MOUSE_LEFT_DRAGGED, ffi::MOUSE_LEFT_UP, 0),
        Button::Right => (ffi::MOUSE_RIGHT_DOWN, ffi::MOUSE_RIGHT_DRAGGED, ffi::MOUSE_RIGHT_UP, 1),
        Button::Middle => (ffi::MOUSE_OTHER_DOWN, ffi::MOUSE_OTHER_DRAGGED, ffi::MOUSE_OTHER_UP, 2),
    }
}

/// The app's frontmost window from macOS' own list (or the one with that
/// `number`), for an app that has none to show in Accessibility.
fn bare_window(app: Ax, pid: u32, number: Option<u32>) -> Option<Window> {
    let (number_key, pid_key, owner_key, layer_key, bounds_key, _) = ffi::keys();
    ffi::window_list().iter().find_map(|w| {
        let its = w.get(number_key)?.number()? as u32;
        let normal = w.get(layer_key)?.number()? == 0.0 && w.get(pid_key)?.number()? as u32 == pid;
        let b = w.get(bounds_key)?.rect_from_dict()?;
        // Smaller ones are tooltips and helpers.
        let sized = b.size.width >= 200.0 && b.size.height >= 150.0;
        let app_name = w.get(owner_key).and_then(|o| o.string()).unwrap_or_else(|| format!("app {pid}"));
        (normal && sized && number.is_none_or(|n| n == its)).then(|| Window {
            pid,
            title: app_name.clone(),
            app: app_name,
            rect: Rect::new(b.origin.x, b.origin.y, b.size.width, b.size.height),
            ax: app.clone(),
            number: Some(its),
            bare: true,
        })
    })
}

/// The CGWindowID of the on-screen window of `pid` that matches `rect`.
fn window_number(pid: u32, rect: &Rect) -> Option<u32> {
    let (number_key, pid_key, _, _, bounds_key, _) = ffi::keys();
    ffi::window_list().iter().find_map(|w| {
        let owner = w.get(pid_key)?.number()? as u32;
        let b = w.get(bounds_key)?.rect_from_dict()?;
        let r = Rect::new(b.origin.x, b.origin.y, b.size.width, b.size.height);
        (owner == pid && r.close_to(rect, 2.0)).then(|| w.get(number_key)?.number().map(|n| n as u32)).flatten()
    })
}

/// Quartz hands back BGRA (little-endian, alpha first) or RGBA; anything
/// else is refused rather than guessed.
fn to_bgra(bmp: &ffi::Bitmap) -> Result<Pixels, String> {
    if bmp.bits != 32 || bmp.w == 0 || bmp.h == 0 || bmp.row < bmp.w * 4 || bmp.bytes.len() < bmp.row * bmp.h {
        return Err("the picture came back in a format likh doesn't read".into());
    }
    let alpha = bmp.info & 0x1f;
    let order = bmp.info & 0x7000;
    let alpha_first = matches!(alpha, 2 | 4 | 6);
    let little = order == 0x2000;
    let mut out = Vec::with_capacity(bmp.w * bmp.h * 4);
    for row in bmp.bytes.chunks(bmp.row).take(bmp.h) {
        for px in row[..bmp.w * 4].as_chunks::<4>().0 {
            let bgra = match (little, alpha_first) {
                (true, true) => [px[0], px[1], px[2], 255],
                (false, true) => [px[3], px[2], px[1], 255],
                (false, false) => [px[2], px[1], px[0], 255],
                (true, false) => [px[1], px[2], px[3], 255],
            };
            out.extend_from_slice(&bgra);
        }
    }
    Pixels::new(bmp.w, bmp.h, out)
}

fn mac_key(key: Key) -> Option<u16> {
    Some(match key {
        Key::Enter => 36,
        Key::Tab => 48,
        Key::Space => 49,
        Key::Backspace => 51,
        Key::Escape => 53,
        Key::Delete => 117,
        Key::Home => 115,
        Key::End => 119,
        Key::PageUp => 116,
        Key::PageDown => 121,
        Key::Left => 123,
        Key::Right => 124,
        Key::Down => 125,
        Key::Up => 126,
        Key::Insert => 114,
        Key::F(n) => *[122u16, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90]
            .get(usize::from(n) - 1)?,
        Key::Char(c) => match c {
            'a' => 0,
            's' => 1,
            'd' => 2,
            'f' => 3,
            'h' => 4,
            'g' => 5,
            'z' => 6,
            'x' => 7,
            'c' => 8,
            'v' => 9,
            'b' => 11,
            'q' => 12,
            'w' => 13,
            'e' => 14,
            'r' => 15,
            'y' => 16,
            't' => 17,
            '1' => 18,
            '2' => 19,
            '3' => 20,
            '4' => 21,
            '6' => 22,
            '5' => 23,
            '=' => 24,
            '9' => 25,
            '7' => 26,
            '-' => 27,
            '8' => 28,
            '0' => 29,
            ']' => 30,
            'o' => 31,
            'u' => 32,
            '[' => 33,
            'i' => 34,
            'p' => 35,
            'l' => 37,
            'j' => 38,
            '\'' => 39,
            'k' => 40,
            ';' => 41,
            '\\' => 42,
            ',' => 43,
            '/' => 44,
            'n' => 45,
            'm' => 46,
            '.' => 47,
            '`' => 50,
            _ => return None,
        },
    })
}

#[cfg(test)]
mod tests;
