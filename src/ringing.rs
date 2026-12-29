//! Whether a Teams call was answered. Teams holds the microphone from the moment you call
//! someone, so a recording starts while it still rings; its call clock runs only once someone is
//! there. Until then nothing is transcribed (the ringing sound turns into made-up words), and a
//! call that ends that way leaves no meeting.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))] // only the Mac reads windows so far

/// The call clock in the Teams window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clock {
    /// Not shown, or standing at zero.
    NotYet,
    /// Running for this long.
    Running(u64),
}

/// Reads the clock from the texts inside it: "10:38", "1:02:03". `None` when they can't be read
/// as a time, which says nothing about the call.
pub fn read_clock(texts: &[String]) -> Option<Clock> {
    if texts.iter().all(|t| t.trim().is_empty()) {
        return None;
    }
    if let Some(ms) = texts.iter().find_map(|t| time(t)) {
        return Some(if ms > 0 { Clock::Running(ms) } else { Clock::NotYet });
    }
    // "Calling…" in the clock's place; digits of another script are a time all the same.
    (!texts.iter().any(|t| t.chars().any(char::is_numeric))).then_some(Clock::NotYet)
}

fn time(text: &str) -> Option<u64> {
    let parts: Vec<u64> = text.trim().split(':').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    (2..=3).contains(&parts.len()).then(|| parts.iter().fold(0, |sum, p| sum * 60 + p) * 1000)
}

/// The clock of the whole call from each meeting window's: a running one anywhere counts, and
/// "not yet" only when every window was read to the end.
pub fn over_windows(windows: &[Option<Clock>]) -> Option<Clock> {
    if let Some(running) = windows.iter().flatten().find(|c| matches!(c, Clock::Running(_))) {
        return Some(*running);
    }
    (!windows.is_empty() && windows.iter().all(Option::is_some)).then_some(Clock::NotYet)
}

/// Past this without a clock it is recorded like any call: nobody rings for so long, and a
/// Teams whose clock whisp no longer finds must not cost anyone a meeting.
const LONGEST_MS: u64 = 3 * 60_000;
/// Looks without a clock before a call counts as ringing: a look each second, though Teams is
/// read at most every two, so this is two readings at least.
const SURE_AFTER: u32 = 3;
/// Kept from before the clock started: Teams shows it a moment late.
const EARLY_MS: u64 = 1_500;

/// What the readings of one recording say. Times are ms since the recording began.
#[derive(Debug, Clone, Default)]
pub struct Ringing {
    without_clock: u32,
    answered: bool,
    /// When the clock started, if that was during the recording.
    from_ms: Option<u64>,
}

impl Ringing {
    /// One reading of the window. Returns true when it is the one that shows the answer.
    pub fn observe(&mut self, at_ms: u64, clock: Option<Clock>) -> bool {
        match clock {
            Some(Clock::Running(ran)) if !self.answered => {
                self.answered = true;
                self.from_ms = at_ms.checked_sub(ran + EARLY_MS).filter(|from| *from > 0 && *from < LONGEST_MS);
                return true;
            }
            Some(Clock::NotYet) => self.without_clock += 1,
            _ => {}
        }
        false
    }

    /// Someone on the call spoke, as Teams' captions show.
    pub fn spoke(&mut self) {
        self.answered = true;
    }

    /// Nobody has answered yet, `now_ms` into the recording.
    pub fn unanswered(&self, now_ms: u64) -> bool {
        !self.answered && self.without_clock >= SURE_AFTER && now_ms < LONGEST_MS
    }

    /// When the ringing before the answer ended, told once.
    pub fn take_rang_until(&mut self) -> Option<u64> {
        self.from_ms.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(texts: &[&str]) -> Option<Clock> {
        read_clock(&texts.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn the_clock_as_teams_writes_it() {
        assert_eq!(clock(&["10:38"]), Some(Clock::Running(638_000)));
        assert_eq!(clock(&["1:02:03"]), Some(Clock::Running(3_723_000)));
        assert_eq!(clock(&["00:00"]), Some(Clock::NotYet));
        assert_eq!(clock(&["Calling…"]), Some(Clock::NotYet));
        assert_eq!(clock(&["१०:३८"]), None, "a time whisp can't read is not a call that rings");
        assert_eq!(clock(&["10.38"]), None);
        assert_eq!(clock(&[]), None);
        assert_eq!(clock(&[""]), None);
    }

    #[test]
    fn every_window_must_be_read_to_say_there_is_no_clock() {
        let (yes, no) = (Some(Clock::Running(5_000)), Some(Clock::NotYet));
        assert_eq!(over_windows(&[no, yes]), yes);
        assert_eq!(over_windows(&[None, yes]), yes);
        assert_eq!(over_windows(&[no, no]), no);
        assert_eq!(over_windows(&[no, None]), None);
        assert_eq!(over_windows(&[]), None);
    }

    #[test]
    fn a_call_nobody_takes_is_unanswered_to_the_end() {
        let mut r = Ringing::default();
        for s in 1..3 {
            r.observe(s * 1_000, Some(Clock::NotYet));
            assert!(!r.unanswered(s * 1_000), "one reading is not enough");
        }
        for s in 3..40 {
            r.observe(s * 1_000, Some(Clock::NotYet));
            assert!(r.unanswered(s * 1_000));
        }
        // Hung up: no meeting window, so no reading, until the recording ends.
        r.observe(41_000, None);
        assert!(r.unanswered(60_000));
        assert_eq!(r.take_rang_until(), None);
    }

    #[test]
    fn an_answered_call_begins_with_the_answer() {
        let mut r = Ringing::default();
        for s in 0..20 {
            r.observe(s * 1_000, Some(Clock::NotYet));
        }
        assert!(r.observe(22_000, Some(Clock::Running(2_000))));
        assert!(!r.observe(23_000, Some(Clock::Running(3_000))), "told once");
        assert!(!r.unanswered(23_000));
        assert_eq!(r.take_rang_until(), Some(18_500));
        assert_eq!(r.take_rang_until(), None);
        // Hung up, and called again within the same recording.
        r.observe(90_000, Some(Clock::NotYet));
        r.observe(92_000, Some(Clock::NotYet));
        assert!(!r.unanswered(92_000));
    }

    #[test]
    fn a_meeting_already_going_loses_nothing() {
        let mut r = Ringing::default();
        r.observe(1_000, Some(Clock::Running(638_000)));
        assert!(!r.unanswered(2_000));
        assert_eq!(r.take_rang_until(), None);
    }

    #[test]
    fn a_clock_whisp_cannot_find_costs_no_meeting() {
        let mut unreadable = Ringing::default();
        let mut gone = Ringing::default();
        let mut captioned = Ringing::default();
        for s in 0..100 {
            unreadable.observe(s * 2_000, None);
            gone.observe(s * 2_000, Some(Clock::NotYet));
            captioned.observe(s * 2_000, Some(Clock::NotYet));
        }
        captioned.spoke();
        assert!(!unreadable.unanswered(30_000), "the window could not be read");
        assert!(!gone.unanswered(LONGEST_MS), "longer than any ringing");
        assert!(!captioned.unanswered(30_000), "Teams' captions showed someone talking");
        // Found only after long: nothing before it was ringing.
        gone.observe(20 * 60_000, Some(Clock::Running(5_000)));
        assert_eq!(gone.take_rang_until(), None);
    }
}
