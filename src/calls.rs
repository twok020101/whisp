//! Which app a call is on. Teams, Zoom, WhatsApp, Slack and Webex are recognised by the app that
//! holds the microphone; Google Meet and other calls in a browser by the browser holding it
//! while one of its windows shows the call's page. Only window titles are looked at for that,
//! and only while the browser uses the microphone.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::callview::App;

pub const TEAMS: &str = "Teams";

/// What `[meeting] apps` holds unless changed: bundle ID prefixes, and sites for calls in a
/// browser. WhatsApp and FaceTime are left out: calls there are mostly personal.
pub const DEFAULT_APPS: &[&str] = &[
    "com.microsoft.teams",
    "us.zoom",
    "com.tinyspeck.slackmacgap",
    "Cisco-Systems.Spark",
    "com.webex",
    "meet.google.com",
    "teams.microsoft.com",
];

/// Names for the call's title, by the start of the bundle ID (lower case).
const NAMES: &[(&str, &str)] = &[
    ("com.microsoft.teams", TEAMS),
    ("us.zoom", "Zoom"),
    ("net.whatsapp", "WhatsApp"),
    ("com.tinyspeck.slackmacgap", "Slack"),
    ("cisco-systems.spark", "Webex"),
    ("com.webex", "Webex"),
    ("com.cisco.webex", "Webex"),
    ("com.apple.avconferenced", "FaceTime"),
    ("com.apple.facetime", "FaceTime"),
    ("com.hnc.discord", "Discord"),
    ("ru.keepcoder.telegram", "Telegram"),
];

/// Call pages in a browser: the site as written in `apps`, and the call's name.
const SITES: &[(&str, &str)] = &[
    ("meet.google.com", "Google Meet"),
    ("web.whatsapp.com", "WhatsApp"),
    // Not "Teams": the desktop app's window has nothing to say about a call in a browser.
    ("teams.microsoft.com", "Teams (browser)"),
];

/// A browser: how its audio process's bundle ID starts (lower case), and what its processes
/// with windows are called.
#[derive(Debug, PartialEq, Eq)]
pub struct Browser {
    audio: &'static str,
    pub processes: &'static [&'static str],
}

impl Browser {
    /// Whether an app is this browser, by its ID.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn is(&self, app_id: &str) -> bool {
        app_id.to_ascii_lowercase().starts_with(self.audio)
    }
}

/// What a Chromium browser's installed web apps run as.
const WEB_APP: &str = "app_mode_loader";

const BROWSERS: &[Browser] = &[
    Browser { audio: "com.google.chrome", processes: &["Google Chrome", "Google Chrome Beta", "Google Chrome Canary", WEB_APP] },
    Browser { audio: "org.chromium.chromium", processes: &["Chromium", WEB_APP] },
    Browser { audio: "com.brave.browser", processes: &["Brave Browser", WEB_APP] },
    Browser { audio: "com.microsoft.edgemac", processes: &["Microsoft Edge", WEB_APP] },
    Browser { audio: "company.thebrowser.browser", processes: &["Arc"] },
    Browser { audio: "company.thebrowser.dia", processes: &["Dia"] },
    Browser { audio: "com.vivaldi.vivaldi", processes: &["Vivaldi", WEB_APP] },
    Browser { audio: "com.operasoftware.opera", processes: &["Opera"] },
    Browser { audio: "ai.perplexity.comet", processes: &["Comet", WEB_APP] },
    Browser { audio: "org.mozilla.firefox", processes: &["firefox"] },
    // Safari's pages use the microphone through WebKit's shared process.
    Browser { audio: "com.apple.webkit.gpu", processes: &["Safari"] },
];

/// A process using audio, as CoreAudio lists it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioProcess {
    pub object: u32,
    pub pid: i32,
    pub bundle_id: String,
    /// Taking microphone input.
    pub mic: bool,
    /// Playing sound.
    pub sound: bool,
}

/// A watched app that has audio processes, on a call or not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppAudio {
    /// "Teams", "Zoom", "Google Meet", …
    pub app: String,
    pub mic: bool,
    pub sound: bool,
    /// Its CoreAudio process objects.
    pub objects: Vec<u32>,
}

impl AppAudio {
    pub fn is_teams(&self) -> bool {
        self.app == TEAMS
    }

    pub fn source(&self) -> Source {
        Source { objects: self.objects.clone(), teams: self.is_teams(), may_ring: false, app: self.app.clone() }
    }

    /// A call may be starting. Teams uses the microphone only in calls; elsewhere the other side
    /// must be playing too, since a voice note or a call's preview screen is microphone only.
    pub fn starting(&self) -> bool {
        self.mic && (self.sound || self.is_teams())
    }

    /// Once a call is on, it lasts while the app uses the microphone or plays the others: some
    /// apps let go of the microphone while you are muted.
    pub fn lasting(&self) -> bool {
        self.mic || (self.sound && !self.is_teams())
    }
}

/// The calling apps, as CoreAudio (and, for browsers, their window titles) show them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallState {
    pub apps: Vec<AppAudio>,
    pub pids: Vec<i32>,
    pub bundle_ids: Vec<String>,
    /// Programs with a call's shape (microphone and sound at once) that are none of `apps`: an app
    /// whisp doesn't know, or a page whose title it can't see. Never recorded on its own; a
    /// recording started by hand takes it in.
    pub unknown: Vec<u32>,
}

impl CallState {
    /// Adds the programs that may be on a call whisp can't name.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn with_unknown(mut self, processes: &[AudioProcess]) -> Self {
        let any = |of: &AudioProcess, does: fn(&AudioProcess) -> bool| processes.iter().any(|p| p.bundle_id == of.bundle_id && does(p));
        self.unknown = processes
            .iter()
            .filter(|p| !self.bundle_ids.contains(&p.bundle_id) && any(p, |p| p.mic) && any(p, |p| p.sound))
            .map(|p| p.object)
            .collect();
        self
    }

    /// The app a call is on, if one is.
    pub fn on_call(&self) -> Option<&AppAudio> {
        let mut on = self.apps.iter().filter(|a| a.starting());
        let first = on.next()?;
        // Teams can keep the microphone after a meeting; another app's call says more.
        if first.is_teams() { on.next().or(Some(first)) } else { Some(first) }
    }

    /// What a recording started by hand should capture besides the microphone.
    pub fn source(&self) -> Source {
        match self.on_call() {
            Some(a) => a.source(),
            // A Teams call may still be joined: its window says nothing until then.
            None => match self.apps.iter().find(|a| a.is_teams()) {
                Some(teams) => Source { objects: teams.objects.clone(), teams: true, may_ring: false, app: String::new() },
                None => Source { objects: self.unknown.clone(), teams: self.unknown.is_empty(), may_ring: false, app: String::new() },
            },
        }
    }
}

/// Where a recording's call audio comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Source {
    /// The calling app's CoreAudio process objects; empty records the microphone only.
    pub objects: Vec<u32>,
    /// The call is (or may come to be) in the Teams app, whose window says who is there and who
    /// is muted. False during another app's call.
    pub teams: bool,
    /// A Teams call whisp noticed on its own, which may still be ringing (see `ringing`). A
    /// recording asked for by hand is kept whatever happens.
    pub may_ring: bool,
    /// Which app or site it is, as the call is titled; empty when no call was seen.
    pub app: String,
}

impl Source {
    /// Whose window shows the people on the call. With no call seen, one in Teams may still be joined.
    pub fn window(&self) -> App {
        if self.app.is_empty() { App::Teams } else { App::named(&self.app) }
    }
}

/// What the browsers' processes with windows are called.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn browser_processes() -> impl Iterator<Item = &'static str> {
    BROWSERS.iter().flat_map(|b| b.processes).copied()
}

/// How long a browser's call is remembered after its microphone and sound stop.
const FORGET_AFTER: Duration = Duration::from_secs(20);

/// The calls seen in browsers. A call is recognised when its window shows it, then stays known
/// while the browser holds the microphone, whichever tab is in front.
#[derive(Debug, Default)]
pub struct SeenSites(BTreeMap<&'static str, (&'static str, Instant)>);

/// Sorts the processes using audio into the watched apps. `titles` gives a browser's window
/// titles and is asked only when one is needed.
pub fn call_state(
    processes: &[AudioProcess],
    watched: &[String],
    seen: &mut SeenSites,
    titles: impl Fn(&Browser) -> Vec<String>,
    now: Instant,
) -> CallState {
    let mut state = CallState::default();
    let sites: Vec<(&str, &'static str)> =
        SITES.iter().filter(|(site, _)| watched.iter().any(|w| w.trim().eq_ignore_ascii_case(site))).copied().collect();
    let shown = |b: &Browser| {
        let titles = titles(b);
        sites.iter().find(|(site, _)| titles.iter().any(|t| shows_call(t, site))).map(|(_, name)| *name)
    };
    let mut taken: Vec<u32> = Vec::new();
    for b in BROWSERS.iter().filter(|_| !sites.is_empty()) {
        let own: Vec<&AudioProcess> = processes.iter().filter(|p| b.is(&p.bundle_id)).collect();
        let mic = own.iter().any(|p| p.mic);
        let mut sound = own.iter().any(|p| p.sound);
        let known = seen.0.get(b.audio).copied();
        let app = match known {
            Some((app, _)) if mic => app,
            Some((app, last)) => {
                // Muted, perhaps: the call is still on if its page is there and plays. Any other
                // tab's sound is not the call.
                sound = sound && shown(b) == Some(app);
                if !sound {
                    if now.duration_since(last) >= FORGET_AFTER {
                        seen.0.remove(b.audio);
                    }
                    continue;
                }
                app
            }
            None if mic => match shown(b) {
                Some(app) => app,
                None => continue,
            },
            None => continue,
        };
        seen.0.insert(b.audio, (app, now));
        for p in own {
            taken.push(p.object);
            state.add(app, p, mic, sound);
        }
    }
    for p in processes.iter().filter(|p| !taken.contains(&p.object)) {
        let id = p.bundle_id.to_ascii_lowercase();
        if let Some(entry) = watched.iter().map(|w| w.trim()).find(|w| !w.is_empty() && id.starts_with(&w.to_ascii_lowercase())) {
            state.add(&app_name(&id, entry), p, p.mic, p.sound);
        }
    }
    state
}

impl CallState {
    fn add(&mut self, app: &str, p: &AudioProcess, mic: bool, sound: bool) {
        let i = self.apps.iter().position(|a| a.app == app).unwrap_or_else(|| {
            self.apps.push(AppAudio { app: app.to_owned(), ..Default::default() });
            self.apps.len() - 1
        });
        let a = &mut self.apps[i];
        a.mic |= mic;
        a.sound |= sound;
        a.objects.push(p.object);
        self.pids.push(p.pid);
        if !self.bundle_ids.contains(&p.bundle_id) {
            self.bundle_ids.push(p.bundle_id.clone());
        }
    }
}

/// What to call an app: its usual name, or the last part of what the user wrote.
fn app_name(id: &str, entry: &str) -> String {
    NAMES
        .iter()
        .find(|(prefix, _)| id.starts_with(prefix))
        .map(|(_, name)| (*name).to_owned())
        .unwrap_or_else(|| entry.trim_end_matches('.').rsplit('.').next().unwrap_or(entry).to_owned())
}

/// Whether a browser window's title is that of a call page on `site`.
pub fn shows_call(title: &str, site: &str) -> bool {
    // WhatsApp starts its title with an invisible direction mark; both count unread messages.
    let t = title.replace(['\u{200e}', '\u{200f}'], "").replace(['–', '—'], "-").to_lowercase();
    let mut t = t.trim();
    if let Some((count, rest)) = t.strip_prefix('(').and_then(|r| r.split_once(')')) {
        if count.chars().all(|c| c.is_ascii_digit() || c == '+') {
            t = rest.trim_start();
        }
    }
    match site {
        // "Meet - abc-defg-hij" or "Meet - Weekly sync"; the home page is "Google Meet". The
        // installed app puts its own name in front.
        "meet.google.com" => t.strip_prefix("google meet - ").unwrap_or(t).starts_with("meet - "),
        "teams.microsoft.com" => t.contains("| microsoft teams"),
        // The page's title is "WhatsApp" alone; what a browser adds follows a dash.
        "web.whatsapp.com" => {
            let mut parts = t.split(" - ").map(str::trim);
            matches!(parts.next(), Some("whatsapp" | "whatsapp web"))
                && parts.next().is_none_or(|p| {
                    p.contains("recording") || p.contains("audio") || BROWSERS.iter().flat_map(|b| b.processes).any(|n| p == n.to_lowercase())
                })
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(object: u32, bundle_id: &str, mic: bool, sound: bool) -> AudioProcess {
        AudioProcess { object, pid: object as i32, bundle_id: bundle_id.into(), mic, sound }
    }

    /// The default apps, with WhatsApp switched on.
    fn watched() -> Vec<String> {
        DEFAULT_APPS.iter().chain(&["net.whatsapp", "web.whatsapp.com"]).map(|s| (*s).to_owned()).collect()
    }

    fn state(processes: &[AudioProcess]) -> CallState {
        call_state(processes, &watched(), &mut SeenSites::default(), |_| Vec::new(), Instant::now())
    }

    #[test]
    fn each_app_is_known_by_name() {
        for (id, name) in [
            ("com.microsoft.teams2.modulehost", "Teams"),
            ("us.zoom.xos", "Zoom"),
            ("net.whatsapp.WhatsApp", "WhatsApp"),
            ("com.tinyspeck.slackmacgap.helper", "Slack"),
            ("Cisco-Systems.Spark", "Webex"),
        ] {
            let s = state(&[p(1, id, true, true)]);
            assert_eq!(s.on_call().map(|a| a.app.as_str()), Some(name), "{id}");
        }
        assert_eq!(state(&[p(1, "com.spotify.client", false, true)]), CallState::default());
        assert_eq!(state(&[p(1, "com.apple.avconferenced", true, true)]), CallState::default(), "FaceTime only when added");
        let personal = call_state(&[p(1, "net.whatsapp.WhatsApp", true, true)], &crate::config::Config::default().meeting.apps, &mut SeenSites::default(), |_| Vec::new(), Instant::now());
        assert_eq!(personal, CallState::default(), "WhatsApp too");
        let own = call_state(&[p(1, "org.example.Talk.helper", true, true)], &["org.example.Talk".into()], &mut SeenSites::default(), |_| Vec::new(), Instant::now());
        assert_eq!(own.apps[0].app, "Talk");
    }

    #[test]
    fn a_voice_note_is_not_a_call() {
        let s = state(&[p(1, "net.whatsapp.WhatsApp", true, false)]);
        assert_eq!(s.on_call(), None);
        assert!(s.source().objects.is_empty());
        assert!(state(&[p(1, "com.microsoft.teams2", true, false)]).on_call().is_some(), "Teams: the microphone is enough");
    }

    #[test]
    fn a_call_whisp_cannot_name_is_taken_in_by_hand_only() {
        let processes = [p(1, "com.google.Chrome", true, true), p(2, "spotify", false, true), p(3, "obs", true, false)];
        let s = state(&processes).with_unknown(&processes);
        assert_eq!(s.on_call(), None, "its title says no call");
        assert_eq!(s.source(), Source { objects: vec![1], teams: false, may_ring: false, app: String::new() });
        let processes = [p(1, "us.zoom.xos", true, true)];
        assert!(state(&processes).with_unknown(&processes).unknown.is_empty());
    }

    #[test]
    fn helpers_of_one_app_count_together() {
        let s = state(&[p(1, "us.zoom.xos", true, false), p(2, "us.zoom.CptHost", false, true)]);
        assert_eq!(s.apps.len(), 1);
        assert_eq!(s.on_call().unwrap().objects, vec![1, 2]);
    }

    #[test]
    fn another_call_wins_over_teams_holding_the_microphone() {
        let s = state(&[p(1, "com.microsoft.teams2", true, false), p(2, "us.zoom.xos", true, true)]);
        assert_eq!(s.on_call().unwrap().app, "Zoom");
        assert_eq!(s.source(), Source { objects: vec![2], teams: false, may_ring: false, app: "Zoom".into() });
    }

    #[test]
    fn meet_is_seen_once_and_kept_whichever_tab_is_in_front() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut seen = SeenSites::default();
        let on = [p(7, "com.google.Chrome.helper", true, true)];
        let mut go = |ps: &[AudioProcess], title: &str, s| {
            let titles = vec![title.to_owned()];
            call_state(ps, &watched(), &mut seen, |_| titles.clone(), at(s)).on_call().map(|a| a.app.clone())
        };
        assert_eq!(go(&on, "Voice search - Google Chrome", 0), None, "the browser's microphone alone is not a call");
        assert_eq!(go(&on, "Meet - abc-defg-hij - Google Chrome", 2).as_deref(), Some("Google Meet"));
        assert_eq!(go(&on, "Inbox - Google Chrome", 4).as_deref(), Some("Google Meet"));
        let off = [p(7, "com.google.Chrome.helper", false, false)];
        assert_eq!(go(&off, "Inbox - Google Chrome", 6), None);
        assert_eq!(go(&on, "Inbox - Google Chrome", 10).as_deref(), Some("Google Meet"), "a short gap");
        assert_eq!(go(&off, "Inbox - Google Chrome", 31), None);
        assert_eq!(go(&on, "Voice search - Google Chrome", 33), None, "forgotten after the call");
    }

    #[test]
    fn a_muted_meet_lasts_while_its_page_plays_but_music_does_not_keep_it() {
        let now = Instant::now();
        let mut seen = SeenSites::default();
        let mut go = |mic, title: &str| {
            let titles = vec![title.to_owned()];
            call_state(&[p(7, "com.google.Chrome.helper", mic, true)], &watched(), &mut seen, |_| titles.clone(), now)
                .apps
                .first()
                .is_some_and(AppAudio::lasting)
        };
        assert!(go(true, "Meet – Weekly sync"));
        assert!(go(false, "Meet – Weekly sync"));
        assert!(!go(false, "Some song - YouTube"));
    }

    #[test]
    fn sites_can_be_left_out() {
        let only_teams = vec!["com.microsoft.teams".to_owned()];
        let s = call_state(
            &[p(7, "com.google.Chrome.helper", true, true)],
            &only_teams,
            &mut SeenSites::default(),
            |_| panic!("no window is looked at"),
            Instant::now(),
        );
        assert_eq!(s, CallState::default());
    }

    #[test]
    fn call_pages_by_title() {
        for t in ["Meet - abc-defg-hij", "Meet – Weekly sync - Google Chrome – Work", "Google Meet - Meet - abc-defg-hij"] {
            assert!(shows_call(t, "meet.google.com"), "{t}");
        }
        for t in ["Google Meet", "Meeting notes - Google Docs", "How to use Meet - Help"] {
            assert!(!shows_call(t, "meet.google.com"), "{t}");
        }
        for t in ["WhatsApp", "(3) \u{200e}WhatsApp - Google Chrome", "WhatsApp - Microphone recording - Google Chrome"] {
            assert!(shows_call(t, "web.whatsapp.com"), "{t}");
        }
        assert!(!shows_call("WhatsApp - Wikipedia - Google Chrome", "web.whatsapp.com"));
        assert!(shows_call("(1) Weekly sync | Microsoft Teams - Google Chrome", "teams.microsoft.com"));
    }
}
