//! When a call starts and ends, from the calling app's microphone use and, when it can be
//! read, its window. Teams can keep the microphone open after a meeting ends; its window then
//! no longer shows the meeting's controls, and that ends the recording.

use std::time::{Duration, Instant};

/// What the call watcher should do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Start,
    Keep,
    Stop,
    Idle,
}

#[derive(Debug)]
pub struct CallWatch {
    end_after: Duration,
    quiet_since: Option<Instant>,
    /// Stopped by hand during this call: not started again until the call ends.
    dismissed: bool,
    /// The window's last answer, used while it cannot be read for a moment.
    window: Option<bool>,
}

impl CallWatch {
    pub fn new(end_after: Duration) -> Self {
        Self { end_after, quiet_since: None, dismissed: false, window: None }
    }

    /// `audio`: the app is taking microphone input. `window`: the app's window shows a call,
    /// or `None` when it could not be read (its last answer stands; never read, the microphone
    /// alone decides).
    pub fn step(&mut self, recording: bool, audio: bool, window: Option<bool>, now: Instant) -> Step {
        self.window = if audio { window.or(self.window) } else { None };
        let on = audio && self.window != Some(false);
        if !on {
            self.dismissed = false;
        }
        if !recording {
            self.quiet_since = None;
            return if on && !self.dismissed { Step::Start } else { Step::Idle };
        }
        if on {
            self.quiet_since = None;
            return Step::Keep;
        }
        let since = *self.quiet_since.get_or_insert(now);
        if now.duration_since(since) >= self.end_after {
            self.quiet_since = None;
            Step::Stop
        } else {
            Step::Keep
        }
    }

    /// The recording was stopped by hand: leave this call alone until it ends.
    pub fn dismiss(&mut self) {
        self.dismissed = true;
        self.quiet_since = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const END: Duration = Duration::from_secs(20);

    fn at(t0: Instant, s: u64) -> Instant {
        t0 + Duration::from_secs(s)
    }

    #[test]
    fn a_call_starts_and_ends_with_the_microphone() {
        let t0 = Instant::now();
        let mut w = CallWatch::new(END);
        assert_eq!(w.step(false, false, None, at(t0, 0)), Step::Idle);
        assert_eq!(w.step(false, true, None, at(t0, 2)), Step::Start);
        assert_eq!(w.step(true, true, None, at(t0, 4)), Step::Keep);
        assert_eq!(w.step(true, false, None, at(t0, 6)), Step::Keep, "a short gap is not the end");
        assert_eq!(w.step(true, true, None, at(t0, 8)), Step::Keep);
        assert_eq!(w.step(true, false, None, at(t0, 10)), Step::Keep);
        assert_eq!(w.step(true, false, None, at(t0, 29)), Step::Keep);
        assert_eq!(w.step(true, false, None, at(t0, 30)), Step::Stop);
    }

    #[test]
    fn a_closed_meeting_window_ends_the_call_though_the_microphone_stays_open() {
        let t0 = Instant::now();
        let mut w = CallWatch::new(END);
        assert_eq!(w.step(false, true, Some(true), at(t0, 0)), Step::Start);
        assert_eq!(w.step(true, true, Some(true), at(t0, 2)), Step::Keep);
        assert_eq!(w.step(true, true, Some(false), at(t0, 4)), Step::Keep);
        assert_eq!(w.step(true, true, None, at(t0, 10)), Step::Keep, "a window not read this time still counts as closed");
        assert_eq!(w.step(true, true, Some(false), at(t0, 24)), Step::Stop);
        // Teams still holds the microphone, but no meeting is shown: no new recording.
        assert_eq!(w.step(false, true, Some(false), at(t0, 26)), Step::Idle);
        // The next meeting.
        assert_eq!(w.step(false, true, Some(true), at(t0, 600)), Step::Start);
    }

    #[test]
    fn a_window_that_comes_back_keeps_the_recording() {
        let t0 = Instant::now();
        let mut w = CallWatch::new(END);
        assert_eq!(w.step(false, true, Some(true), at(t0, 0)), Step::Start);
        assert_eq!(w.step(true, true, Some(false), at(t0, 2)), Step::Keep);
        assert_eq!(w.step(true, true, Some(true), at(t0, 15)), Step::Keep);
        assert_eq!(w.step(true, true, Some(false), at(t0, 30)), Step::Keep, "the 20 s start again");
        assert_eq!(w.step(true, true, Some(false), at(t0, 49)), Step::Keep);
        assert_eq!(w.step(true, true, Some(false), at(t0, 50)), Step::Stop);
    }

    #[test]
    fn stopped_by_hand_stays_stopped_until_the_call_ends() {
        let t0 = Instant::now();
        let mut w = CallWatch::new(END);
        assert_eq!(w.step(false, true, None, at(t0, 0)), Step::Start);
        w.dismiss();
        assert_eq!(w.step(false, true, None, at(t0, 2)), Step::Idle);
        assert_eq!(w.step(false, true, Some(true), at(t0, 60)), Step::Idle);
        assert_eq!(w.step(false, false, None, at(t0, 62)), Step::Idle);
        assert_eq!(w.step(false, true, None, at(t0, 300)), Step::Start, "the next call is recorded");
    }
}
