//! What the last session did with audio, for tests and QA runs. Counts only:
//! no audio and no text is kept.

use std::collections::BTreeSet;
use std::sync::Mutex;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Counts {
    /// Opus frames (20 ms) sent to the call.
    pub sent_frames: u64,
    /// Opus frames received and decoded.
    pub received_frames: u64,
    /// Received frames with audible sound in them.
    pub voiced_frames: u64,
    /// How many times queued playback was dropped for an interruption.
    pub interruptions: u64,
    /// Every data channel event type the server sent (names only).
    pub event_types: BTreeSet<String>,
    /// Every method Codex sent as a request or notification (names only).
    pub codex_methods: BTreeSet<String>,
    /// The `codex app-server` process id, to check it is gone after Closed.
    pub codex_pid: Option<u32>,
    /// The echo canceller: whether it found the speaker in the mic, the delay,
    /// how much it removes. None when nothing was played aloud.
    pub echo: Option<likh_echo::echo::EchoStats>,
}

static COUNTS: Mutex<Option<Counts>> = Mutex::new(None);

/// The counts of the most recent session (or the running one).
pub fn counts() -> Counts {
    COUNTS.lock().map(|counts| counts.clone().unwrap_or_default()).unwrap_or_default()
}

/// The session keeps its own copy and publishes it now and then, so the audio
/// path never waits on this lock.
pub(crate) fn publish(latest: &Counts) {
    if let Ok(mut counts) = COUNTS.lock() {
        *counts = Some(latest.clone());
    }
}
