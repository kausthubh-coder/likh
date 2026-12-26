//! Has the person taken the keyboard or mouse back? No hooks: the OS keeps a
//! "last input" clock (GetLastInputInfo, CGEventSourceSecondsSinceLastEventType)
//! and likh compares it with when its own input ended.

use std::time::{Duration, Instant};

/// Input within this long before an action means the person is driving.
pub const ACTIVE_WINDOW: Duration = Duration::from_millis(750);
/// The OS clock ticks coarsely (about 16 ms on Windows) and our own
/// events land a little after we send them.
pub const OWN_INPUT_GRACE: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, Default)]
pub struct InputWatch {
    /// Input up to this instant is ours.
    ours_until: Option<Instant>,
}

impl InputWatch {
    /// Call right after likh's own synthetic input.
    pub fn note_own_input(&mut self, now: Instant) {
        self.ours_until = Some(now + OWN_INPUT_GRACE);
    }

    pub fn reset(&mut self) {
        self.ours_until = None;
    }

    /// `since_last` is how long ago the OS saw any input. Err while the
    /// person used the keyboard or mouse in the last `ACTIVE_WINDOW`, unless
    /// that input was likh's own.
    pub fn check(&self, now: Instant, since_last: Option<Duration>) -> Result<(), String> {
        let Some(since) = since_last else {
            // The clock couldn't be read: say nothing about takeover, the
            // target and window checks still run.
            return Ok(());
        };
        let last = now.checked_sub(since).unwrap_or(now);
        if since >= ACTIVE_WINDOW {
            return Ok(());
        }
        if let Some(ours) = self.ours_until
            && last <= ours
        {
            return Ok(());
        }
        Err("You're using the keyboard or mouse, so likh stopped. Ask again when you're done.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_input_from_the_person_stops_an_action() {
        let w = InputWatch::default();
        let now = Instant::now();
        assert!(w.check(now, Some(Duration::from_millis(100))).is_err());
        assert!(w.check(now, Some(Duration::from_secs(2))).is_ok());
        assert!(w.check(now, None).is_ok());
    }

    #[test]
    fn likhs_own_input_is_not_a_takeover_but_later_input_is() {
        let mut w = InputWatch::default();
        let sent = Instant::now();
        w.note_own_input(sent);
        let now = sent + Duration::from_millis(300);
        // Last input 150 ms after we sent: inside the grace, ours.
        assert!(w.check(now, Some(Duration::from_millis(150))).is_ok());
        // Last input 290 ms after we sent: past the grace, the person's.
        assert!(w.check(now, Some(Duration::from_millis(10))).is_err());
        w.reset();
        assert!(w.check(now, Some(Duration::from_millis(150))).is_err());
    }
}
