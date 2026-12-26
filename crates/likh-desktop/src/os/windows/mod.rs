//! Windows: UI Automation for reading and pressing, SendInput as the
//! fallback, PrintWindow for the window's own pixels, the Start menu's app
//! list to open apps. Every coordinate is physical pixels: the tool thread
//! is per-monitor DPI aware while a call runs (`thread_scope`).

mod uia;
mod win32;

use std::cell::OnceCell;
use std::time::{Duration, Instant};

use super::Walk;
use crate::geometry::{Display, Rect};
use crate::image::Pixels;
use crate::policy::{self, Combo, Key, Mod};
use crate::targets::{self, Snapshot};
use crate::{Button, ScrollDir};
use uia::{El, Props, Uia};

pub struct Scope(#[allow(dead_code)] win32::DpiScope);

#[derive(Clone)]
pub struct Element(El);

#[derive(Clone)]
pub struct Window {
    pub pid: u32,
    pub app: String,
    pub title: String,
    pub rect: Rect,
    hwnd: isize,
    started: u64,
}

pub struct RunningApp {
    pub label: String,
    hwnd: isize,
}

pub struct Installed {
    pub label: String,
    id: String,
}

#[derive(Default)]
pub struct Os {
    uia: OnceCell<Uia>,
}

fn role_of(p: &Props) -> &'static str {
    match p.control_type {
        uia::BUTTON | uia::SPLITBUTTON => "button",
        uia::CHECKBOX => "checkbox",
        uia::COMBOBOX => "combobox",
        uia::EDIT => "textfield",
        uia::HYPERLINK => "link",
        uia::LISTITEM => "listitem",
        uia::MENUITEM => "menuitem",
        uia::RADIO => "radio",
        uia::SLIDER => "slider",
        uia::SPINNER => "spinner",
        uia::TABITEM => "tab",
        uia::TREEITEM => "treeitem",
        uia::DATAITEM => "cell",
        uia::DOCUMENT if p.editable_value => "textarea",
        uia::DOCUMENT => "document",
        uia::TEXT => "text",
        uia::IMAGE => "image",
        uia::HEADERITEM => "heading",
        _ => "other",
    }
}

fn snap(p: &Props) -> Snapshot {
    Snapshot {
        role: role_of(p),
        name: targets::clip(&p.name, targets::NAME_LIMIT),
        native_id: p.automation_id.clone(),
        rect: p.rect,
        enabled: p.enabled,
        focused: p.focused,
        secure: p.password,
        pid: p.pid,
        state: p.state,
    }
}

fn file_stem(path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let lower = name.to_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

fn vk(key: Key) -> Option<(u16, bool)> {
    Some(match key {
        Key::Enter => (0x0D, false),
        Key::Tab => (0x09, false),
        Key::Escape => (0x1B, false),
        Key::Space => (0x20, false),
        Key::Backspace => (0x08, false),
        Key::Delete => (0x2E, true),
        Key::Insert => (0x2D, true),
        Key::Home => (0x24, true),
        Key::End => (0x23, true),
        Key::PageUp => (0x21, true),
        Key::PageDown => (0x22, true),
        Key::Left => (0x25, true),
        Key::Up => (0x26, true),
        Key::Right => (0x27, true),
        Key::Down => (0x28, true),
        Key::F(n) => (0x6F + u16::from(n), false),
        Key::Char(c) if c.is_ascii_lowercase() => (c.to_ascii_uppercase() as u16, false),
        Key::Char(c) if c.is_ascii_digit() => (c as u16, false),
        Key::Char(c) => (
            match c {
                ';' => 0xBA,
                '=' => 0xBB,
                ',' => 0xBC,
                '-' => 0xBD,
                '.' => 0xBE,
                '/' => 0xBF,
                '`' => 0xC0,
                '[' => 0xDB,
                '\\' => 0xDC,
                ']' => 0xDD,
                '\'' => 0xDE,
                _ => return None,
            },
            false,
        ),
    })
}

/// The lock screen, the sign-in screen or a UAC prompt has the keyboard.
pub fn screen_locked() -> bool {
    win32::session_locked() || win32::input_desktop_is_secure()
}

/// Windows has no permission for pictures of windows.
pub fn pictures_allowed() -> bool {
    true
}

pub fn ask_for_pictures() {}

fn modifiers(mods: &[Mod]) -> Vec<u16> {
    mods.iter()
        .map(|m| match m {
            Mod::Ctrl => 0x11,
            Mod::Alt => 0x12,
            Mod::Shift => 0x10,
            Mod::Meta => 0x5B,
        })
        .collect()
}

impl Os {
    pub fn new() -> Os {
        Os::default()
    }

    pub fn thread_scope(&self) -> Scope {
        Scope(win32::DpiScope::per_monitor())
    }

    fn uia(&self) -> Result<&Uia, String> {
        if let Some(u) = self.uia.get() {
            return Ok(u);
        }
        let u = Uia::new()?;
        Ok(self.uia.get_or_init(|| u))
    }

    pub fn displays(&self) -> Result<Vec<Display>, String> {
        let monitors = win32::monitors();
        if monitors.is_empty() {
            return Err("Windows reported no displays".into());
        }
        Ok(monitors
            .into_iter()
            .map(|m| Display {
                id: m.id,
                native: m.rect,
                scale: m.scale,
                native_per_logical: m.scale,
                primary: m.primary,
            })
            .collect())
    }

    fn window(&self, hwnd: isize) -> Result<Window, String> {
        let h = win32::hwnd(hwnd);
        let pid = win32::pid(h);
        if pid == 0 {
            return Err("The window in front is gone.".into());
        }
        let rect = win32::frame(h).filter(|r| !r.is_empty()).ok_or("The window in front has no size.")?;
        let app = win32::process_path(pid)
            .map(|p| file_stem(&p))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("app {pid}"));
        Ok(Window { pid, app, title: win32::title(h), rect, hwnd, started: win32::process_started(pid) })
    }

    /// A window by handle, for tests that bind to their own fixture.
    #[cfg(test)]
    pub fn window_for_test(&self, hwnd: isize) -> Result<Window, String> {
        self.window(hwnd)
    }

    pub fn foreground(&self) -> Result<Window, String> {
        let h = win32::foreground().ok_or("No window is in front.")?;
        self.window(win32::raw(h))
    }

    pub fn same_window(&self, a: &Window, b: &Window) -> bool {
        a.hwnd == b.hwnd && a.pid == b.pid && a.started == b.started
    }

    /// The same window read again: None when it's closed or minimized.
    pub fn refresh(&self, window: &Window) -> Option<Window> {
        if win32::minimized(win32::hwnd(window.hwnd)) {
            return None;
        }
        self.window(window.hwnd).ok().filter(|now| self.same_window(now, window))
    }

    /// The front-most window of a running app, wherever it is in the stack.
    pub fn window_of(&self, name: &str) -> Result<Option<Window>, String> {
        let Some(app) = self.running_app(name)? else { return Ok(None) };
        if win32::minimized(win32::hwnd(app.hwnd)) {
            return Err(format!("{} is minimized. desktop_open brings it back.", targets::clip(&app.label, 60)));
        }
        self.window(app.hwnd).map(Some)
    }

    pub fn controls(&self, window: &Window, include_context: bool, budget: usize) -> Result<Walk<Element>, String> {
        let uia = self.uia()?;
        let root = uia.element_of_window(win32::hwnd(window.hwnd))?;
        let (found, truncated) = uia.walk(&root, include_context, budget)?;
        let items = found
            .into_iter()
            .filter(|(_, p)| !p.offscreen)
            .map(|(e, p)| (Element(e), snap(&p)))
            .filter(|(_, s)| {
                targets::INTERACTIVE.contains(&s.role) || (include_context && targets::CONTEXT.contains(&s.role))
            })
            .collect();
        Ok(Walk { items, truncated })
    }

    pub fn snapshot(&self, e: &Element) -> Option<Snapshot> {
        self.uia().ok()?.read(&e.0).map(|p| snap(&p))
    }

    pub fn value(&self, e: &Element) -> Option<String> {
        e.0.value()
    }

    pub fn focused(&self) -> Result<Option<(Element, Snapshot)>, String> {
        let uia = self.uia()?;
        Ok(uia.focused()?.and_then(|e| uia.read(&e).map(|p| (Element(e), snap(&p)))))
    }

    pub fn can_press(&self, e: &Element) -> bool {
        match self.snapshot(e) {
            Some(s) if targets::is_text_input(s.role) => true,
            Some(_) => e.0.can_invoke(),
            None => false,
        }
    }

    pub fn press(&self, e: &Element) -> Result<Option<&'static str>, String> {
        let s = self.snapshot(e).ok_or("the control is gone")?;
        if targets::is_text_input(s.role) {
            e.0.set_focus()?;
            return Ok(Some("UI Automation focus"));
        }
        e.0.invoke()
    }

    pub fn set_value(&self, e: &Element, text: &str) -> Result<bool, String> {
        e.0.set_value(text)
    }

    pub fn focus(&self, e: &Element) -> Result<(), String> {
        e.0.set_focus()
    }

    pub fn scroll(&self, e: &Element, dir: ScrollDir, amount: u32) -> Result<bool, String> {
        let Some(pattern) = self.uia()?.scrollable_ancestor(&e.0, 6) else {
            return Ok(false);
        };
        let (back, horizontal) = match dir {
            ScrollDir::Up => (true, false),
            ScrollDir::Down => (false, false),
            ScrollDir::Left => (true, true),
            ScrollDir::Right => (false, true),
        };
        uia::scroll_by(&pattern, back, horizontal, amount)?;
        Ok(true)
    }

    pub fn pid_at(&self, x: f64, y: f64) -> Option<u32> {
        win32::root_at(x, y).map(win32::pid).filter(|&p| p != 0)
    }

    pub fn click(&self, x: f64, y: f64, button: Button, clicks: u32, held: &[Mod]) -> Result<(), String> {
        win32::click(x, y, button, clicks, &modifiers(held))
    }

    pub fn drag(&self, from: (f64, f64), to: (f64, f64), button: Button, held: &[Mod]) -> Result<(), String> {
        win32::drag(from, to, button, &modifiers(held))
    }

    pub fn move_to(&self, x: f64, y: f64) -> Result<(), String> {
        win32::move_to(x, y)
    }

    /// Windows apps draw their own menus, so there's no common way in.
    pub fn menu(&self, _window: &Window, _names: &[String]) -> Result<(), String> {
        Err("Menu paths work on a Mac only. Click the menu by its name, then the item.".into())
    }

    /// Windows apps build their tree when it's first read; nothing to do ahead.
    pub fn warm(&self) {}

    pub fn rest(&self) {}

    /// Brings the first window that isn't likh's to the front.
    pub fn step_aside(&self) -> Result<(), String> {
        let own = std::process::id();
        let next = win32::app_windows()
            .into_iter()
            .find(|&h| win32::pid(h) != own && !win32::minimized(h))
            .ok_or("No other app has a window open.")?;
        self.activate(&RunningApp { label: win32::title(next), hwnd: win32::raw(next) })
    }

    /// Ok(None) when the control doesn't open and close.
    pub fn set_expanded(&self, e: &Element, open: bool) -> Result<Option<&'static str>, String> {
        e.0.set_expanded(open)
    }

    /// Ok(None) when the control has no writable range value.
    pub fn set_number(&self, e: &Element, n: f64) -> Result<Option<&'static str>, String> {
        e.0.set_number(n)
    }

    pub fn wheel(&self, x: f64, y: f64, dir: ScrollDir, amount: u32) -> Result<(), String> {
        let n = amount as i32;
        match dir {
            ScrollDir::Up => win32::wheel(x, y, n, false),
            ScrollDir::Down => win32::wheel(x, y, -n, false),
            ScrollDir::Left => win32::wheel(x, y, -n, true),
            ScrollDir::Right => win32::wheel(x, y, n, true),
        }
    }

    pub fn type_text(&self, text: &str) -> Result<(), String> {
        win32::type_text(text)
    }

    pub fn press_combo(&self, combo: &Combo) -> Result<(), String> {
        let (key, extended) = vk(combo.key).ok_or("that key has no Windows key code")?;
        win32::chord(&modifiers(&combo.mods), key, extended)
    }

    /// One half of a key press, for a key that's held.
    pub fn key_down(&self, combo: &Combo, down: bool) -> Result<(), String> {
        let (key, extended) = vk(combo.key).ok_or("that key has no Windows key code")?;
        win32::half_chord(&modifiers(&combo.mods), key, extended, down)
    }

    pub fn modifiers_down(&self) -> bool {
        [0x10, 0x11, 0x12, 0x5B, 0x5C].into_iter().any(win32::key_held)
    }

    pub fn since_last_input(&self) -> Option<Duration> {
        win32::since_last_input()
    }

    /// Windows has no system-wide "secure input" switch; the focused
    /// password field check covers it.
    pub fn secure_input_on(&self) -> bool {
        false
    }

    pub fn capture(&self, window: &Window, region: &Rect) -> Result<Pixels, String> {
        let h = win32::hwnd(window.hwnd);
        let outer = win32::outer(h).ok_or("The window in front is gone.")?;
        let (w, hgt) = (outer.w.round() as usize, outer.h.round() as usize);
        let bgra = win32::print_window(h, w, hgt).ok_or("The window didn't draw itself for the picture.")?;
        let full = Pixels::new(w, hgt, bgra)?;
        let ratio = win32::render_ratio(h);
        crop(&full, &outer, region, ratio)
    }

    pub fn running_app(&self, name: &str) -> Result<Option<RunningApp>, String> {
        let want = name.to_lowercase();
        let compact = want.replace(' ', "");
        let own = std::process::id();
        for h in win32::app_windows() {
            let pid = win32::pid(h);
            if pid == own || pid == 0 {
                continue;
            }
            let stem = win32::process_path(pid).map(|p| file_stem(&p)).unwrap_or_default();
            let title = win32::title(h);
            let lower = title.to_lowercase();
            let hit = stem.replace(' ', "") == compact
                || lower == want
                || lower.ends_with(&format!(" - {want}"))
                || lower.ends_with(&format!(" — {want}"));
            if hit {
                if policy::is_shell_program(&stem) {
                    return Err(format!("likh doesn't open {title}: it runs commands"));
                }
                return Ok(Some(RunningApp { label: title, hwnd: win32::raw(h) }));
            }
        }
        Ok(None)
    }

    /// The program name of every app with a window, front to back.
    pub fn open_apps(&self) -> Vec<String> {
        let own = std::process::id();
        win32::app_windows()
            .into_iter()
            .map(win32::pid)
            .filter(|&pid| pid != own && pid != 0)
            .filter_map(|pid| win32::process_path(pid).map(|p| file_stem(&p)))
            .collect()
    }

    pub fn activate(&self, app: &RunningApp) -> Result<(), String> {
        let h = win32::hwnd(app.hwnd);
        let came = |deadline: Instant| {
            while Instant::now() < deadline {
                if win32::foreground().map(win32::raw) == Some(app.hwnd) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            false
        };
        win32::bring_forward(h);
        if came(Instant::now() + Duration::from_millis(700)) {
            return Ok(());
        }
        // Windows often refuses SetForegroundWindow from a background app;
        // UI Automation's focus request is allowed to bring a window forward.
        let _ = self.uia()?.element_of_window(h).and_then(|e| e.set_focus());
        if came(Instant::now() + Duration::from_millis(800)) {
            return Ok(());
        }
        Err(format!("Windows didn't let likh bring {} to the front. Click it to switch.", app.label))
    }

    pub fn find_installed(&self, name: &str) -> Result<Option<Installed>, String> {
        let want = name.to_lowercase();
        let apps = win32::start_apps(3000)?;
        let found = apps
            .iter()
            .find(|a| a.name.to_lowercase() == want)
            .or_else(|| apps.iter().find(|a| file_stem(&a.id) == want.replace(' ', "")));
        let Some(app) = found else { return Ok(None) };
        if policy::is_shell_name(&app.name)
            || policy::is_shell_program(&file_stem(&app.id))
            || policy::is_script_path(&app.id)
        {
            return Err(format!("likh doesn't open {}: it runs commands", app.name));
        }
        Ok(Some(Installed { label: app.name.clone(), id: app.id.clone() }))
    }

    pub fn launch(&self, app: &Installed) -> Result<(), String> {
        win32::shell_open(&format!("shell:AppsFolder\\{}", app.id))
    }

    pub fn open_url(&self, url: &str) -> Result<(), String> {
        win32::shell_open(url)
    }
}

/// The part of a PrintWindow bitmap (which starts at `outer`'s corner and
/// is drawn at `ratio` of physical size) that shows `region`.
fn crop(full: &Pixels, outer: &Rect, region: &Rect, ratio: f64) -> Result<Pixels, String> {
    let x0 = (((region.x - outer.x) * ratio).floor().max(0.0) as usize).min(full.w);
    let y0 = (((region.y - outer.y) * ratio).floor().max(0.0) as usize).min(full.h);
    let x1 = ((((region.x + region.w) - outer.x) * ratio).ceil().max(0.0) as usize).min(full.w);
    let y1 = ((((region.y + region.h) - outer.y) * ratio).ceil().max(0.0) as usize).min(full.h);
    if x1 <= x0 || y1 <= y0 {
        return Err("That area isn't inside the window.".into());
    }
    let (w, h) = (x1 - x0, y1 - y0);
    let mut out = Vec::with_capacity(w * h * 4);
    let mut lit = false;
    for row in y0..y1 {
        let line = &full.bgra[(row * full.w + x0) * 4..(row * full.w + x1) * 4];
        let (pixels, _) = line.as_chunks::<4>();
        lit |= pixels.iter().any(|p| p[0] | p[1] | p[2] != 0);
        out.extend(pixels.iter().flat_map(|p| [p[0], p[1], p[2], 255]));
    }
    if !lit {
        // PrintWindow gives an all-black bitmap when an app can't draw for
        // it. Say so instead of handing the model a black picture.
        return Err("The window drew nothing for the picture.".into());
    }
    Pixels::new(w, h, out)
}

#[cfg(test)]
mod bench;
#[cfg(test)]
mod fixture;
#[cfg(test)]
mod tests;
