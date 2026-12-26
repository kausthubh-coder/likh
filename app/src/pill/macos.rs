//! The pill's window on macOS: a borderless, non-activating panel above every
//! window and space, that lets every click through to the app underneath.
//!
//! AppKit only works on the main thread, and iced owns that one. So the pill
//! has a thread of its own that steps `Look` and draws each frame, exactly as
//! on Windows, and hands the finished frame to the main thread through Grand
//! Central Dispatch, where it becomes the panel's image. Idle, that thread
//! sleeps on its channel and nothing is drawn.
//!
//! Dictation is pass-through. Live adds small, non-activating button panels
//! only at the explicit control bounds.

use super::{CANVAS, Command, Look};
use dispatch2::DispatchQueue;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSColor, NSImage, NSImageScaling, NSImageView, NSPanel, NSScreen,
    NSStatusWindowLevel, NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSData, NSPoint, NSRect, NSSize};
use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(16);
/// Frames are drawn at this many pixels per point: sharp on Retina, scaled down elsewhere.
const SCALE: f32 = 2.0;

thread_local! {
    // Lives on the main thread: the panel and the view showing the frames.
    static PANEL: RefCell<Option<(objc2::rc::Retained<NSPanel>, objc2::rc::Retained<NSImageView>)>> =
        const { RefCell::new(None) };
}

/// The system's "Reduce motion" (Accessibility, Display).
pub fn animations_on() -> bool {
    !NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// For a launch that opens no window. winit asks to be the active app as it
/// starts, and with no window up macOS keeps that for the first one: the pill,
/// which then took focus from the app being dictated into, once per launch
/// (2026-12-26). So the empty panel shows once now, while likh is a
/// background-only app, which macOS never makes active. Taking the request back
/// (`deactivate`), or being background-only at any other moment, didn't work.
pub fn use_up_launch_activation() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    place();
    DispatchQueue::main().exec_async(|| {
        hide();
        let Some(mtm) = MainThreadMarker::new() else { return };
        // The menu bar app its Info.plist says.
        NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    });
}

/// Starts the pill's thread. Commands arrive on `commands`; it sleeps between them.
pub fn spawn(commands: Receiver<Command>, inputs: Sender<Input>) -> Result<(), String> {
    std::thread::Builder::new()
        .name("likh-pill".into())
        .spawn(move || run(&commands, &inputs))
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn run(commands: &Receiver<Command>, inputs: &Sender<Input>) {
    let mut live = false;
    let mut look = Look::default();
    let mut moving = false;
    let mut last = Instant::now();
    loop {
        // Still: sleep until the next command. Moving: a frame every 16 ms.
        let first = if moving || live {
            match commands.recv_timeout(if moving { FRAME } else { Duration::from_millis(33) }) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match commands.recv() {
                Ok(command) => Some(command),
                Err(_) => return,
            }
        };
        if first.is_some() && !moving {
            last = Instant::now();
        }
        if live {
            read_buttons(inputs);
        }
        let mut changed = false;
        // Everything waiting goes in before one frame is drawn: the mic's levels
        // arrive about 33 times a second, and a frame each fell behind (CI's Mac, 2026-10-22).
        for command in first.into_iter().chain(commands.try_iter()) {
            changed |= !matches!(command, Command::Paint(..));
            match command {
                Command::Paint(plane, frames) => {
                    if plane == Plane::Voice {
                        live = !frames.is_empty();
                    }
                    paint(plane, frames, inputs);
                }
                Command::Show(show) => {
                    if look.is_hidden() && show != super::Show::Hidden {
                        look.hold_still(!animations_on());
                        DispatchQueue::main().exec_async(place);
                    }
                    look.set(without_buttons(show));
                }
                Command::Level(level) => look.level(level),
            }
        }
        if !changed && !moving {
            continue;
        }
        // Real time, in steps the springs handle, however long the last frame
        // took: clamping it once made a 6 s error stay 24 s in a debug build.
        let now = Instant::now();
        let mut behind = (now - last).as_secs_f32().min(1.0);
        loop {
            moving = look.step(behind.min(0.05));
            behind -= 0.05;
            if behind <= 0.0 {
                break;
            }
        }
        last = now;
        if let Some(pixmap) = look.draw(SCALE)
            && let Ok(png) = pixmap.encode_png()
        {
            deliver(Frame::Image(png));
        }
        if !moving && look.is_hidden() {
            deliver(Frame::Hide);
        }
    }
}

/// The macOS pill takes no clicks, so a problem shows as its error, without a
/// button that would do nothing.
fn without_buttons(show: super::Show) -> super::Show {
    match show {
        super::Show::Problem { text, .. } => super::Show::Error(text),
        other => other,
    }
}

/// What the main thread shows next.
enum Frame {
    Image(Vec<u8>),
    Hide,
}

/// Only the newest frame waits for the main thread; one it hasn't shown yet is
/// replaced. Queueing every frame put the pill seconds behind.
static LATEST: Mutex<Option<Frame>> = Mutex::new(None);
/// A block that shows `LATEST` is already queued on the main thread.
static QUEUED: AtomicBool = AtomicBool::new(false);

fn deliver(frame: Frame) {
    *LATEST.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(frame);
    if !QUEUED.swap(true, Ordering::SeqCst) {
        DispatchQueue::main().exec_async(|| {
            QUEUED.store(false, Ordering::SeqCst);
            match LATEST.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take() {
                Some(Frame::Image(png)) => present(&png),
                Some(Frame::Hide) => hide(),
                None => {}
            }
        });
    }
}

/// The panel, made the first time the pill shows.
fn with_panel(mtm: MainThreadMarker, then: impl FnOnce(&NSPanel, &NSImageView)) {
    PANEL.with(|slot| {
        let mut slot = slot.borrow_mut();
        let (panel, view) = slot.get_or_insert_with(|| {
            let panel = NSPanel::new(mtm);
            panel.setStyleMask(NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel);
            panel.setOpaque(false);
            panel.setBackgroundColor(Some(&NSColor::clearColor()));
            panel.setHasShadow(false);
            // A panel hides whenever its app isn't the active one, and likh never is:
            // the pill must not take focus. Without this it never showed (CI's Mac, 2026-10-22).
            panel.setHidesOnDeactivate(false);
            panel.setFloatingPanel(true);
            panel.setLevel(NSStatusWindowLevel);
            panel.setIgnoresMouseEvents(true);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::IgnoresCycle,
            );
            let view = NSImageView::new(mtm);
            view.setImageScaling(NSImageScaling::ScaleAxesIndependently);
            panel.setContentView(Some(&view));
            (panel, view)
        });
        then(panel, view);
    });
}

/// Bottom centre of the screen's visible area (above the Dock), and on screen.
fn place() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(screen) = NSScreen::mainScreen(mtm) else { return };
    let area = screen.visibleFrame();
    let (w, h) = (f64::from(CANVAS.0), f64::from(CANVAS.1));
    // The canvas leaves the pill's own gap under it, so it sits on the Dock's edge like on the taskbar's.
    let origin = NSPoint::new(area.origin.x + (area.size.width - w) / 2.0, area.origin.y);
    with_panel(mtm, |panel, _| {
        panel.setFrame_display(NSRect::new(origin, NSSize::new(w, h)), false);
        panel.orderFrontRegardless();
        if !panel.isVisible() {
            crate::diagnostics::warn("pill", "the pill's panel didn't come on screen");
        }
    });
}

/// Shows one frame, a PNG of the canvas at `SCALE`.
fn present(png: &[u8]) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(png)) else { return };
    image.setSize(NSSize::new(f64::from(CANVAS.0), f64::from(CANVAS.1)));
    with_panel(mtm, |_, view| view.setImage(Some(&image)));
}

fn hide() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    with_panel(mtm, |panel, _| panel.orderOut(None));
}
// Artwork and native buttons occupy separate panels. The drawing layer is
// pass-through even around a model or a card. AppKit does button tracking
// and only those button panels accept mouse events.
use super::live::{Anchor, Plane, Tap};
use crate::dictation::Input;
use objc2::rc::Retained;
use objc2_app_kit::{NSButton, NSButtonType};
use std::sync::mpsc::Sender;

thread_local! {
    static VOICE:RefCell<Layer>=RefCell::new(Layer::default());
    static ART:RefCell<Layer>=RefCell::new(Layer::default());
    static POINTER:RefCell<Layer>=RefCell::new(Layer::default());
}

#[derive(Default)]
struct Layer {
    pictures: Vec<(Retained<NSPanel>, Retained<NSImageView>)>,
    buttons: Vec<(Retained<NSPanel>, Retained<NSButton>, Tap)>,
}

struct Image {
    anchor: Anchor,
    size: [f32; 2],
    bytes: Vec<u8>,
    hits: Vec<super::live::Hit>,
}

fn paint(plane: Plane, frames: Vec<super::live::Frame>, inputs: &Sender<Input>) {
    let images: Result<Vec<_>, String> = frames
        .into_iter()
        .map(|f| {
            Ok(Image {
                anchor: f.anchor,
                size: f.size(),
                bytes: f.pixels.encode_png().map_err(|e| e.to_string())?,
                hits: f.hits,
            })
        })
        .collect();
    let Ok(images) = images else {
        let _ = inputs.send(Input::Cancel);
        return;
    };
    let send = inputs.clone();
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let slot = match plane {
            Plane::Voice => &VOICE,
            Plane::Art => &ART,
            Plane::Pointer => &POINTER,
        };
        let painted = slot.with(|slot| slot.borrow_mut().paint(mtm, images));
        if painted.is_none() {
            let _ = send.send(Input::Cancel);
        }
    });
}

/// A button flips its state on mouse-up. Check only our controls, during
/// Live, with at most one check waiting for the main thread.
fn read_buttons(inputs: &Sender<Input>) {
    static CHECK: AtomicBool = AtomicBool::new(false);
    if CHECK.swap(true, Ordering::Relaxed) {
        return;
    }
    let inputs = inputs.clone();
    DispatchQueue::main().exec_async(move || {
        for slot in [&VOICE, &ART] {
            slot.with(|slot| {
                for (_, button, tap) in &slot.borrow().buttons {
                    if button.state() == 1 {
                        button.setState(0);
                        let _ = inputs.send(Input::LiveTap(*tap));
                    }
                }
            });
        }
        CHECK.store(false, Ordering::Relaxed);
    });
}

fn surface(mtm: MainThreadMarker, button: bool) -> Retained<NSPanel> {
    let p = NSPanel::new(mtm);
    p.setStyleMask(NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel);
    p.setOpaque(false);
    // WindowServer ignores fully transparent pixels for hit testing.
    let bg =
        if button { NSColor::colorWithSRGBRed_green_blue_alpha(0., 0., 0., 1. / 255.) } else { NSColor::clearColor() };
    p.setBackgroundColor(Some(&bg));
    p.setHasShadow(false);
    p.setHidesOnDeactivate(false);
    p.setFloatingPanel(true);
    p.setLevel(NSStatusWindowLevel);
    p.setIgnoresMouseEvents(!button);
    p.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    p
}

impl Layer {
    fn paint(&mut self, mtm: MainThreadMarker, images: Vec<Image>) -> Option<()> {
        let mut next = 0;
        for (panel, _) in self.pictures.drain(images.len().min(self.pictures.len())..) {
            panel.orderOut(None);
        }
        if !images.is_empty() {
            let screen = NSScreen::mainScreen(mtm)?;
            let area = screen.visibleFrame();
            let screens = NSScreen::screens(mtm);
            let top = screens.firstObject()?.frame().size.height as f32;
            let work = [
                area.origin.x as f32,
                top - (area.origin.y + area.size.height) as f32,
                area.size.width as f32,
                area.size.height as f32,
            ];
            for (index, image) in images.into_iter().enumerate() {
                let picture = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&image.bytes))?;
                let scale = if matches!(image.anchor, Anchor::At(..)) {
                    1.
                } else {
                    1.0_f32.min(work[2] / image.size[0]).min(work[3] / image.size[1])
                };
                let [w, h] = image.size.map(|v| v * scale);
                let [x, y] = image.anchor.locate(work, [w, h], scale);
                let origin = NSPoint::new(x.into(), (top - y - h).into());
                let size = NSSize::new(w.into(), h.into());
                picture.setSize(size);
                if index == self.pictures.len() {
                    let panel = surface(mtm, false);
                    let view = NSImageView::new(mtm);
                    view.setImageScaling(NSImageScaling::ScaleAxesIndependently);
                    panel.setContentView(Some(&view));
                    self.pictures.push((panel, view));
                }
                let (panel, view) = &self.pictures[index];
                panel.setFrame_display(NSRect::new(origin, size), false);
                view.setImage(Some(&picture));
                panel.orderFrontRegardless();
                for hit in image.hits {
                    let [dx, dy, bw, bh] = hit.bounds.map(|v| v * scale);
                    if next == self.buttons.len() {
                        let panel = surface(mtm, true);
                        let button = NSButton::new(mtm);
                        button.setButtonType(NSButtonType::PushOnPushOff);
                        button.setBordered(false);
                        button.setTransparent(true);
                        panel.setContentView(Some(&button));
                        self.buttons.push((panel, button, hit.tap));
                    }
                    let (panel, button, tap) = &mut self.buttons[next];
                    if *tap != hit.tap {
                        button.setState(0);
                        *tap = hit.tap;
                    }
                    button.setTitle(&objc2_foundation::NSString::from_str(&hit.tap.label()));
                    let origin = NSPoint::new((x + dx).into(), (top - y - dy - bh).into());
                    panel.setFrame_display(NSRect::new(origin, NSSize::new(bw.into(), bh.into())), false);
                    panel.orderFrontRegardless();
                    next += 1;
                }
            }
        }
        for (panel, _, _) in self.buttons.drain(next..) {
            panel.orderOut(None);
        }
        Some(())
    }
}
