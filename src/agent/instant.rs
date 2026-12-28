//! Requests whisp does at once, without the model.
//!
//! "Open Chrome", "next tab", "scroll down" or the exact name of a menu command need no
//! thinking: a rule reads them and whisp acts in a few milliseconds, where a round trip to the
//! model takes seconds. Only what is certain is done here. Anything that could be read two
//! ways, names two things, or that the safety rules would ask about first goes to the model
//! as before. The errands of every day (`everyday`) are the exception to the last: they bring
//! their own question.

use std::time::Instant;

use serde_json::json;

use super::everyday::{said, Errand};
use super::policy::Verdict;
use super::projects::squash;
use super::tools::{Toolbox, DECLINED};
use super::uiplan::{Act, Node, Scope};

/// What a request is, when a rule can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Quick {
    /// Bring this app to the front, starting it if needed. The name is as spoken.
    Open(String),
    /// A key combination for the app in front. `browser`: only when that app is a browser.
    Keys { combo: &'static str, browser: bool },
    /// Maybe the name of a menu command of the app in front: these words, in order.
    Menu(Vec<String>),
    /// Everyday errands with ready-made steps: a song, a file, a message to one person.
    Errand(Errand),
}

/// What was done, for the record and for the model's next turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    pub what: String,
    /// What to tell them, when they can't see or hear the result.
    pub say: String,
    /// They said no, or nothing, when asked: nothing went out.
    pub declined: bool,
    /// It went through a tool, which has put it in the activity already.
    pub kept: bool,
}

/// How a request went that a rule took on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ran {
    Done(Done),
    /// Begun, and it needs thought now: what was tried and what came of it, for the model.
    Tried(String),
}

const LEAD: &[&str] = &["hey", "ok", "okay", "please", "can you", "could you", "would you", "will you", "just", "kindly", "now"];
const TRAIL: &[&str] = &["please", "for me", "right now", "now", "thanks", "thank you", "quickly"];

/// Whole requests that are one key combination.
const PHRASES: &[(&[&str], &str, bool)] = &[
    (&["new tab", "open new tab", "open a new tab", "open another tab"], "cmd+t", true),
    (&["close tab", "close this tab", "close the tab"], "cmd+w", true),
    (&["next tab", "go to next tab", "go to the next tab"], "ctrl+tab", true),
    (&["previous tab", "go to previous tab", "go to the previous tab"], "ctrl+shift+tab", true),
    (&["reload", "refresh", "reload page", "reload the page", "reload this page", "refresh page", "refresh the page", "refresh this page"], "cmd+r", true),
    (&["go back", "go back a page"], "cmd+[", true),
    (&["go forward", "go forward a page"], "cmd+]", true),
    (&["zoom in"], "cmd+=", true),
    (&["zoom out"], "cmd+-", true),
    (&["scroll down", "page down", "scroll down a bit"], "pagedown", false),
    (&["scroll up", "page up", "scroll up a bit"], "pageup", false),
    (&["scroll to top", "scroll to the top", "go to the top"], "home", false),
    (&["scroll to bottom", "scroll to the bottom", "go to the bottom"], "end", false),
];

const OPEN_VERBS: &[&str] = &["open up ", "open ", "launch ", "switch to ", "go to ", "bring up "];
/// "Chrome kholo", "Chrome khol do": the verb comes last.
const OPEN_ENDINGS: &[&str] = &[" kholo", " khol do", " open karo", " खोलो", " खोल दो"];
/// A request with one of these words asks for more than one thing.
const JOINERS: &[&str] = &["and", "then", "in", "on", "with", "to", "for", "from", "aur", "phir"];
const MENU_CHOOSERS: &[&str] = &["choose", "select", "pick", "click", "press", "hit", "use", "run"];
const ARTICLES: &[&str] = &["the", "a", "an"];
const BROWSERS: &[&str] = &["safari", "chrome", "chromium", "edge", "brave", "arc", "firefox", "vivaldi", "opera", "browser"];

/// Lowercase words only, with the polite words around the request taken off.
fn plain(text: &str) -> String {
    let lower: String = text.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    let mut s = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    loop {
        let before = s.len();
        for lead in LEAD {
            if let Some(rest) = s.strip_prefix(&format!("{lead} ")) {
                s = rest.to_owned();
            }
        }
        for trail in TRAIL {
            if let Some(rest) = s.strip_suffix(&format!(" {trail}")) {
                s = rest.to_owned();
            }
        }
        if s.len() == before {
            return s;
        }
    }
}

/// The name of the thing to open, without "the", "my" and "app".
fn app_words(rest: &str) -> Option<String> {
    let mut words: Vec<&str> = rest.split_whitespace().collect();
    while words.first().is_some_and(|w| ["the", "my"].contains(w)) {
        words.remove(0);
    }
    while words.last().is_some_and(|w| ["app", "application"].contains(w)) {
        words.pop();
    }
    if words.is_empty() || words.len() > 4 || words.iter().any(|w| JOINERS.contains(w)) {
        return None;
    }
    Some(words.join(" "))
}

/// Reads a request. `None` when no rule fits: the model decides.
pub fn parse(text: &str) -> Option<Quick> {
    // "Can you play…?" is no question.
    if let Some(errand) = said::read(text) {
        return Some(Quick::Errand(errand));
    }
    // A question wants an answer, never a key press.
    if text.contains('?') {
        return None;
    }
    let said = plain(text);
    if said.is_empty() {
        return None;
    }
    for (phrases, combo, browser) in PHRASES {
        if phrases.contains(&said.as_str()) {
            return Some(Quick::Keys { combo, browser: *browser });
        }
    }
    for verb in OPEN_VERBS {
        if let Some(rest) = said.strip_prefix(verb) {
            return app_words(rest).map(Quick::Open);
        }
    }
    for ending in OPEN_ENDINGS {
        if let Some(rest) = said.strip_suffix(ending) {
            return app_words(rest).map(Quick::Open);
        }
    }
    let mut words: Vec<String> = said.split_whitespace().map(str::to_owned).collect();
    if words.len() > 1 && MENU_CHOOSERS.contains(&words[0].as_str()) {
        words.remove(0);
    }
    words.retain(|w| !ARTICLES.contains(&w.as_str()));
    if words.is_empty() || words.len() > 6 {
        return None;
    }
    Some(Quick::Menu(words))
}

/// Whether a rule knows what these words ask for. A menu command is only a guess until the
/// menus are read, so it doesn't count.
pub fn by_rule(text: &str) -> bool {
    matches!(parse(text), Some(Quick::Open(_) | Quick::Keys { .. } | Quick::Errand(_)))
}

/// The one installed app a spoken name means, or `None` when it could be several or none.
/// The words must be the app's name or whole words of it ("Chrome" for Google Chrome): a name
/// that only sounds similar is left to the model.
pub fn app_named(names: &[String], spoken: &str) -> Option<String> {
    let want = squash(spoken);
    if let Some(exact) = names.iter().find(|n| squash(n) == want) {
        return Some(exact.clone());
    }
    let words = |s: &str| -> Vec<String> { s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect() };
    let asked = words(spoken);
    let hits: Vec<&String> = names.iter().filter(|n| asked.iter().all(|w| words(n).contains(w))).collect();
    match hits.as_slice() {
        [one] => Some((*one).clone()),
        // "Chrome" is Google Chrome and "Teams" is Microsoft Teams, whatever else has the word.
        many => many.iter().find(|n| ["google", "microsoft", "apple"].iter().any(|v| squash(n) == format!("{v}{want}"))).map(|n| (*n).clone()),
    }
}

/// The menu command these words name: a single item with exactly that title, outside the Apple
/// menu, that opens no submenu.
pub fn menu_command<'a>(nodes: &'a [Node], words: &[String]) -> Option<&'a Node> {
    let title_words = |title: &str| -> Vec<String> {
        let lower: String = title.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
        lower.split_whitespace().filter(|w| !ARTICLES.contains(w)).map(str::to_owned).collect()
    };
    let mut bar_items = 0;
    let mut hits = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        if n.role == "MenuBarItem" {
            bar_items += 1;
            continue;
        }
        // The first menu is the Apple menu: Restart, Shut Down, Log Out.
        if bar_items < 2 || n.role != "MenuItem" || n.title.is_empty() {
            continue;
        }
        let opens_submenu = nodes.get(i + 1).is_some_and(|next| next.depth > n.depth);
        if !opens_submenu && title_words(&n.title) == words {
            hits.push(n);
        }
    }
    (hits.len() == 1).then(|| hits[0])
}

/// The app a request starts by opening, when more follows: "open Chrome and search for…".
/// `None` when it does not start that way.
pub fn opens_first(text: &str) -> Option<String> {
    let said = plain(text);
    let rest = OPEN_VERBS.iter().find_map(|verb| said.strip_prefix(verb))?;
    let words: Vec<&str> = rest.split_whitespace().collect();
    let end = words.iter().position(|w| ["and", "then", "aur", "phir"].contains(w))?;
    app_words(&words[..end].join(" "))
}

/// Opens the app these spoken words name, when it is certain which one that is.
pub fn open_app(spoken: &str, tools: &Toolbox) -> Option<Done> {
    let target = if tools.names_job(spoken) {
        spoken.to_owned()
    } else {
        let names: Vec<String> = tools.apps.read().map(|a| a.apps.iter().map(|x| x.name.clone()).collect()).unwrap_or_default();
        app_named(&names, spoken)?
    };
    let out = tools.call("open", &json!({ "target": target }));
    if out.error {
        log::info!("agent: could not open {target} by rule ({}), so the model decides", crate::logfile::private(out.text.lines().next().unwrap_or("")));
        return None;
    }
    Some(Done { kept: true, ..done(out.text.lines().next().unwrap_or("").to_owned()) })
}

fn done(what: String) -> Done {
    Done { what, say: String::new(), declined: false, kept: false }
}

/// Runs an errand the way the model would, through the same tool and its checks.
fn errand(errand: &Errand, tools: &Toolbox) -> Ran {
    let input = serde_json::to_value(errand).unwrap_or_default();
    let out = tools.call("everyday", &input);
    // Said while it ran, or "no, make it Thursday": that needs the model, whatever came of it.
    let more = out.text.contains("<meanwhile>");
    if !out.error && !more {
        let (what, say) = out.text.split_once("\nSay: ").unwrap_or((&out.text, ""));
        return Ran::Done(Done { say: say.trim().to_owned(), kept: true, ..done(what.trim().to_owned()) });
    }
    let declined = [DECLINED, "Not done: nobody answered"].iter().any(|s| out.text.starts_with(s));
    if declined && !more {
        return Ran::Done(Done { declined: true, kept: true, ..done(out.text) });
    }
    Ran::Tried(format!("whisp {} with `everyday` {input}. {}: {}", if out.error { "already tried this" } else { "already did this" }, if out.error { "It stopped" } else { "Result" }, out.text))
}

fn is_browser(app: &str) -> bool {
    let app = app.to_lowercase();
    BROWSERS.iter().any(|b| app.contains(b))
}

/// Does the request if a rule covers it and nothing about it needs a question. `None` leaves
/// it to the model, with nothing done.
pub fn run(text: &str, tools: &Toolbox) -> Option<Ran> {
    let started = Instant::now();
    let quick = parse(text)?;
    let ran = match &quick {
        Quick::Errand(e) => match errand(e, tools) {
            Ran::Done(done) => done,
            tried => {
                log::info!("agent: an errand by rule needs the model after {} ms", started.elapsed().as_millis());
                return Some(tried);
            }
        },
        Quick::Open(spoken) => open_app(spoken, tools)?,
        Quick::Keys { combo, browser } => {
            let front = front_app(tools)?;
            if *browser && !is_browser(&front) {
                return None;
            }
            if tools.policy.ui_keys(&front, combo, false) != Verdict::Allow {
                return None;
            }
            tools.screen.keys(combo).ok()?;
            done(format!("pressed {combo} in {front}"))
        }
        Quick::Menu(words) => {
            let front = front_app(tools)?;
            let nodes = tools.screen.snapshot(&front, Scope::Menubar).ok()?;
            let Some(item) = menu_command(&nodes, words) else {
                log::info!("agent: no menu command \"{}\" in {front} (looked for {} ms)", crate::logfile::private(words.join(" ")), started.elapsed().as_millis());
                return None;
            };
            // Send, Delete, Empty Trash and the like are never done from here: the model's
            // route asks the user first.
            if tools.policy.ui_step(&front, "menu", &item.role, &item.title) != Verdict::Allow {
                return None;
            }
            tools.screen.perform(&front, item.id, &Act::Press).ok()?;
            done(format!("chose the menu command \"{}\" in {front}", item.title))
        }
    };
    log::info!("agent: {} by rule, without the model, in {} ms", crate::logfile::private(&ran.what), started.elapsed().as_millis());
    Some(Ran::Done(ran))
}

/// Whether `run` would do this. It is only looked up, and nothing is done.
pub fn knows(text: &str, tools: &Toolbox) -> bool {
    match parse(text) {
        Some(Quick::Menu(words)) => front_app(tools).and_then(|front| tools.screen.snapshot(&front, Scope::Menubar).ok()).is_some_and(|nodes| menu_command(&nodes, &words).is_some()),
        quick => quick.is_some(),
    }
}

/// The app in front, unless it is whisp's own window: keys and menus are for the user's app.
fn front_app(tools: &Toolbox) -> Option<String> {
    let front = tools.screen.frontmost().ok()?;
    (!front.to_lowercase().contains("whisp")).then_some(front)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::appmap::App;
    use crate::agent::tools::testing::bench;
    use crate::agent::uiplan::fake::{node, FakeScreen};
    use std::sync::Arc;

    fn open(s: &str) -> Option<Quick> {
        Some(Quick::Open(s.into()))
    }

    #[test]
    fn opening_an_app_is_read_however_it_is_asked() {
        assert_eq!(parse("Open Chrome."), open("chrome"));
        assert_eq!(parse("Hey, can you open up the Outlook app, please?".trim_end_matches('?')), open("outlook"));
        assert_eq!(parse("switch to VS Code"), open("vs code"));
        assert_eq!(parse("Chrome kholo"), open("chrome"));
        assert_eq!(parse("Outlook खोलो"), open("outlook"));
        assert_eq!(parse("okay launch my mail now"), open("mail"));
    }

    #[test]
    fn requests_with_more_to_them_go_to_the_model() {
        assert_eq!(parse("open Outlook and check unread"), None);
        assert_eq!(parse("open the email from Asha"), None);
        assert_eq!(parse("open the file I was working on yesterday evening"), None);
        assert_eq!(parse("is Chrome open?"), None);
        assert_eq!(parse("draft an email to Priya about the release on Friday please"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn an_app_named_first_can_be_opened_before_the_rest_is_said() {
        assert_eq!(opens_first("Open Chrome and search for flights to Pune").as_deref(), Some("chrome"));
        assert_eq!(opens_first("open up the Outlook app and").as_deref(), Some("outlook"));
        // The whole request, a file, or nothing to open.
        assert_eq!(opens_first("open Chrome"), None);
        assert_eq!(opens_first("open the email from Asha and reply"), None);
        assert_eq!(opens_first("search for flights and open Chrome"), None);
    }

    #[test]
    fn tab_and_scroll_commands_are_keys() {
        assert_eq!(parse("Next tab."), Some(Quick::Keys { combo: "ctrl+tab", browser: true }));
        assert_eq!(parse("open a new tab"), Some(Quick::Keys { combo: "cmd+t", browser: true }));
        assert_eq!(parse("Scroll down, please."), Some(Quick::Keys { combo: "pagedown", browser: false }));
        assert_eq!(parse("reload this page"), Some(Quick::Keys { combo: "cmd+r", browser: true }));
    }

    #[test]
    fn anything_short_may_be_a_menu_command() {
        assert_eq!(parse("Export as PDF"), Some(Quick::Menu(vec!["export".into(), "as".into(), "pdf".into()])));
        assert_eq!(parse("click New Note"), Some(Quick::Menu(vec!["new".into(), "note".into()])));
    }

    #[test]
    fn only_a_sure_app_name_counts() {
        let names: Vec<String> = ["Google Chrome", "Chrome Remote Desktop", "Microsoft Outlook", "Microsoft Teams", "Notes", "Microsoft OneNote", "Visual Studio Code", "Xcode", "System Settings", "Safari", "YouTube Music", "Music", "Android Studio"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let app = |s: &str| app_named(&names, s);
        assert_eq!(app("chrome").as_deref(), Some("Google Chrome"));
        assert_eq!(app("outlook").as_deref(), Some("Microsoft Outlook"));
        assert_eq!(app("teams").as_deref(), Some("Microsoft Teams"));
        assert_eq!(app("notes").as_deref(), Some("Notes"));
        assert_eq!(app("settings").as_deref(), Some("System Settings"));
        assert_eq!(app("youtube music").as_deref(), Some("YouTube Music"));
        assert_eq!(app("music").as_deref(), Some("Music"));
        assert_eq!(app("code").as_deref(), Some("Visual Studio Code"));
        // Two apps have the word and neither is the obvious one.
        assert_eq!(app("studio"), None);
        // A project, not an app.
        assert_eq!(app("wakanda"), None);
        // Close to Safari, but not its name: not sure enough.
        assert_eq!(app("safaris park"), None);
    }

    fn menus() -> Vec<Node> {
        vec![
            node(0, "MenuBar", ""),
            node(1, "MenuBarItem", "Apple"),
            node(2, "Menu", ""),
            node(3, "MenuItem", "Restart…"),
            node(1, "MenuBarItem", "File"),
            node(2, "Menu", ""),
            node(3, "MenuItem", "New Note"),
            node(3, "MenuItem", "Export as PDF…"),
            node(3, "MenuItem", "Share"),
            node(4, "Menu", ""),
            node(5, "MenuItem", "Mail"),
            node(3, "MenuItem", "Delete Note"),
            node(3, "MenuItem", "Empty Trash…"),
            node(1, "MenuBarItem", "Message"),
            node(2, "Menu", ""),
            node(3, "MenuItem", "Send"),
            node(1, "MenuBarItem", "View"),
            node(2, "Menu", ""),
            node(3, "MenuItem", "Actual Size"),
            node(1, "MenuBarItem", "Window"),
            node(2, "Menu", ""),
            node(3, "MenuItem", "Actual Size"),
            node(3, "MenuItem", "Minimize"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, n)| Node { id: i, ..n })
        .collect()
    }

    fn words(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn a_menu_command_is_found_by_its_exact_name_only() {
        let m = menus();
        assert_eq!(menu_command(&m, &words("export as pdf")).map(|n| n.title.as_str()), Some("Export as PDF…"));
        assert_eq!(menu_command(&m, &words("new note")).map(|n| n.title.as_str()), Some("New Note"));
        // Part of a name, a menu that opens another, the Apple menu, and a name two menus have.
        assert!(menu_command(&m, &words("export")).is_none());
        assert!(menu_command(&m, &words("share")).is_none());
        assert!(menu_command(&m, &words("restart")).is_none());
        assert!(menu_command(&m, &words("actual size")).is_none());
    }

    fn with_apps(name: &str, screen: Arc<FakeScreen>) -> crate::agent::tools::testing::Bench {
        let b = bench(name, true, screen);
        b.tools.apps.write().unwrap().apps = ["Google Chrome", "Notes"]
            .iter()
            .map(|n| App { name: n.to_string(), path: format!("/Applications/{n}.app").into(), chrome_app: false, scriptable: false })
            .collect();
        b
    }

    #[test]
    fn simple_requests_are_done_and_risky_ones_are_left_alone() {
        let screen = Arc::new(FakeScreen::new(vec![menus()], 1));
        let b = with_apps("instant", screen.clone());
        // An app that is installed opens; one that is not is the model's to work out. (On a
        // Mac the `open` tool is real, and a test must not start apps on someone's machine.)
        if !cfg!(target_os = "macos") {
            let opened = run("open Chrome", &b.tools).expect("opens");
            assert!(matches!(&opened, Ran::Done(d) if d.what.contains("Google Chrome")), "{opened:?}");
        }
        assert!(run("open Wakanda", &b.tools).is_none());
        // The fake screen's front app is Finder: no browser, so no tab keys; scrolling is fine.
        assert!(run("next tab", &b.tools).is_none());
        assert!(run("scroll down", &b.tools).is_some());
        // A menu command by name is chosen; sending and deleting never are, and nobody is asked.
        assert!(run("export as PDF", &b.tools).is_some());
        assert!(run("send", &b.tools).is_none());
        assert!(run("delete note", &b.tools).is_none());
        assert!(run("empty trash", &b.tools).is_none());
        assert!(b.front.asked.lock().unwrap().is_empty());
        let log = screen.log();
        assert_eq!(log, ["keys pagedown", "Press Finder/MenuItem \"Export as PDF…\""], "{log:?}");
        let _ = std::fs::remove_dir_all(&b.dir);
    }

    fn ran(text: &str, b: &crate::agent::tools::testing::Bench) -> Ran {
        run(text, &b.tools).expect("a rule takes it")
    }

    #[test]
    fn a_plain_message_is_sent_by_rule_after_a_yes() {
        use crate::agent::everyday::chat::tests::FakeChat;
        const SAID: &str = "Message Asha on Teams saying I'll be ten minutes late.";
        let screen = Arc::new(FakeChat::new(&["Asha Rao"], "Meera Shah"));
        let b = bench("instant-message", true, screen.clone());
        assert!(by_rule(SAID) && !by_rule("tell Asha I'm late"));
        assert!(matches!(ran(SAID, &b), Ran::Done(d) if d.what == "sent to Asha Rao on Microsoft Teams" && !d.declined));
        assert_eq!(screen.sent(), [("Asha Rao".to_owned(), "I'll be ten minutes late.".to_owned())]);
        // A plain no ends it, without a model that might try again.
        b.front.answer.lock().unwrap().0 = crate::agent::meant::Answer::No;
        b.tools.meanwhile.open(1, Vec::new());
        let no = ran("message Asha on Teams saying lunch?", &b);
        assert!(matches!(&no, Ran::Done(d) if d.declined), "{no:?}");
        // A no with a change in it needs the model, which hears both.
        b.front.answer.lock().unwrap().1 = "no, make it Thursday";
        let tried = ran("message Asha on Teams saying see you Friday", &b);
        assert!(matches!(&tried, Ran::Tried(note) if note.contains("make it Thursday") && note.contains("did not say yes")), "{tried:?}");
        assert_eq!(screen.sent().len(), 1);
        std::fs::remove_dir_all(&b.dir).unwrap();
    }

    #[test]
    fn what_a_rule_cannot_settle_goes_to_the_model_with_what_was_found() {
        let b = with_apps("instant-file", Arc::new(FakeScreen::new(vec![menus()], 1)));
        let home = b.dir.join("home/Downloads");
        std::fs::create_dir_all(&home).unwrap();
        for name in ["zeta plan v1.xlsx", "zeta plan v2.xlsx"] {
            std::fs::write(home.join(name), "x").unwrap();
        }
        let tried = ran("open the zeta plan Excel", &b);
        assert!(matches!(&tried, Ran::Tried(note) if note.contains("v1.xlsx") && note.contains("v2.xlsx") && note.contains("already tried")), "{tried:?}");
        std::fs::write(home.join("omega budget.pdf"), "x").unwrap();
        // On a Mac this would show Finder.
        if !cfg!(target_os = "macos") {
            assert!(matches!(ran("where is the omega budget PDF?", &b), Ran::Done(d) if d.say == "It's in Downloads."));
        }
        std::fs::remove_dir_all(&b.dir).unwrap();
    }

    /// `cargo test how_long_the_rules_take -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement"]
    fn how_long_the_rules_take() {
        let said = ["Open Chrome", "Play Tum Hi Ho on Spotify", "Message Asha on Teams saying I'll be ten minutes late", "open the brokerage plan Excel", "summarise what Rohan wrote about the release and tell me what is left"];
        for text in said {
            let started = Instant::now();
            for _ in 0..1_000 {
                std::hint::black_box(parse(std::hint::black_box(text)));
            }
            println!("{:>8.1} µs  {text}", started.elapsed().as_secs_f64() * 1e3);
        }
    }
}
