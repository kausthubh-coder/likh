//! Every C call likh-desktop makes on macOS, and the RAII types that own
//! what they return. Nothing outside this file is `unsafe`.
//!
//! Ownership follows Core Foundation's rule: functions named Create or Copy
//! return a +1 reference that `Cf` releases on drop; Get functions return a
//! borrowed reference that `Cf::retain` takes a +1 on before keeping it.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr::{self, NonNull};

pub type Ref = *const c_void;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

#[repr(C)]
struct CFRange {
    location: isize,
    length: isize,
}

const UTF8: u32 = 0x0800_0100;
const NUMBER_F64: isize = 13;
const AX_VALUE_CGPOINT: u32 = 1;
const AX_VALUE_CGSIZE: u32 = 2;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: Ref);
    fn CFRetain(cf: Ref) -> Ref;
    fn CFGetTypeID(cf: Ref) -> usize;
    fn CFEqual(a: Ref, b: Ref) -> u8;
    fn CFStringGetTypeID() -> usize;
    fn CFStringCreateWithBytes(alloc: Ref, bytes: *const u8, len: isize, encoding: u32, external: u8) -> Ref;
    fn CFStringGetLength(s: Ref) -> isize;
    fn CFStringGetBytes(
        s: Ref,
        range: CFRange,
        encoding: u32,
        loss: u8,
        external: u8,
        buf: *mut u8,
        max: isize,
        used: *mut isize,
    ) -> isize;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(a: Ref) -> isize;
    fn CFArrayGetValueAtIndex(a: Ref, i: isize) -> Ref;
    fn CFArrayCreate(alloc: Ref, values: *const Ref, n: isize, callbacks: *const c_void) -> Ref;
    static kCFTypeArrayCallBacks: [usize; 5];
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(b: Ref) -> u8;
    static kCFBooleanTrue: Ref;
    static kCFBooleanFalse: Ref;
    fn CFNumberCreate(alloc: Ref, kind: isize, value: *const c_void) -> Ref;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(n: Ref, kind: isize, out: *mut c_void) -> u8;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFDictionaryGetValue(d: Ref, key: Ref) -> Ref;
    fn CFDataGetBytePtr(d: Ref) -> *const u8;
    fn CFDataGetLength(d: Ref) -> isize;
    fn CFURLCreateWithBytes(alloc: Ref, bytes: *const u8, len: isize, encoding: u32, base: Ref) -> Ref;
    fn CFURLCreateFromFileSystemRepresentation(alloc: Ref, buf: *const u8, len: isize, is_dir: u8) -> Ref;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateSystemWide() -> Ref;
    fn AXUIElementCreateApplication(pid: i32) -> Ref;
    fn AXUIElementCopyAttributeValue(el: Ref, attr: Ref, out: *mut Ref) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(el: Ref, attrs: Ref, options: u32, out: *mut Ref) -> i32;
    fn AXUIElementSetAttributeValue(el: Ref, attr: Ref, value: Ref) -> i32;
    fn AXUIElementIsAttributeSettable(el: Ref, attr: Ref, out: *mut u8) -> i32;
    fn AXUIElementPerformAction(el: Ref, action: Ref) -> i32;
    fn AXUIElementCopyActionNames(el: Ref, out: *mut Ref) -> i32;
    fn AXUIElementCopyElementAtPosition(app: Ref, x: f32, y: f32, out: *mut Ref) -> i32;
    fn AXUIElementGetPid(el: Ref, out: *mut i32) -> i32;
    fn AXUIElementSetMessagingTimeout(el: Ref, seconds: f32) -> i32;
    fn AXUIElementGetTypeID() -> usize;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(v: Ref, kind: u32, out: *mut c_void) -> u8;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayCopyDisplayMode(display: u32) -> Ref;
    fn CGDisplayModeGetPixelWidth(mode: Ref) -> usize;
    fn CGDisplayModeGetWidth(mode: Ref) -> usize;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> Ref;
    fn CGRectMakeWithDictionaryRepresentation(dict: Ref, rect: *mut CGRect) -> bool;
    fn CGWindowListCreateImage(bounds: CGRect, option: u32, window: u32, image_option: u32) -> Ref;
    fn CGImageGetWidth(image: Ref) -> usize;
    fn CGImageGetHeight(image: Ref) -> usize;
    fn CGImageGetBytesPerRow(image: Ref) -> usize;
    fn CGImageGetBitsPerPixel(image: Ref) -> usize;
    fn CGImageGetBitmapInfo(image: Ref) -> u32;
    fn CGImageGetDataProvider(image: Ref) -> Ref;
    fn CGDataProviderCopyData(provider: Ref) -> Ref;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGEventCreateMouseEvent(source: Ref, kind: u32, at: CGPoint, button: u32) -> Ref;
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventKeyboardSetUnicodeString(event: Ref, len: usize, text: *const u16);
    fn CGEventCreateScrollWheelEvent2(source: Ref, units: u32, count: u32, w1: i32, w2: i32, w3: i32) -> Ref;
    fn CGEventSetFlags(event: Ref, flags: u64);
    fn CGEventSetIntegerValueField(event: Ref, field: u32, value: i64);
    fn CGEventSetLocation(event: Ref, at: CGPoint);
    fn CGEventPost(tap: u32, event: Ref);
    fn CGEventSourceSecondsSinceLastEventType(state: i32, kind: u32) -> f64;
    fn CGEventSourceFlagsState(state: i32) -> u64;
    fn CGSessionCopyCurrentDictionary() -> Ref;
    pub static kCGWindowNumber: Ref;
    pub static kCGWindowOwnerPID: Ref;
    pub static kCGWindowOwnerName: Ref;
    pub static kCGWindowLayer: Ref;
    pub static kCGWindowBounds: Ref;
    pub static kCGWindowAlpha: Ref;
}

// In libSystem, which every program links.
unsafe extern "C" {
    fn proc_pidpath(pid: i32, buffer: *mut c_void, size: u32) -> i32;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSOpenCFURLRef(url: Ref, launched: *mut Ref) -> i32;
}

/// An owned (+1) Core Foundation reference.
pub struct Cf(NonNull<c_void>);

impl Cf {
    /// Take ownership of a reference a Create or Copy function returned.
    fn owned(p: Ref) -> Option<Cf> {
        NonNull::new(p.cast_mut()).map(Cf)
    }

    /// Retain a borrowed reference so it outlives its container.
    fn retain(p: Ref) -> Option<Cf> {
        if p.is_null() {
            return None;
        }
        // SAFETY: p is a non-null CF object borrowed from a live container;
        // CFRetain adds the +1 this Cf releases on drop.
        Cf::owned(unsafe { CFRetain(p) })
    }

    pub fn ptr(&self) -> Ref {
        self.0.as_ptr()
    }

    fn type_id(&self) -> usize {
        // SAFETY: self holds a valid CF object.
        unsafe { CFGetTypeID(self.ptr()) }
    }

    pub fn equal(&self, other: &Cf) -> bool {
        // SAFETY: both are valid CF objects.
        unsafe { CFEqual(self.ptr(), other.ptr()) != 0 }
    }

    pub fn string(&self) -> Option<String> {
        // SAFETY: type id lookups take any CF object.
        if self.type_id() != unsafe { CFStringGetTypeID() } {
            return None;
        }
        // SAFETY: self is a CFString; the first call measures, the second
        // fills a buffer of exactly that size.
        unsafe {
            let len = CFStringGetLength(self.ptr());
            let range = CFRange { location: 0, length: len };
            let mut needed: isize = 0;
            CFStringGetBytes(
                self.ptr(),
                CFRange { location: 0, length: len },
                UTF8,
                b'?',
                0,
                ptr::null_mut(),
                0,
                &mut needed,
            );
            let mut buf = vec![0u8; usize::try_from(needed).ok()?];
            let mut used: isize = 0;
            CFStringGetBytes(self.ptr(), range, UTF8, b'?', 0, buf.as_mut_ptr(), needed, &mut used);
            buf.truncate(usize::try_from(used).ok()?);
            String::from_utf8(buf).ok()
        }
    }

    pub fn boolean(&self) -> Option<bool> {
        // SAFETY: type-checked before reading as a CFBoolean.
        unsafe { (self.type_id() == CFBooleanGetTypeID()).then(|| CFBooleanGetValue(self.ptr()) != 0) }
    }

    pub fn number(&self) -> Option<f64> {
        // SAFETY: type-checked; CFNumberGetValue writes one f64.
        unsafe {
            if self.type_id() != CFNumberGetTypeID() {
                return None;
            }
            let mut out = 0f64;
            CFNumberGetValue(self.ptr(), NUMBER_F64, (&mut out as *mut f64).cast());
            Some(out)
        }
    }

    /// The items of a CFArray, each retained.
    pub fn array(&self) -> Option<Vec<Cf>> {
        // SAFETY: type-checked; indices stay below CFArrayGetCount and each
        // item is retained before the array can go away.
        unsafe {
            if self.type_id() != CFArrayGetTypeID() {
                return None;
            }
            let n = CFArrayGetCount(self.ptr());
            Some((0..n).filter_map(|i| Cf::retain(CFArrayGetValueAtIndex(self.ptr(), i))).collect())
        }
    }

    /// A value of a CFDictionary, retained.
    pub fn get(&self, key: Ref) -> Option<Cf> {
        // SAFETY: type-checked; key is a CF object (a CFString constant).
        unsafe {
            if self.type_id() != CFDictionaryGetTypeID() {
                return None;
            }
            Cf::retain(CFDictionaryGetValue(self.ptr(), key))
        }
    }

    pub fn rect_from_dict(&self) -> Option<CGRect> {
        let mut r = CGRect::default();
        // SAFETY: self is a dictionary (checked by the caller's get); the
        // function writes one CGRect.
        let ok = unsafe {
            self.type_id() == CFDictionaryGetTypeID() && CGRectMakeWithDictionaryRepresentation(self.ptr(), &mut r)
        };
        ok.then_some(r)
    }

    pub fn is_ax_element(&self) -> bool {
        // SAFETY: type id lookups take any CF object.
        self.type_id() == unsafe { AXUIElementGetTypeID() }
    }

    pub fn ax_point(&self) -> Option<CGPoint> {
        let mut p = CGPoint::default();
        // SAFETY: type-checked AXValue; AXValueGetValue writes a CGPoint only
        // when the value holds one.
        let ok = unsafe {
            self.type_id() == AXValueGetTypeID()
                && AXValueGetValue(self.ptr(), AX_VALUE_CGPOINT, (&mut p as *mut CGPoint).cast()) != 0
        };
        ok.then_some(p)
    }

    pub fn ax_size(&self) -> Option<CGSize> {
        let mut s = CGSize::default();
        // SAFETY: as ax_point, for a CGSize.
        let ok = unsafe {
            self.type_id() == AXValueGetTypeID()
                && AXValueGetValue(self.ptr(), AX_VALUE_CGSIZE, (&mut s as *mut CGSize).cast()) != 0
        };
        ok.then_some(s)
    }
}

impl Clone for Cf {
    fn clone(&self) -> Cf {
        // SAFETY: self is valid; the clone owns its own +1.
        Cf(unsafe { NonNull::new_unchecked(CFRetain(self.ptr()).cast_mut()) })
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: self owns exactly one reference.
        unsafe { CFRelease(self.ptr()) }
    }
}

pub fn cfstr(s: &str) -> Option<Cf> {
    // SAFETY: bytes and length describe a valid UTF-8 slice.
    Cf::owned(unsafe { CFStringCreateWithBytes(ptr::null(), s.as_ptr(), s.len() as isize, UTF8, 0) })
}

/// A CFArray of CFStrings, for asking several attributes at once.
pub fn cfstr_array(items: &[&str]) -> Option<Cf> {
    let strings: Vec<Cf> = items.iter().map(|s| cfstr(s)).collect::<Option<_>>()?;
    let ptrs: Vec<Ref> = strings.iter().map(Cf::ptr).collect();
    // SAFETY: ptrs holds valid CFStrings; the type callbacks retain each one
    // into the array, so `strings` may drop afterwards.
    Cf::owned(unsafe {
        CFArrayCreate(ptr::null(), ptrs.as_ptr(), ptrs.len() as isize, (&raw const kCFTypeArrayCallBacks).cast())
    })
}

pub fn cf_true() -> Option<Cf> {
    // SAFETY: kCFBooleanTrue is a process-lifetime constant.
    Cf::retain(unsafe { kCFBooleanTrue })
}

pub fn cf_bool(on: bool) -> Option<Cf> {
    // SAFETY: both are process-lifetime constants.
    Cf::retain(unsafe { if on { kCFBooleanTrue } else { kCFBooleanFalse } })
}

pub fn cf_number(n: f64) -> Option<Cf> {
    const DOUBLE: isize = 13; // kCFNumberDoubleType
    // SAFETY: the value outlives the call; the result is +1 and owned.
    Cf::owned(unsafe { CFNumberCreate(ptr::null(), DOUBLE, (&raw const n).cast()) })
}

// ---- Accessibility -------------------------------------------------------

pub const AX_SUCCESS: i32 = 0;
pub const AX_API_DISABLED: i32 = -25211;
pub const AX_NO_VALUE: i32 = -25212;
pub const AX_UNSUPPORTED: i32 = -25205;

pub fn ax_trusted() -> bool {
    // SAFETY: no arguments; reads this process's trust.
    unsafe { AXIsProcessTrusted() != 0 }
}

#[derive(Clone)]
pub struct Ax(pub Cf);

impl Ax {
    pub fn system_wide() -> Option<Ax> {
        // SAFETY: returns a +1 element.
        Cf::owned(unsafe { AXUIElementCreateSystemWide() }).map(Ax)
    }

    pub fn application(pid: i32) -> Option<Ax> {
        // SAFETY: returns a +1 element; a dead pid gives an element whose
        // calls fail, never undefined behaviour.
        Cf::owned(unsafe { AXUIElementCreateApplication(pid) }).map(Ax)
    }

    pub fn set_timeout(&self, seconds: f32) {
        // SAFETY: self is a valid AXUIElement.
        unsafe { AXUIElementSetMessagingTimeout(self.0.ptr(), seconds) };
    }

    /// Ok(None) when the element has no such attribute or no value for it.
    pub fn attr(&self, name: &str) -> Result<Option<Cf>, i32> {
        let key = cfstr(name).ok_or(-1)?;
        let mut out: Ref = ptr::null();
        // SAFETY: valid element and key; on success out is a +1 reference.
        let err = unsafe { AXUIElementCopyAttributeValue(self.0.ptr(), key.ptr(), &mut out) };
        match err {
            AX_SUCCESS => Ok(Cf::owned(out)),
            AX_NO_VALUE | AX_UNSUPPORTED => Ok(None),
            e => Err(e),
        }
    }

    /// Several attributes in one round trip. Missing ones come back None.
    pub fn attrs(&self, names: &Cf, count: usize) -> Result<Vec<Option<Cf>>, i32> {
        let mut out: Ref = ptr::null();
        // SAFETY: names is a CFArray of CFStrings; on success out is a +1
        // CFArray with one entry per name (an AXValue error for a missing one).
        let err = unsafe { AXUIElementCopyMultipleAttributeValues(self.0.ptr(), names.ptr(), 0, &mut out) };
        if err != AX_SUCCESS {
            return Err(err);
        }
        let array = Cf::owned(out).and_then(|a| a.array()).ok_or(-1)?;
        if array.len() != count {
            return Err(-1);
        }
        // SAFETY: type id lookup only.
        let ax_value = unsafe { AXValueGetTypeID() };
        Ok(array
            .into_iter()
            .map(|v| {
                // An AXValue that holds neither a point nor a size is the
                // error marker for a missing attribute.
                let missing = v.type_id() == ax_value && v.ax_point().is_none() && v.ax_size().is_none();
                (!missing).then_some(v)
            })
            .collect())
    }

    pub fn set(&self, name: &str, value: &Cf) -> i32 {
        let Some(key) = cfstr(name) else { return -1 };
        // SAFETY: valid element, key and value.
        unsafe { AXUIElementSetAttributeValue(self.0.ptr(), key.ptr(), value.ptr()) }
    }

    pub fn settable(&self, name: &str) -> bool {
        let Some(key) = cfstr(name) else { return false };
        let mut out: u8 = 0;
        // SAFETY: valid element and key; writes one Boolean.
        let err = unsafe { AXUIElementIsAttributeSettable(self.0.ptr(), key.ptr(), &mut out) };
        err == AX_SUCCESS && out != 0
    }

    pub fn perform(&self, action: &str) -> i32 {
        let Some(key) = cfstr(action) else { return -1 };
        // SAFETY: valid element and action name.
        unsafe { AXUIElementPerformAction(self.0.ptr(), key.ptr()) }
    }

    pub fn actions(&self) -> Vec<String> {
        let mut out: Ref = ptr::null();
        // SAFETY: on success out is a +1 CFArray of CFStrings.
        let err = unsafe { AXUIElementCopyActionNames(self.0.ptr(), &mut out) };
        if err != AX_SUCCESS {
            return Vec::new();
        }
        Cf::owned(out).and_then(|a| a.array()).unwrap_or_default().iter().filter_map(Cf::string).collect()
    }

    /// What a click there would reach, asked of the system-wide element.
    pub fn at(&self, x: f64, y: f64) -> Option<Ax> {
        let mut out: Ref = ptr::null();
        // SAFETY: valid element; on success out is a +1 element.
        let err = unsafe { AXUIElementCopyElementAtPosition(self.0.ptr(), x as f32, y as f32, &mut out) };
        if err == AX_SUCCESS { Cf::owned(out).map(Ax) } else { None }
    }

    pub fn pid(&self) -> Option<u32> {
        let mut pid: i32 = 0;
        // SAFETY: writes one pid_t.
        let err = unsafe { AXUIElementGetPid(self.0.ptr(), &mut pid) };
        (err == AX_SUCCESS && pid > 0).then_some(pid as u32)
    }

    pub fn equal(&self, other: &Ax) -> bool {
        self.0.equal(&other.0)
    }
}

// ---- Displays, windows, capture -----------------------------------------

pub struct DisplayInfo {
    pub id: u32,
    pub bounds: CGRect,
    pub scale: f64,
    pub main: bool,
}

pub fn displays() -> Vec<DisplayInfo> {
    let mut ids = [0u32; 16];
    let mut count: u32 = 0;
    // SAFETY: the buffer holds 16 ids and the call writes at most `max`.
    let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if err != 0 {
        return Vec::new();
    }
    // SAFETY: no arguments.
    let main = unsafe { CGMainDisplayID() };
    ids[..(count as usize).min(ids.len())]
        .iter()
        .map(|&id| {
            // SAFETY: id came from the active display list; the mode is a
            // +1 reference released by Cf.
            let (bounds, scale) = unsafe {
                let bounds = CGDisplayBounds(id);
                let scale = Cf::owned(CGDisplayCopyDisplayMode(id))
                    .map(|mode| {
                        let points = CGDisplayModeGetWidth(mode.ptr()) as f64;
                        let pixels = CGDisplayModeGetPixelWidth(mode.ptr()) as f64;
                        if points > 0.0 { pixels / points } else { 1.0 }
                    })
                    .unwrap_or(1.0);
                (bounds, scale)
            };
            DisplayInfo { id, bounds, scale, main: id == main }
        })
        .collect()
}

pub const LIST_ON_SCREEN_ONLY: u32 = 1;
pub const LIST_EXCLUDE_DESKTOP: u32 = 16;
const LIST_INCLUDING_WINDOW: u32 = 8;
const IMAGE_IGNORE_FRAMING: u32 = 1;
const IMAGE_NOMINAL_RESOLUTION: u32 = 16;

/// On-screen windows, front to back, as CFDictionaries.
pub fn window_list() -> Vec<Cf> {
    // SAFETY: returns a +1 CFArray (or null).
    Cf::owned(unsafe { CGWindowListCopyWindowInfo(LIST_ON_SCREEN_ONLY | LIST_EXCLUDE_DESKTOP, 0) })
        .and_then(|a| a.array())
        .unwrap_or_default()
}

pub fn screen_capture_allowed() -> bool {
    // SAFETY: no arguments; never prompts.
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Shows macOS' own prompt the first time, and lists likh in System Settings.
/// After that it does nothing.
pub fn request_screen_capture() {
    // SAFETY: no arguments.
    unsafe { CGRequestScreenCaptureAccess() };
}

/// The program file a process runs.
pub fn program_path(pid: u32) -> Option<String> {
    let mut buffer = [0u8; 4096];
    // SAFETY: the buffer is as long as the size given; the call returns how
    // many bytes it wrote, 0 or less when the process is gone.
    let len = unsafe { proc_pidpath(i32::try_from(pid).ok()?, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    let bytes = buffer.get(..usize::try_from(len).ok()?).filter(|b| !b.is_empty())?;
    String::from_utf8(bytes.to_vec()).ok()
}

pub struct Bitmap {
    pub w: usize,
    pub h: usize,
    pub row: usize,
    pub bits: usize,
    pub info: u32,
    pub bytes: Vec<u8>,
}

/// Only `window`'s own pixels inside `bounds` (global points), at 1x.
pub fn capture_window(window: u32, bounds: CGRect) -> Option<Bitmap> {
    // SAFETY: returns a +1 CGImage or null; the provider is borrowed from
    // the image and its data copied out before the image is released.
    unsafe {
        let image = Cf::owned(CGWindowListCreateImage(
            bounds,
            LIST_INCLUDING_WINDOW,
            window,
            IMAGE_IGNORE_FRAMING | IMAGE_NOMINAL_RESOLUTION,
        ))?;
        let provider = CGImageGetDataProvider(image.ptr());
        if provider.is_null() {
            return None;
        }
        let data = Cf::owned(CGDataProviderCopyData(provider))?;
        let len = usize::try_from(CFDataGetLength(data.ptr())).ok()?;
        let ptr = CFDataGetBytePtr(data.ptr());
        if ptr.is_null() {
            return None;
        }
        Some(Bitmap {
            w: CGImageGetWidth(image.ptr()),
            h: CGImageGetHeight(image.ptr()),
            row: CGImageGetBytesPerRow(image.ptr()),
            bits: CGImageGetBitsPerPixel(image.ptr()),
            info: CGImageGetBitmapInfo(image.ptr()),
            bytes: std::slice::from_raw_parts(ptr, len).to_vec(),
        })
    }
}

// ---- Input ----------------------------------------------------------------

const HID_EVENT_TAP: u32 = 0;
const HID_SYSTEM_STATE: i32 = 1;
const ANY_INPUT: u32 = u32::MAX;
const FIELD_CLICK_STATE: u32 = 1;
const SCROLL_UNIT_LINE: u32 = 1;

pub const MOUSE_LEFT_DOWN: u32 = 1;
pub const MOUSE_LEFT_UP: u32 = 2;
pub const MOUSE_RIGHT_DOWN: u32 = 3;
pub const MOUSE_RIGHT_UP: u32 = 4;
pub const MOUSE_MOVED: u32 = 5;
pub const MOUSE_LEFT_DRAGGED: u32 = 6;
pub const MOUSE_RIGHT_DRAGGED: u32 = 7;
pub const MOUSE_OTHER_DOWN: u32 = 25;
pub const MOUSE_OTHER_UP: u32 = 26;
pub const MOUSE_OTHER_DRAGGED: u32 = 27;

pub fn post_mouse(kind: u32, at: CGPoint, button: u32, clicks: i64, flags: u64) -> bool {
    // SAFETY: a null source is allowed; the event is +1 and released after posting.
    unsafe {
        let Some(event) = Cf::owned(CGEventCreateMouseEvent(ptr::null(), kind, at, button)) else {
            return false;
        };
        CGEventSetFlags(event.ptr(), flags);
        if clicks > 0 {
            CGEventSetIntegerValueField(event.ptr(), FIELD_CLICK_STATE, clicks);
        }
        CGEventPost(HID_EVENT_TAP, event.ptr());
    }
    true
}

pub fn post_key(key: u16, down: bool, flags: u64, text: Option<&[u16]>) -> bool {
    // SAFETY: as post_mouse; the unicode buffer outlives the call.
    unsafe {
        let Some(event) = Cf::owned(CGEventCreateKeyboardEvent(ptr::null(), key, down)) else {
            return false;
        };
        CGEventSetFlags(event.ptr(), flags);
        if let Some(units) = text {
            CGEventKeyboardSetUnicodeString(event.ptr(), units.len(), units.as_ptr());
        }
        CGEventPost(HID_EVENT_TAP, event.ptr());
    }
    true
}

pub fn post_scroll(at: CGPoint, vertical: i32, horizontal: i32) -> bool {
    // SAFETY: as post_mouse.
    unsafe {
        let Some(event) =
            Cf::owned(CGEventCreateScrollWheelEvent2(ptr::null(), SCROLL_UNIT_LINE, 2, vertical, horizontal, 0))
        else {
            return false;
        };
        CGEventSetFlags(event.ptr(), 0);
        CGEventSetLocation(event.ptr(), at);
        CGEventPost(HID_EVENT_TAP, event.ptr());
    }
    true
}

pub fn seconds_since_input() -> f64 {
    // SAFETY: plain query.
    unsafe { CGEventSourceSecondsSinceLastEventType(HID_SYSTEM_STATE, ANY_INPUT) }
}

pub fn held_flags() -> u64 {
    // SAFETY: plain query.
    unsafe { CGEventSourceFlagsState(HID_SYSTEM_STATE) }
}

pub fn secure_input() -> bool {
    // SAFETY: plain query.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

/// The login window has the screen: locked, or switched to another user.
/// A process with no window server session gets no dictionary; that isn't
/// a lock, and every accessibility call fails on its own there.
pub fn screen_locked() -> bool {
    // SAFETY: a Copy function: +1 or null, owned by `Cf`.
    let Some(session) = Cf::owned(unsafe { CGSessionCopyCurrentDictionary() }) else {
        return false;
    };
    let Some(key) = cfstr("CGSSessionScreenIsLocked") else {
        return false;
    };
    session.get(key.ptr()).and_then(|locked| locked.boolean().or_else(|| locked.number().map(|n| n != 0.0)))
        == Some(true)
}

// ---- Launch Services ------------------------------------------------------

pub fn open_url(url: &str) -> Result<(), i32> {
    // SAFETY: bytes describe the UTF-8 string; the URL is +1 and released.
    let cf =
        Cf::owned(unsafe { CFURLCreateWithBytes(ptr::null(), url.as_ptr(), url.len() as isize, UTF8, ptr::null()) })
            .ok_or(-1)?;
    open(&cf)
}

pub fn open_path(path: &str) -> Result<(), i32> {
    // SAFETY: as open_url, for a file system path.
    let cf = Cf::owned(unsafe {
        CFURLCreateFromFileSystemRepresentation(ptr::null(), path.as_ptr(), path.len() as isize, 1)
    })
    .ok_or(-1)?;
    open(&cf)
}

fn open(url: &Cf) -> Result<(), i32> {
    // SAFETY: url is a valid CFURL; we don't ask for the launched URL back.
    let status = unsafe { LSOpenCFURLRef(url.ptr(), ptr::null_mut()) };
    if status == 0 { Ok(()) } else { Err(status) }
}

pub fn keys() -> (Ref, Ref, Ref, Ref, Ref, Ref) {
    // SAFETY: process-lifetime CFString constants exported by CoreGraphics.
    unsafe { (kCGWindowNumber, kCGWindowOwnerPID, kCGWindowOwnerName, kCGWindowLayer, kCGWindowBounds, kCGWindowAlpha) }
}

pub const API_DISABLED: i32 = AX_API_DISABLED;
