//! Every Win32 and shell call likh-desktop makes outside UI Automation, as
//! small safe functions. Nothing outside this file and `uia.rs` is `unsafe`.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    EnumDisplayMonitors, GetDC, GetMonitorInfoW, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow, ReleaseDC, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW,
    WTSSessionInfoEx,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetUserObjectInformationW, OpenInputDesktop, UOI_NAME,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetDpiForWindow,
    MDT_EFFECTIVE_DPI, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, LASTINPUTINFO, MOUSE_EVENT_FLAGS, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SHGetKnownFolderItem,
    SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetForegroundWindow, GetWindow, GetWindowLongW,
    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOWNORMAL,
    SetCursorPos, SetForegroundWindow, ShowWindow, WINDOW_EX_STYLE, WS_EX_TOOLWINDOW, WindowFromPoint,
};
use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR, w};

use crate::geometry::Rect;

/// Marks likh's own synthetic input (`dwExtraInfo`), "LIKH".
pub const INPUT_TAG: usize = 0x4C49_4B48;

pub fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

pub fn raw(h: HWND) -> isize {
    h.0 as isize
}

fn rect(r: &RECT) -> Rect {
    Rect::new(f64::from(r.left), f64::from(r.top), f64::from(r.right - r.left), f64::from(r.bottom - r.top))
}

/// COM on this thread, once. An existing apartment of either kind is fine.
pub fn com_init() {
    thread_local!(static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    DONE.with(|done| {
        if !done.get() {
            // SAFETY: plain per-thread initialisation; S_FALSE and
            // RPC_E_CHANGED_MODE both leave a usable apartment, and the
            // dedicated tool thread never uninitialises it.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            done.set(true);
        }
    });
}

/// Per-monitor DPI awareness for this thread while it lives, so every
/// coordinate (UIA, window rects, cursor) is physical pixels. Restores the
/// thread's previous awareness on drop; the process's setting is untouched.
pub struct DpiScope(DPI_AWARENESS_CONTEXT);

impl DpiScope {
    pub fn per_monitor() -> DpiScope {
        // SAFETY: thread-scoped setting; the old value is restored on drop.
        DpiScope(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for DpiScope {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: restoring the context SetThreadDpiAwarenessContext returned.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

pub fn foreground() -> Option<HWND> {
    // SAFETY: plain queries on window handles.
    unsafe {
        let h = GetForegroundWindow();
        if h.0.is_null() {
            return None;
        }
        let root = GetAncestor(h, GA_ROOT);
        Some(if root.0.is_null() { h } else { root })
    }
}

pub fn pid(h: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: writes one u32.
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

pub fn title(h: HWND) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: the buffer's length bounds the write.
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..usize::try_from(n).unwrap_or(0).min(buf.len())])
}

/// The visible frame (without the invisible resize borders), physical px.
pub fn frame(h: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: writes one RECT of the size given.
    let ok = unsafe {
        DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, (&mut r as *mut RECT).cast(), size_of::<RECT>() as u32)
    }
    .is_ok();
    if ok { Some(rect(&r)) } else { outer(h) }
}

/// GetWindowRect: where PrintWindow's bitmap starts.
pub fn outer(h: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: writes one RECT.
    unsafe { GetWindowRect(h, &mut r) }.ok().map(|_| rect(&r))
}

pub fn visible(h: HWND) -> bool {
    // SAFETY: plain query.
    unsafe { IsWindowVisible(h).as_bool() }
}

fn cloaked(h: HWND) -> bool {
    let mut v = 0u32;
    // SAFETY: writes one u32.
    let ok = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut v as *mut u32).cast(), 4) }.is_ok();
    ok && v != 0
}

/// Full path of the process's program, if Windows tells us.
pub fn process_path(pid: u32) -> Option<String> {
    // SAFETY: the handle is closed before returning; the buffer's length
    // is passed in and updated to what was written.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(process);
        ok.then(|| String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]))
    }
}

/// When the process started (FILETIME ticks): with the pid it names one
/// process, so a recycled pid or window handle can't pass for the old one.
pub fn process_started(pid: u32) -> u64 {
    // SAFETY: as process_path; GetProcessTimes writes four FILETIMEs.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return 0;
        };
        let (mut c, mut e, mut k, mut u) =
            (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let ok = GetProcessTimes(process, &mut c, &mut e, &mut k, &mut u).is_ok();
        let _ = CloseHandle(process);
        if ok { (u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime) } else { 0 }
    }
}

pub struct Monitor {
    pub id: u32,
    pub rect: Rect,
    pub scale: f64,
    pub primary: bool,
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(m: HMONITOR, _dc: HDC, _clip: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: data is the &mut Vec<HMONITOR> passed below, alive for the
        // whole EnumDisplayMonitors call.
        let list = unsafe { &mut *(data.0 as *mut Vec<HMONITOR>) };
        list.push(m);
        BOOL(1)
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only pushes into `handles`, which outlives the call.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut handles as *mut Vec<HMONITOR> as isize)) };
    handles
        .into_iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            // SAFETY: info.cbSize is set; writes one MONITORINFO.
            if !unsafe { GetMonitorInfoW(m, &mut info) }.as_bool() {
                return None;
            }
            let (mut dx, mut dy) = (96u32, 96u32);
            // SAFETY: writes two u32s.
            let _ = unsafe { GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
            Some(Monitor {
                id: i as u32 + 1,
                rect: rect(&info.rcMonitor),
                scale: f64::from(dx.max(48)) / 96.0,
                primary: info.dwFlags & 1 == 1,
            })
        })
        .collect()
}

/// The top-level window at a physical point.
pub fn root_at(x: f64, y: f64) -> Option<HWND> {
    // SAFETY: plain queries.
    unsafe {
        let h = WindowFromPoint(POINT { x: x.round() as i32, y: y.round() as i32 });
        if h.0.is_null() {
            return None;
        }
        let root = GetAncestor(h, GA_ROOT);
        Some(if root.0.is_null() { h } else { root })
    }
}

/// Visible, unowned, non-tool, uncloaked top-level windows with a title, front to back.
pub fn app_windows() -> Vec<HWND> {
    unsafe extern "system" fn each(h: HWND, data: LPARAM) -> BOOL {
        // SAFETY: data is the &mut Vec<HWND> passed below.
        let list = unsafe { &mut *(data.0 as *mut Vec<HWND>) };
        list.push(h);
        BOOL(1)
    }
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: the callback only pushes into `all`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut all as *mut Vec<HWND> as isize)) };
    all.into_iter()
        .filter(|&h| {
            // SAFETY: plain queries on handles EnumWindows just gave us.
            let (owner, ex) =
                unsafe { (GetWindow(h, GW_OWNER), WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32)) };
            visible(h)
                && owner.map_or(true, |o| o.0.is_null())
                && !ex.contains(WS_EX_TOOLWINDOW)
                && !cloaked(h)
                && !title(h).is_empty()
        })
        .collect()
}

pub fn minimized(h: HWND) -> bool {
    // SAFETY: plain query.
    unsafe { IsIconic(h).as_bool() }
}

/// Restore if minimized, then ask for the foreground. Windows may refuse.
pub fn bring_forward(h: HWND) -> bool {
    // SAFETY: plain window calls on a live handle.
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        SetForegroundWindow(h).as_bool()
    }
}

/// The window's DPI over its monitor's: below 1 for a DPI-unaware app
/// that Windows stretches, whose PrintWindow bitmap is that much smaller.
pub fn render_ratio(h: HWND) -> f64 {
    // SAFETY: plain queries.
    unsafe {
        let window = GetDpiForWindow(h);
        let m = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let (mut dx, mut dy) = (0u32, 0u32);
        if window == 0 || GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_err() || dx == 0 {
            return 1.0;
        }
        f64::from(window) / f64::from(dx)
    }
}

/// The window's own pixels, top-down BGRA, `w` x `h` = its GetWindowRect.
/// PrintWindow asks the window to draw itself, so other windows on top of
/// it (and likh's overlay) are never in the picture.
pub fn print_window(h: HWND, w: usize, hgt: usize) -> Option<Vec<u8>> {
    if w == 0 || hgt == 0 || w > 16384 || hgt > 16384 {
        return None;
    }
    // SAFETY: a memory DC and a top-down 32-bit DIB of exactly w x h are
    // created, selected, drawn into, copied out and freed in order; the bits
    // pointer is valid while the DIB lives.
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(hgt as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let result = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) if !bits.is_null() => {
                let old = SelectObject(dc, HGDIOBJ(bmp.0));
                // PW_RENDERFULLCONTENT (2): DirectComposition and browser content too.
                let drawn = PrintWindow(h, dc, PRINT_WINDOW_FLAGS(2)).as_bool();
                let out = drawn.then(|| std::slice::from_raw_parts(bits as *const u8, w * hgt * 4).to_vec());
                SelectObject(dc, old);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                out
            }
            Ok(bmp) => {
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                None
            }
            Err(_) => None,
        };
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        result
    }
}

// ---- input ------------------------------------------------------------------

fn send(inputs: &[INPUT]) -> Result<(), String> {
    // SAFETY: a slice of fully initialised INPUTs and their size.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        Ok(())
    } else {
        Err("Windows blocked likh's input (the app may be running as administrator).".into())
    }
}

fn mouse(flags: MOUSE_EVENT_FLAGS, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: INPUT_TAG },
        },
    }
}

fn key(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: INPUT_TAG },
        },
    }
}

pub fn move_to(x: f64, y: f64) -> Result<(), String> {
    // SAFETY: plain call; the thread is per-monitor aware, so x, y are physical.
    unsafe { SetCursorPos(x.round() as i32, y.round() as i32) }
        .map_err(|e| format!("Windows didn't move the pointer: {e}"))
}

/// Presses or lets go of the keys held with the mouse.
fn held(mods: &[u16], down: bool) -> Result<(), String> {
    if mods.is_empty() {
        return Ok(());
    }
    let flags = if down { KEYBD_EVENT_FLAGS(0) } else { KEYEVENTF_KEYUP };
    send(&mods.iter().map(|&m| key(m, 0, flags)).collect::<Vec<_>>())
}

fn button_flags(button: crate::Button) -> (MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS) {
    match button {
        crate::Button::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        crate::Button::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        crate::Button::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    }
}

pub fn click(x: f64, y: f64, button: crate::Button, clicks: u32, mods: &[u16]) -> Result<(), String> {
    move_to(x, y)?;
    let (down, up) = button_flags(button);
    let inputs: Vec<INPUT> = (0..clicks).flat_map(|_| [mouse(down, 0), mouse(up, 0)]).collect();
    let clicked = held(mods, true).and_then(|()| send(&inputs));
    held(mods, false).and(clicked)
}

/// Steps between the press and the release, so apps that track the pointer
/// (drag and drop, sliders, selection) see it travel.
pub const DRAG_STEPS: u32 = 12;

/// Button down at `from`, glide to `to`, up. The button and the held keys
/// always come up, even when a move fails.
pub fn drag(from: (f64, f64), to: (f64, f64), button: crate::Button, mods: &[u16]) -> Result<(), String> {
    move_to(from.0, from.1)?;
    let (down, up) = button_flags(button);
    if let Err(e) = held(mods, true).and_then(|()| send(&[mouse(down, 0)])) {
        held(mods, false)?;
        return Err(e);
    }
    std::thread::sleep(Duration::from_millis(40));
    let mut moved = Ok(());
    for i in 1..=DRAG_STEPS {
        let t = f64::from(i) / f64::from(DRAG_STEPS);
        moved = move_to(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        if moved.is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    std::thread::sleep(Duration::from_millis(40));
    let up = send(&[mouse(up, 0)]).and(held(mods, false));
    moved.and(up)
}

pub fn wheel(x: f64, y: f64, clicks: i32, horizontal: bool) -> Result<(), String> {
    move_to(x, y)?;
    let flags = if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL };
    let inputs: Vec<INPUT> = (0..clicks.unsigned_abs()).map(|_| mouse(flags, clicks.signum() * 120)).collect();
    send(&inputs)
}

/// Each UTF-16 unit as a Unicode key press; newline and tab as the real keys.
pub fn type_text(text: &str) -> Result<(), String> {
    let mut inputs = Vec::new();
    for c in text.chars() {
        match c {
            '\n' => inputs.extend([key(0x0D, 0, KEYBD_EVENT_FLAGS(0)), key(0x0D, 0, KEYEVENTF_KEYUP)]),
            '\t' => inputs.extend([key(0x09, 0, KEYBD_EVENT_FLAGS(0)), key(0x09, 0, KEYEVENTF_KEYUP)]),
            _ => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    inputs
                        .extend([key(0, *unit, KEYEVENTF_UNICODE), key(0, *unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)]);
                }
            }
        }
    }
    for chunk in inputs.chunks(200) {
        send(chunk)?;
    }
    Ok(())
}

/// Modifiers down, the key down and up, modifiers up, as one batch.
pub fn chord(mods: &[u16], vk: u16, extended: bool) -> Result<(), String> {
    let ext = if extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    let mut inputs: Vec<INPUT> = mods.iter().map(|&m| key(m, 0, KEYBD_EVENT_FLAGS(0))).collect();
    inputs.push(key(vk, 0, ext));
    inputs.push(key(vk, 0, ext | KEYEVENTF_KEYUP));
    inputs.extend(mods.iter().rev().map(|&m| key(m, 0, KEYEVENTF_KEYUP)));
    send(&inputs)
}

/// The first or the second half of a chord.
pub fn half_chord(mods: &[u16], vk: u16, extended: bool, down: bool) -> Result<(), String> {
    let ext = if extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    if down {
        held(mods, true)?;
        return send(&[key(vk, 0, ext)]);
    }
    send(&[key(vk, 0, ext | KEYEVENTF_KEYUP)]).and(held(mods, false))
}

pub fn key_held(vk: i32) -> bool {
    // SAFETY: plain query.
    (unsafe { GetAsyncKeyState(vk) } as u16) & 0x8000 != 0
}

pub fn since_last_input() -> Option<Duration> {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: cbSize set; writes one LASTINPUTINFO. GetTickCount wraps at
    // 49 days, so the difference is taken wrapping.
    unsafe {
        if !GetLastInputInfo(&mut info).as_bool() {
            return None;
        }
        Some(Duration::from_millis(u64::from(GetTickCount().wrapping_sub(info.dwTime))))
    }
}

/// Windows says this session is locked. The lock screen doesn't always take
/// the input desktop (measured on Windows 11 26300: locked, and the input
/// desktop was still "Default"), so this is asked as well.
pub fn session_locked() -> bool {
    let mut buffer = PWSTR::null();
    let mut bytes = 0u32;
    // SAFETY: Windows allocates the answer and WTSFreeMemory releases it; it
    // is read as a WTSINFOEXW only when it is at least that large and says
    // level 1, the only level there is.
    unsafe {
        if WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut buffer, &mut bytes).is_err()
            || buffer.is_null()
        {
            return false;
        }
        let info = buffer.0.cast::<WTSINFOEXW>();
        let locked = bytes as usize >= size_of::<WTSINFOEXW>()
            && (*info).Level == 1
            && (*info).Data.WTSInfoExLevel1.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK;
        WTSFreeMemory(buffer.0.cast());
        locked
    }
}

/// The desktop that gets the keyboard and mouse isn't the person's own: the
/// sign-in screen or a UAC prompt is up. Windows keeps those on a desktop a
/// user's process can't open.
pub fn input_desktop_is_secure() -> bool {
    // SAFETY: the name buffer's size is passed in bytes, and the desktop
    // handle is closed before returning.
    unsafe {
        let Ok(desktop) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) else {
            return true;
        };
        let mut name = [0u16; 64];
        let read = GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size_of_val(&name) as u32,
            None,
        );
        let _ = CloseDesktop(desktop);
        let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
        read.is_err() || !String::from_utf16_lossy(&name[..len]).eq_ignore_ascii_case("Default")
    }
}

// ---- shell ------------------------------------------------------------------

/// Hand a link or a Start menu app to the shell, the way a click would.
pub fn shell_open(target: &str) -> Result<(), String> {
    let file = HSTRING::from(target);
    // SAFETY: both strings live through the call; no parameters, no verb
    // other than open.
    let result = unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(file.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL)
    };
    if result.0 as isize > 32 { Ok(()) } else { Err(format!("Windows couldn't open it (error {})", result.0 as isize)) }
}

pub struct StartApp {
    /// What the Start menu shows: "Microsoft Word".
    pub name: String,
    /// The shell's id for it: a program path or an app id.
    pub id: String,
}

fn display_name(item: &IShellItem, kind: windows::Win32::UI::Shell::SIGDN) -> Option<String> {
    // SAFETY: GetDisplayName returns a CoTaskMem string we copy and free.
    unsafe {
        let p = item.GetDisplayName(kind).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s
    }
}

/// Every app the Start menu lists (desktop programs and Store apps), at most `cap`.
pub fn start_apps(cap: usize) -> Result<Vec<StartApp>, String> {
    com_init();
    // SAFETY: COM calls on interfaces the shell returns; each item is
    // released when its Option drops.
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
            .map_err(|e| format!("couldn't read the Start menu: {e}"))?;
        let items: IEnumShellItems =
            folder.BindToHandler(None, &BHID_EnumItems).map_err(|e| format!("couldn't list the Start menu: {e}"))?;
        let mut out = Vec::new();
        while out.len() < cap {
            let mut slot = [None];
            let mut fetched = 0u32;
            if items.Next(&mut slot, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            if let [Some(item)] = &slot
                && let (Some(name), Some(id)) =
                    (display_name(item, SIGDN_NORMALDISPLAY), display_name(item, SIGDN_DESKTOPABSOLUTEPARSING))
            {
                out.push(StartApp { name, id });
            }
        }
        Ok(out)
    }
}
