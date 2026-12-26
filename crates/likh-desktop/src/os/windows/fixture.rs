//! A test-only window likh-desktop can read and press without touching the
//! person's apps: owned by a separate test process, on its own thread, nearly
//! transparent (alpha 1 of 255), click-through, never activated, not on the
//! taskbar. It holds a button, a checkbox, a plain field, a password field, a
//! slider and a tree with one folder.
#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, HBRUSH};
use windows::Win32::UI::Controls::{
    ICC_BAR_CLASSES, ICC_TREEVIEW_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, TVI_LAST, TVI_ROOT, TVIF_TEXT,
    TVINSERTSTRUCTW, TVINSERTSTRUCTW_0, TVITEMW, TVM_INSERTITEMW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

pub const BUTTON_ID: usize = 11;
pub const FIELD_ID: usize = 12;
pub const PASSWORD_ID: usize = 13;
pub const CHECKBOX_ID: usize = 14;
pub const SLIDER_ID: usize = 15;
pub const TREE_ID: usize = 16;
/// NativeWindow background, as BGR bytes in a capture.
pub const BACKGROUND_BGR: [u8; 3] = [90, 160, 30];
pub const ORIGIN: (i32, i32) = (40, 40);
pub const SIZE: (i32, i32) = (360, 200);

static ACTIVATED: AtomicBool = AtomicBool::new(false);
static CLICKED: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
/// How the button answers a press, for the settling tests and the benchmark:
/// it renames itself this many ms later (0: at once, `NEVER`: not at all).
static LAG: AtomicU32 = AtomicU32::new(0);
/// Show "Loading" at once, before the late name.
static LOADING: AtomicBool = AtomicBool::new(false);
const NEVER: u32 = u32::MAX;
/// Asks the window's own thread to add this many small buttons.
const FILL: u32 = WM_APP + 1;

pub struct NativeWindow {
    pub hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // A Win32 push button takes focus inside its own thread when it gets
    // BM_CLICK, so a hidden window like this one still sees WM_ACTIVATE and
    // WM_SETFOCUS while the person's app stays in front. What matters is
    // whether this window ever became the foreground window.
    if matches!(msg, WM_ACTIVATE | WM_SETFOCUS | WM_ACTIVATEAPP | WM_NCACTIVATE) {
        // SAFETY: plain query, no handles kept.
        let front = unsafe { GetForegroundWindow() };
        if front == h {
            ACTIVATED.store(true, Ordering::SeqCst);
        }
    }
    if msg == WM_COMMAND && (wp.0 & 0xFFFF) == BUTTON_ID && ((wp.0 >> 16) & 0xFFFF) as u32 == BN_CLICKED {
        CLICKED.store(true, Ordering::SeqCst);
        let lag = LAG.load(Ordering::SeqCst);
        // SAFETY: lp is the button's handle, sent with its notification; the
        // timer belongs to this window and is killed when it fires.
        unsafe {
            if lag == 0 {
                let _ = SetWindowTextW(HWND(lp.0 as *mut _), w!("Details visible"));
            } else if lag != NEVER {
                if LOADING.load(Ordering::SeqCst) {
                    let _ = SetWindowTextW(HWND(lp.0 as *mut _), w!("Loading"));
                }
                SetTimer(Some(h), 1, lag, None);
            }
        }
        return LRESULT(0);
    }
    if msg == WM_TIMER {
        // SAFETY: this window's own timer and its own child.
        unsafe {
            let _ = KillTimer(Some(h), 1);
            if let Ok(button) = GetDlgItem(Some(h), BUTTON_ID as i32) {
                let _ = SetWindowTextW(button, w!("Details visible"));
            }
        }
        return LRESULT(0);
    }
    if msg == FILL {
        for n in 0..wp.0 {
            let name: Vec<u16> = format!("Row {n}").encode_utf16().chain([0]).collect();
            // SAFETY: children of this window, made on its own thread; the name outlives the call.
            unsafe {
                let _ = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("BUTTON"),
                    PCWSTR(name.as_ptr()),
                    WS_CHILD | WS_VISIBLE,
                    (n % 40) as i32 * 9,
                    (n / 40) as i32 * 5,
                    8,
                    4,
                    Some(h),
                    None,
                    None,
                    None,
                );
            }
        }
        return LRESULT(0);
    }
    // SAFETY: default handling for everything else.
    unsafe { DefWindowProcW(h, msg, wp, lp) }
}

impl NativeWindow {
    pub fn start() -> NativeWindow {
        CLICKED.store(false, Ordering::SeqCst);
        STOP.store(false, Ordering::SeqCst);
        LAG.store(0, Ordering::SeqCst);
        LOADING.store(false, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            // SAFETY: the window, its class and children live on this thread
            // and are destroyed here before it ends; the message loop runs
            // until STOP.
            unsafe {
                let class = WNDCLASSW {
                    lpfnWndProc: Some(proc),
                    lpszClassName: w!("LikhDesktopFixture"),
                    hbrBackground: HBRUSH(CreateSolidBrush(COLORREF(0x005A_A01E)).0),
                    ..Default::default()
                };
                RegisterClassW(&class);
                let common = INITCOMMONCONTROLSEX {
                    dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                    dwICC: ICC_BAR_CLASSES | ICC_TREEVIEW_CLASSES,
                };
                let _ = InitCommonControlsEx(&common);
                let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
                let Ok(main) = CreateWindowExW(
                    ex,
                    w!("LikhDesktopFixture"),
                    w!("likh desktop fixture"),
                    WS_POPUP,
                    ORIGIN.0,
                    ORIGIN.1,
                    SIZE.0,
                    SIZE.1,
                    None,
                    None,
                    None,
                    None,
                ) else {
                    let _ = tx.send(0isize);
                    return;
                };
                let child = |class: PCWSTR, text: PCWSTR, style: WINDOW_STYLE, x: i32, y: i32, id: usize| {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        class,
                        text,
                        WS_CHILD | WS_VISIBLE | style,
                        x,
                        y,
                        140,
                        28,
                        Some(main),
                        Some(HMENU(id as *mut _)),
                        None,
                        None,
                    )
                };
                let _ = child(w!("BUTTON"), w!("Show details"), WINDOW_STYLE(0), 20, 20, BUTTON_ID);
                let _ = child(
                    w!("BUTTON"),
                    w!("Remember me"),
                    WINDOW_STYLE(0x3 /* BS_AUTOCHECKBOX */),
                    190,
                    20,
                    CHECKBOX_ID,
                );
                let _ = child(w!("EDIT"), w!("hello"), WS_BORDER, 20, 70, FIELD_ID);
                let _ = child(
                    w!("EDIT"),
                    w!("hunter2"),
                    WS_BORDER | WINDOW_STYLE(0x20 /* ES_PASSWORD */),
                    20,
                    120,
                    PASSWORD_ID,
                );
                let _ = child(w!("msctls_trackbar32"), w!(""), WINDOW_STYLE(0), 190, 70, SLIDER_ID);
                // A tree with one folder, "Inbox", holding "Drafts".
                if let Ok(tree) = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("SysTreeView32"),
                    w!(""),
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(0x1 | 0x2 | 0x4 /* buttons, lines, lines at root */),
                    190,
                    110,
                    140,
                    80,
                    Some(main),
                    Some(HMENU(TREE_ID as *mut _)),
                    None,
                    None,
                ) {
                    let insert = |parent, text: PCWSTR| {
                        let item = TVINSERTSTRUCTW {
                            hParent: parent,
                            hInsertAfter: TVI_LAST,
                            Anonymous: TVINSERTSTRUCTW_0 {
                                item: TVITEMW {
                                    mask: TVIF_TEXT,
                                    pszText: windows::core::PWSTR(text.0.cast_mut()),
                                    ..Default::default()
                                },
                            },
                        };
                        let added = SendMessageW(tree, TVM_INSERTITEMW, None, Some(LPARAM(&raw const item as isize)));
                        windows::Win32::UI::Controls::HTREEITEM(added.0)
                    };
                    let inbox = insert(TVI_ROOT, w!("Inbox"));
                    let _ = insert(inbox, w!("Drafts"));
                }
                let _ = SetLayeredWindowAttributes(main, COLORREF(0), 1, LWA_ALPHA);
                let _ = ShowWindow(main, SW_SHOWNOACTIVATE);
                let _ = tx.send(main.0 as isize);
                let mut msg = MSG::default();
                while !STOP.load(Ordering::SeqCst) {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    // Wake as soon as a message comes, as a real app's loop
                    // does: UI Automation sends dozens per walk.
                    MsgWaitForMultipleObjectsEx(None, 5, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                }
                let _ = DestroyWindow(main);
            }
        });
        let hwnd = rx.recv_timeout(Duration::from_secs(5)).unwrap_or(0);
        assert_ne!(hwnd, 0, "fixture window");
        NativeWindow { hwnd, thread: Some(thread) }
    }

    pub fn clicked(&self) -> bool {
        CLICKED.load(Ordering::SeqCst)
    }

    /// `never`, or ms with an optional `loading`. Puts the button's first name back.
    fn answer_after(&self, how: &str) {
        let mut words = how.split(' ');
        let lag = words.next().unwrap_or_default();
        LAG.store(if lag == "never" { NEVER } else { lag.parse().expect("ms") }, Ordering::SeqCst);
        LOADING.store(words.next() == Some("loading"), Ordering::SeqCst);
        // SAFETY: a child of our own fixture window.
        unsafe {
            let button = GetDlgItem(Some(HWND(self.hwnd as *mut _)), BUTTON_ID as i32).expect("the button");
            SetWindowTextW(button, w!("Show details")).expect("rename");
        }
    }

    /// Rename a control, or the window itself (id 0).
    fn rename(&self, id: usize, name: &str) {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: our own fixture window or its child; the name outlives the call.
        unsafe {
            let window = HWND(self.hwnd as *mut _);
            let h = if id == 0 { window } else { GetDlgItem(Some(window), id as i32).expect("the control") };
            SetWindowTextW(h, PCWSTR(name.as_ptr())).expect("rename");
        }
    }

    fn fill(&self, count: usize) {
        // SAFETY: a message to our own fixture window.
        unsafe { SendMessageW(HWND(self.hwnd as *mut _), FILL, Some(WPARAM(count)), None) };
    }

    pub fn slider(&self) -> String {
        // SAFETY: a message to a child of our own fixture window.
        unsafe {
            let Ok(slider) = GetDlgItem(Some(HWND(self.hwnd as *mut _)), SLIDER_ID as i32) else {
                return String::new();
            };
            SendMessageW(slider, WM_USER /* TBM_GETPOS */, None, None).0.to_string()
        }
    }

    pub fn text(&self, id: usize) -> String {
        // SAFETY: reads a child of our own fixture window; the buffer bounds the write.
        unsafe {
            let Ok(child) = GetDlgItem(Some(HWND(self.hwnd as *mut _)), id as i32) else {
                return String::new();
            };
            let mut buf = [0u16; 256];
            let n = GetWindowTextW(child, &mut buf);
            String::from_utf16_lossy(&buf[..usize::try_from(n).unwrap_or(0)])
        }
    }
}

impl Drop for NativeWindow {
    fn drop(&mut self) {
        STOP.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// Keep the real self-process and password guards engaged. The child owns only
// its own transparent test controls and reports their contents over its pipe.
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Mutex;

struct Guest {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Guest {
    fn reply(&mut self) -> String {
        let mut line = String::new();
        loop {
            line.clear();
            if self.output.read_line(&mut line).unwrap_or(0) == 0 {
                return String::new();
            }
            if let Some((_, value)) = line.split_once("#fixture=") {
                return value.trim_end().to_owned();
            }
        }
    }
    fn ask(&mut self, request: &str) -> String {
        let Some(input) = self.child.stdin.as_mut() else { return String::new() };
        if writeln!(input, "{request}").is_err() || input.flush().is_err() {
            return String::new();
        }
        self.reply()
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        self.child.stdin.take();
        let _ = self.child.wait();
    }
}
pub struct Fixture {
    pub hwnd: isize,
    guest: Mutex<Guest>,
}

impl Fixture {
    pub fn start() -> Self {
        let exe = std::env::current_exe().expect("test executable");
        let mut child = Command::new(exe)
            .args(["--exact", "os::windows::fixture::fixture_process", "--ignored", "--nocapture", "--test-threads=1"])
            .env("LIKH_FIXTURE_CHILD", "yes")
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start fixture helper");
        let output = BufReader::new(child.stdout.take().expect("piped output"));
        let mut guest = Guest { child, output };
        let hwnd = guest.reply().parse::<isize>().expect("window handle");
        Self { hwnd, guest: Mutex::new(guest) }
    }
    pub fn activated(&self) -> bool {
        self.guest.lock().expect("child").ask("activated") == "true"
    }
    pub fn clicked(&self) -> bool {
        self.guest.lock().expect("child").ask("clicked") == "true"
    }
    pub fn text(&self, id: usize) -> String {
        self.guest.lock().expect("child").ask(&id.to_string())
    }
    /// The button renames itself this long after a press: `"150"`, `"150 loading"`, `"never"`.
    pub fn answer_after(&self, how: &str) {
        self.guest.lock().expect("child").ask(&format!("lag {how}"));
    }
    /// Give a control another name, or the window another title (id 0).
    pub fn rename(&self, id: usize, name: &str) {
        self.guest.lock().expect("child").ask(&format!("rename {id} {name}"));
    }
    /// More buttons, for a window as busy as a real one.
    pub fn fill(&self, count: usize) {
        self.guest.lock().expect("child").ask(&format!("fill {count}"));
    }
    /// The slider's position, as the slider itself reports it.
    pub fn slider(&self) -> String {
        self.guest.lock().expect("child").ask("slider")
    }
}

#[test]
#[ignore = "the test harness spawns this helper with a private stdin pipe"]
fn fixture_process() {
    if std::env::var("LIKH_FIXTURE_CHILD").as_deref() != Ok("yes") {
        return;
    }
    let window = NativeWindow::start();
    let mut out = std::io::stdout().lock();
    writeln!(out, "#fixture={}", window.hwnd).expect("handle");
    out.flush().expect("flush handle");
    for request in std::io::stdin().lock().lines().map_while(Result::ok) {
        let value = match request.as_str() {
            "clicked" => window.clicked().to_string(),
            "activated" => ACTIVATED.load(Ordering::SeqCst).to_string(),
            "slider" => window.slider(),
            r if r.starts_with("lag ") => {
                window.answer_after(&r[4..]);
                String::new()
            }
            r if r.starts_with("rename ") => {
                let (id, name) = r[7..].split_once(' ').expect("id and name");
                window.rename(id.parse().expect("control id"), name);
                String::new()
            }
            r if r.starts_with("fill ") => {
                window.fill(r[5..].parse().expect("count"));
                String::new()
            }
            id => window.text(id.parse::<usize>().expect("control id")),
        };
        if writeln!(out, "#fixture={value}").is_err() || out.flush().is_err() {
            return;
        }
    }
}
