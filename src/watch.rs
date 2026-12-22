//! When a call starts and ends, from the calling app's microphone use and, when it can be
//! read, its window. Teams can keep the microphone open after a meeting ends; its window then
//! no longer shows the meeting's controls, and that ends the recording.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::calls::{AppAudio, CallState, TEAMS};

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

/// What the recorder should do about the calls it sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Record this app's call.
    Start(AppAudio),
    Stop,
    Nothing,
}

/// Looks this many times in a row must show a call before it is recorded (Teams: one), so a
/// sound played as a voice note starts is not taken for one.
const SURE_AFTER: u32 = 2;

/// One [`CallWatch`] per calling app, so Teams holding the microphone after a meeting doesn't
/// hide a Zoom call.
#[derive(Debug)]
pub struct Watches {
    end_after: Duration,
    apps: BTreeMap<String, (CallWatch, u32)>,
    /// The calls seen at the next look are left alone too.
    dismiss_next: bool,
}

impl Watches {
    pub fn new(end_after: Duration) -> Self {
        Self { end_after, apps: BTreeMap::new(), dismiss_next: false }
    }

    /// `recording`: the app whose call is being recorded. `teams_window`: whether the Teams
    /// window shows a meeting.
    pub fn step(&mut self, state: &CallState, recording: Option<&str>, teams_window: Option<bool>, now: Instant) -> Action {
        for a in &state.apps {
            let (watch, _) = self.apps.entry(a.app.clone()).or_insert_with(|| (CallWatch::new(self.end_after), 0));
            if self.dismiss_next {
                watch.dismiss();
            }
        }
        self.dismiss_next = false;
        let mut action = Action::Nothing;
        for (app, (watch, looks)) in &mut self.apps {
            let audio = state.apps.iter().find(|a| a.app == *app);
            *looks = if audio.is_some_and(AppAudio::starting) { *looks + 1 } else { 0 };
            let window = if app == TEAMS { teams_window } else { None };
            let step = watch.step(recording == Some(app), audio.is_some_and(AppAudio::lasting), window, now);
            match (step, audio) {
                (Step::Start, Some(a)) if recording.is_none() && action == Action::Nothing && *looks >= if a.is_teams() { 1 } else { SURE_AFTER } => {
                    action = Action::Start(a.clone());
                }
                (Step::Stop, _) => action = Action::Stop,
                _ => {}
            }
        }
        action
    }

    /// This app's recording was stopped by hand: leave its call alone until it ends.
    pub fn dismiss(&mut self, app: &str) {
        if let Some((w, _)) = self.apps.get_mut(app) {
            w.dismiss();
        }
    }

    /// Whatever call is on now is part of another recording: leave each alone until it ends.
    pub fn dismiss_all(&mut self) {
        self.dismiss_next = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(apps: &[(&str, bool, bool)]) -> CallState {
        let apps = apps.iter().map(|(app, mic, sound)| AppAudio { app: (*app).into(), mic: *mic, sound: *sound, objects: vec![1] }).collect();
        CallState { apps, ..Default::default() }
    }

    fn started(a: &Action) -> Option<&str> {
        match a {
            Action::Start(a) => Some(&a.app),
            _ => None,
        }
    }

    #[test]
    fn a_whatsapp_call_is_recorded_from_start_to_end() {
        let t0 = Instant::now();
        let mut w = Watches::new(END);
        assert_eq!(w.step(&on(&[("WhatsApp", true, false)]), None, None, at(t0, 0)), Action::Nothing, "a voice note");
        assert_eq!(w.step(&on(&[("WhatsApp", true, true)]), None, None, at(t0, 2)), Action::Nothing, "seen once");
        assert_eq!(started(&w.step(&on(&[("WhatsApp", true, true)]), None, None, at(t0, 4))), Some("WhatsApp"));
        let rec = Some("WhatsApp");
        assert_eq!(w.step(&on(&[("WhatsApp", false, true)]), rec, None, at(t0, 60)), Action::Nothing, "muted");
        assert_eq!(w.step(&on(&[("WhatsApp", false, true)]), rec, None, at(t0, 120)), Action::Nothing);
        assert_eq!(w.step(&on(&[]), rec, None, at(t0, 122)), Action::Nothing);
        assert_eq!(w.step(&on(&[]), rec, None, at(t0, 142)), Action::Stop);
    }

    #[test]
    fn a_call_taken_during_a_room_meeting_is_left_alone_after_it() {
        let t0 = Instant::now();
        let mut w = Watches::new(END);
        let zoom = on(&[("Zoom", true, true)]);
        w.dismiss_all(); // Zoom was never seen before the room meeting ended
        for s in [0, 2, 4] {
            assert_eq!(w.step(&zoom, None, None, at(t0, s)), Action::Nothing);
        }
        w.step(&on(&[]), None, None, at(t0, 60));
        w.step(&zoom, None, None, at(t0, 90));
        assert_eq!(started(&w.step(&zoom, None, None, at(t0, 92))), Some("Zoom"), "the next call");
    }

    #[test]
    fn teams_left_on_the_microphone_does_not_hide_a_zoom_call() {
        let t0 = Instant::now();
        let mut w = Watches::new(END);
        let both = on(&[("Teams", true, false), ("Zoom", true, true)]);
        w.step(&both, None, Some(false), at(t0, 0));
        assert_eq!(started(&w.step(&both, None, Some(false), at(t0, 2))), Some("Zoom"));
        // Teams letting go does not end the Zoom recording.
        assert_eq!(w.step(&on(&[("Zoom", true, true)]), Some("Zoom"), None, at(t0, 40)), Action::Nothing);
    }

    #[test]
    fn a_call_stopped_by_hand_is_left_alone_while_another_can_start() {
        let t0 = Instant::now();
        let mut w = Watches::new(END);
        let zoom = on(&[("Zoom", true, true)]);
        w.step(&zoom, None, None, at(t0, 0));
        assert_eq!(started(&w.step(&zoom, None, None, at(t0, 2))), Some("Zoom"));
        w.dismiss("Zoom");
        assert_eq!(w.step(&zoom, None, None, at(t0, 4)), Action::Nothing);
        let teams = on(&[("Zoom", true, true), ("Teams", true, false)]);
        assert_eq!(started(&w.step(&teams, None, Some(true), at(t0, 6))), Some("Teams"));
    }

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
