//! People and channels named in the window in front, as hints for the speech model.
//!
//! "Reply to Anirudh" is said while Anirudh's chat is on screen, and a speech model that expects
//! the name spells it right. A hint also has a price: Whisper sometimes writes a listed word
//! nobody said, mostly when it is an everyday one ("home", "linear"). So buttons and single words
//! are left out, only a few names are taken, and the setting is off until that has been measured
//! (`[agent] screen_names`). The names stay on this Mac: only the speech model gets them.

use std::sync::Mutex;
use std::time::Instant;

use super::policy::{Policy, Verdict};
use super::uiplan::{Node, Scope, Screen};

/// More hints could mean more words that were never said. Measured on 200 made-up commands: 20
/// names got more names right than 10, and neither wrote a name nobody said.
const MOST: usize = 20;

#[derive(Default)]
struct Found {
    /// Which listening these belong to: a slow look at the window before must not count.
    turn: u64,
    words: Vec<String>,
}

static FOUND: Mutex<Found> = Mutex::new(Found { turn: 0, words: Vec::new() });

fn found() -> std::sync::MutexGuard<'static, Found> {
    FOUND.lock().unwrap_or_else(|e| e.into_inner())
}

/// Forgets the names of the window before and, when `on`, reads the one in front in the
/// background. Called as listening starts, so the names are there by the time it ends.
pub fn look(on: bool, policy: &Policy) {
    let turn = {
        let mut f = found();
        f.turn += 1;
        f.words.clear();
        f.turn
    };
    if !on {
        return;
    }
    let policy = policy.clone();
    let started = std::thread::Builder::new().name("whisp-screen-names".into()).spawn(move || {
        let began = Instant::now();
        // Its own view of the screen: a plan at work refers to the elements it last looked at.
        let words = names_in_front(crate::platform::screen().as_ref(), &policy);
        // How many, never which: the log is not for what is on screen.
        log::info!("agent: {} names on screen for the speech model, read in {} ms", words.len(), began.elapsed().as_millis());
        keep(turn, words);
    });
    if let Err(e) = started {
        log::warn!("agent: could not read the names on screen: {e}");
    }
}

fn keep(turn: u64, words: Vec<String>) {
    let mut f = found();
    if f.turn == turn {
        f.words = words;
    }
}

/// The names found so far. Never waits.
pub fn get() -> Vec<String> {
    found().words.clone()
}

fn names_in_front(screen: &dyn Screen, policy: &Policy) -> Vec<String> {
    let Ok(front) = screen.frontmost() else { return Vec::new() };
    if front.to_lowercase().contains("whisp") || matches!(policy.ui_step(&front, "read", "", ""), Verdict::Deny(_)) {
        return Vec::new();
    }
    screen.snapshot(&front, Scope::Window).map(|nodes| names(&nodes)).unwrap_or_default()
}

/// Where names are written. Buttons, tabs and menus name what they do.
const HOLDS_NAMES: &[&str] = &["Window", "StaticText", "Link", "Cell", "Row", "Heading"];

/// The people and channels these elements name, top to bottom.
pub fn names(nodes: &[Node]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in nodes.iter().filter(|n| HOLDS_NAMES.contains(&n.role.as_str())) {
        for text in [&n.title, &n.value] {
            // A window title is several things: "Asha Verma | Microsoft Teams".
            for part in text.split(['|', '\n']).flat_map(|p| p.split(" - ")).flat_map(|p| p.split(" — ")) {
                let Some(name) = channel(part).or_else(|| person(part)) else { continue };
                if !out.iter().any(|o| o.eq_ignore_ascii_case(&name)) {
                    out.push(name);
                }
                if out.len() == MOST {
                    return out;
                }
            }
        }
    }
    out
}

/// "#release-planning", or "release-planning (Channel)" in Slack's window title. A channel of one
/// word ("#general") is an everyday word, which would do more harm than good.
fn channel(text: &str) -> Option<String> {
    let text = text.trim();
    let name = text.strip_prefix('#').or_else(|| text.strip_suffix("(Channel)")).or_else(|| text.strip_suffix("(channel)"))?.trim();
    let parts: Vec<&str> = name.split(['-', '_']).filter(|p| !p.is_empty()).collect();
    let plain = name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'));
    (plain && parts.len() >= 2 && name.chars().count() <= 40).then(|| name.to_owned())
}

/// Words that start headings and labels written like names ("New Message", "Microsoft Teams").
const NOT_NAMES: &[&str] = &[
    "about", "account", "action", "activity", "add", "all", "and", "app", "apps", "archive", "assigned", "attachments", "business", "calendar",
    "calls", "channel", "channels", "chat", "chats", "chrome", "client", "code", "comments", "community", "contact", "contacts", "conversation",
    "copilot", "daily", "dashboard", "data", "deleted", "design", "details", "direct", "document", "documents", "download", "drafts", "edit",
    "email", "engineering", "events", "favorites", "favourites", "file", "files", "focused", "folder", "folders", "for", "general", "get", "google", "group",
    "groups", "help", "home", "in", "inbox", "issue", "issues", "items", "join", "junk", "last", "learn", "list", "mail", "management", "marketing",
    "meeting", "meetings", "member", "members", "mentions", "message", "messages", "microsoft", "more", "my", "new", "next", "no", "notes",
    "notifications", "of", "office", "on", "open", "other", "outlook", "overview", "page", "people", "personal", "pinned", "planning", "posts",
    "previous", "private", "product", "profile", "project", "projects", "pull", "quarterly", "quick", "read", "recent", "release", "reply", "report",
    "request", "requests", "review", "saved", "search", "see", "sent", "settings", "shared", "show", "sign", "slack", "standup", "start", "status",
    "support", "sync", "task", "tasks", "team", "teams", "the", "this", "thread", "threads", "to", "today", "tomorrow", "unread", "up", "update",
    "updates", "view", "weekly", "welcome", "window", "with", "work", "workspace", "yesterday", "you", "your", "january", "february", "march",
    "april", "may", "june", "july", "august", "september", "october", "november", "december", "monday", "tuesday", "wednesday", "thursday",
    "friday", "saturday", "sunday",
];

/// A label that is someone's full name: two or three words, each written like a name, and none
/// that belongs to a heading. "Asha Verma (Design, Acme)" is Asha Verma.
fn person(text: &str) -> Option<String> {
    let text = text.split(" (").next().unwrap_or(text).trim();
    let words: Vec<&str> = text.split_whitespace().collect();
    let like_a_name = |w: &&str| {
        let mut letters = w.chars();
        letters.next().is_some_and(char::is_uppercase)
            && w.chars().count() >= 2
            && w.chars().all(|c| c.is_alphabetic() || matches!(c, '-' | '\'' | '’'))
            && w.chars().any(char::is_lowercase)
            && !NOT_NAMES.contains(&w.to_lowercase().as_str())
    };
    ((2..=3).contains(&words.len()) && words.iter().all(like_a_name)).then(|| words.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::policy::Mode;
    use crate::agent::uiplan::fake::{node, FakeScreen};

    #[test]
    fn people_and_channels_are_taken_and_labels_are_not() {
        let seen = names(&[
            node(0, "Window", "Asha Verma | Microsoft Teams"),
            node(1, "Button", "Rohan Das"),
            node(1, "StaticText", "Meera Iyer (Design, Acme)"),
            node(1, "Link", "#release-planning"),
            node(1, "Row", "Jean-Luc O'Neill"),
            node(1, "StaticText", "asha verma"),
            node(1, "StaticText", "ASHA VERMA"),
            Node { value: "Anirudh Krishnan".into(), ..node(1, "StaticText", "") },
        ]);
        assert_eq!(seen, ["Asha Verma", "Meera Iyer", "release-planning", "Jean-Luc O'Neill", "Anirudh Krishnan"]);
        assert_eq!(names(&[node(0, "Window", "wealth-app (Channel) - Acme - Slack")]), ["wealth-app"]);
    }

    #[test]
    fn everyday_words_are_never_hints() {
        for label in [
            "Home", "Send", "Linear", "Cursor", "#general", "#linear", "New Message", "Direct Messages", "Quarterly Report", "Asha",
            "Asha Verma sent you the plan for Friday", "Friday Standup", "10:30 AM", "", "Google Chrome", "general (Channel)",
        ] {
            assert!(names(&[node(0, "StaticText", label)]).is_empty(), "{label}");
        }
    }

    #[test]
    fn only_a_few_are_taken() {
        let many: Vec<Node> = ('A'..='Z').map(|c| node(0, "StaticText", &format!("{c}sha Verma"))).collect();
        assert_eq!(names(&many).len(), MOST);
    }

    #[test]
    fn password_apps_are_not_read() {
        let policy = Policy::new(Mode::Never, Vec::new(), "/Users/me".into());
        let screen = |front: &str| {
            let s = FakeScreen::new(vec![vec![node(0, "StaticText", "Asha Verma")]], 1);
            *s.front.lock().unwrap() = front.to_owned();
            s
        };
        assert_eq!(names_in_front(&screen("Slack"), &policy), ["Asha Verma"]);
        for off in ["1Password", "Keychain Access", "Whisp"] {
            assert!(names_in_front(&screen(off), &policy).is_empty(), "{off}");
        }
    }

    #[test]
    fn a_late_look_at_the_window_before_does_not_count() {
        let policy = Policy::new(Mode::Risky, Vec::new(), "/Users/me".into());
        look(false, &policy);
        let turn = found().turn;
        keep(turn, vec!["Asha Verma".into()]);
        assert_eq!(get(), ["Asha Verma"]);
        look(false, &policy);
        assert!(get().is_empty(), "forgotten when listening starts again");
        keep(turn, vec!["Asha Verma".into()]);
        assert!(get().is_empty());
    }
}
