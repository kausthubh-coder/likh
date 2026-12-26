//! The OS layer. Each platform module exposes the same items:
//!
//! - `Os` with `&self` methods (lazy, per-thread state inside), `Element`
//!   (a live accessibility handle), `Window` (`pid`, `app`, `title`, native
//!   `rect`), `RunningApp` and `Installed` (each with a `label`).
//! - `screen_locked()`, a free function: the parent asks it without an `Os`.
//! - Reads: `displays`, `foreground`, `same_window`, `controls`, `snapshot`,
//!   `value`, `focused`, `can_press`, `pid_at`, `since_last_input`,
//!   `modifiers_down`, `secure_input_on`, `running_app`, `find_installed`.
//! - Acts: `press`, `set_value`, `focus`, `scroll`, `click`, `wheel`,
//!   `type_text`, `press_combo`, `capture`, `activate`, `launch`, `open_url`.
//!
//! The shared logic in `lib.rs` decides whether a call may run; these
//! functions only do what they're told and report what the OS said.

use crate::targets::Snapshot;

pub struct Walk<E> {
    pub items: Vec<(E, Snapshot)>,
    /// The node or time budget ran out before the tree did.
    pub truncated: bool,
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use self::windows::*;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod unsupported;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub use unsupported::*;
