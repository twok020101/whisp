//! Reads people out of a call app's window: who has a tile, what it says about them, and its
//! marks (see `speaking`). The window comes as a plain tree of elements, whichever system it was
//! read on, so everything here can be tried on made-up windows.
//!
//! What the apps show, as of December 2026:
//! - Teams: a menu item per person, titled `Asha Verma (Design, Acme), muted, Context menu is
//!   available`; one more group inside it while the person is unmuted, whose style class says
//!   they speak.
//! - Zoom: a tab group per person, described `Asha Verma, Computer audio unmuted, Video off,
//!   active speaker`.
//! - Google Meet: groups with meaningless class names. The page's main part holds the tiles and no
//!   other text than the names on them; some layouts repeat a name in buttons ("Pin Asha Verma to
//!   your main screen"). Captions, notices and the list of people stand outside it.
//! - Slack: groups with telling class names around each person of a huddle.
//! - Webex and others: whatever has a label like `Asha Verma, muted`.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))] // only the Mac reads windows so far

use std::collections::{BTreeMap, BTreeSet};

use crate::roster::{self, Person};
use crate::speaking::Found;

/// The apps whose windows whisp knows its way around.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum App {
    Teams,
    /// Teams in a browser.
    TeamsWeb,
    Zoom,
    Meet,
    Slack,
    Webex,
    #[default]
    Other,
}

impl App {
    /// By the name `calls` gives it.
    pub fn named(name: &str) -> Self {
        match name {
            crate::calls::TEAMS => Self::Teams,
            "Teams (browser)" => Self::TeamsWeb,
            "Zoom" => Self::Zoom,
            "Google Meet" => Self::Meet,
            "Slack" => Self::Slack,
            "Webex" => Self::Webex,
            _ => Self::Other,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Teams => "Teams",
            Self::TeamsWeb => "Teams in the browser",
            Self::Zoom => "Zoom",
            Self::Meet => "Google Meet",
            Self::Slack => "Slack",
            Self::Webex => "Webex",
            Self::Other => "the call app",
        }
    }

    /// The site, for a call in a browser.
    pub fn site(self) -> Option<&'static str> {
        match self {
            Self::TeamsWeb => Some("teams.microsoft.com"),
            Self::Meet => Some("meet.google.com"),
            _ => None,
        }
    }

    /// Where that site's pages are. Teams moves people between its old and new address.
    pub fn hosts(self) -> &'static [&'static str] {
        match self {
            Self::TeamsWeb => &["teams.microsoft.com", "teams.cloud.microsoft", "teams.live.com"],
            Self::Meet => &["meet.google.com"],
            _ => &[],
        }
    }

    /// What the app's processes with windows are called. Browsers are looked up in `calls`.
    pub fn processes(self) -> &'static [&'static str] {
        match self {
            Self::Teams => &["MSTeams", "Microsoft Teams"],
            Self::Zoom => &["zoom.us"],
            Self::Slack => &["Slack"],
            Self::Webex => &["Webex", "Webex Meetings", "Cisco Webex Meetings", "Meeting Center"],
            Self::TeamsWeb | Self::Meet | Self::Other => &[],
        }
    }

    /// Whether "muted" on your own tile is sure enough to leave out what the microphone heard
    /// meanwhile. Only Teams has been checked on real calls; a wrong one would lose your words.
    pub fn mute_is_sure(self) -> bool {
        matches!(self, Self::Teams | Self::TeamsWeb)
    }

    /// Marks known to show who is speaking, and how long after the voice they come.
    pub fn speaking_marks(self) -> &'static [(&'static str, i64)] {
        match self {
            // The ring round a tile. Measured on a call in the browser in December 2026: it comes
            // 0.5 to 1.9 s after the voice and stays 2 to 3 s after it, so whoever spoke before is
            // often still lit. The time in between tells turns apart best. "vdi-occlusion" and
            // "vdi-dynamic-occlusion" are always there.
            Self::Teams | Self::TeamsWeb => &[("class:vdi-frame-occlusion", 1_600)],
            // Zoom 7.2.5 (December 2026) draws its frame without saying so anywhere, but keeps
            // whoever speaks last in the window's list of tiles, about a second after they begin.
            Self::Zoom => &[("says:active speaker", 1_200), (LAST, 1_600)],
            // Measured on a call in December 2026. The first is the glow around someone's picture,
            // on while they speak; with a camera on there is no picture. The second is the frame
            // of the tile: on one person at a time, moved once a second, until someone else speaks.
            // The small bars in the corner have no text, so the browser leaves them out.
            Self::Meet => &[("class:BlxGDf", 200), ("class:kssMZb", 1_200)],
            _ => &[],
        }
    }
}

/// The mark of a tile much larger than anyone else's: when not everyone fits, or in the small
/// window an app shows beside other work, the large one is whoever speaks. It can be a person
/// pinned there too, so it is only believed when it went with the voices, never during a call.
pub const BIG: &str = "~big";
/// "Much larger".
const BIG_BY: f32 = 1.6;

/// Gives the largest tile its mark. `areas` go with `people`; 0 where a size isn't known.
pub fn mark_biggest(people: &mut [(Tile, BTreeSet<String>)], areas: &[f32]) {
    let Some((at, most)) = areas.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)) else { return };
    let who = people[at].0.person.name.clone();
    let next = people.iter().zip(areas).filter(|((t, _), _)| t.person.name != who).map(|(_, a)| *a).fold(0.0, f32::max);
    if most > 0.0 && most >= BIG_BY * next {
        people[at].1.insert(BIG.to_owned());
    }
}

/// The mark of the last tile in a window. In Zoom that is whoever speaks, until someone else does:
/// with everyone side by side only the order of the list changes, not the places on the screen.
pub const LAST: &str = "~last";

/// Gives the last tile of a window its mark; `people` are all its tiles in the window's order.
pub fn mark_last(app: App, people: &mut [(Tile, BTreeSet<String>)]) {
    if let (App::Zoom, Some((_, marks))) = (app, people.last_mut()) {
        marks.insert(LAST.to_owned());
    }
}

/// Words in a class name or a label that can only mean this.
const TELLING: &[&str] = &["speaking", "active speaker", "active-speaker", "active_speaker", "activespeaker", "talking"];

/// Whether a mark says by its name that the person speaks.
pub fn telling(mark: &str) -> bool {
    let m = mark.to_lowercase();
    TELLING.iter().any(|t| m.contains(t)) && !["not ", "not-", "non-", "no-", "enable", "allow"].iter().any(|n| m.contains(n))
}

/// A mark as it may stand in the log: what a tile says could hold something about a person.
pub fn loggable(mark: &str) -> &str {
    if mark.starts_with("says:") && mark != "says:active speaker" { "something its tiles say" } else { mark }
}

/// One element of a window.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Node {
    /// "AXMenuItem", …
    pub role: String,
    /// "AXLandmarkMain" for the main part of a page, …
    pub subrole: String,
    /// The id the page or the app gives it.
    pub id: String,
    pub title: String,
    pub description: String,
    pub value: String,
    pub classes: Vec<String>,
    pub parent: Option<usize>,
    pub kids: Vec<usize>,
}

impl Node {
    fn label(&self) -> &str {
        if self.title.trim().is_empty() { self.description.trim() } else { self.title.trim() }
    }

    fn texts(&self) -> impl Iterator<Item = &str> {
        [&self.title, &self.description, &self.value].into_iter().map(|t| t.trim()).filter(|t| !t.is_empty())
    }
}

/// A window, parents before their children.
#[derive(Debug, Clone, Default)]
pub struct Tree {
    pub nodes: Vec<Node>,
}

impl Tree {
    pub fn add(&mut self, parent: Option<usize>, node: Node) -> usize {
        let id = self.nodes.len();
        self.nodes.push(Node { parent, kids: Vec::new(), ..node });
        if let Some(p) = parent {
            self.nodes[p].kids.push(id);
        }
        id
    }

    fn under(&self, id: usize) -> Vec<usize> {
        let mut out = vec![id];
        let mut i = 0;
        while i < out.len() {
            out.extend(&self.nodes[out[i]].kids);
            i += 1;
        }
        out
    }

    /// The part under one element, as a tree of its own.
    pub fn part(&self, from: usize) -> Self {
        let mut out = Self::default();
        let mut new: BTreeMap<usize, usize> = BTreeMap::new();
        for id in self.under(from) {
            let parent = self.nodes[id].parent.and_then(|p| new.get(&p).copied());
            new.insert(id, out.add(parent, self.nodes[id].clone()));
        }
        out
    }

    /// How many elements are above this one.
    pub fn depth(&self, id: usize) -> usize {
        std::iter::successors(self.nodes[id].parent, |p| self.nodes[*p].parent).count()
    }
}

/// Someone's tile: who, and which element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile {
    pub person: Person,
    /// Whether the app says if they are muted.
    pub mute_known: bool,
    pub node: usize,
}

/// Controls only a meeting window has, by their ids in new Teams: Leave, the microphone button and
/// the call clock (also in the small window Teams shows when you look elsewhere). Its other windows
/// list chats, which look a little like people.
const TEAMS_CALL_IDS: &[&str] = &["hangup-button", "microphone-button", TEAMS_CLOCK_ID, "mic-button"];
/// The call clock. Its own title keeps the time you joined; the text inside it runs.
const TEAMS_CLOCK_ID: &str = "call-duration-custom";

fn in_teams_call(tree: &Tree) -> bool {
    tree.nodes.iter().any(|n| TEAMS_CALL_IDS.contains(&n.id.as_str()))
}

/// While you share your screen, Teams offers to stop it: its Share button changes and a small
/// sharing bar appears. Matched at the start of a button's title or description, any case.
const SHARING_MARKS: &[&str] = &["stop sharing", "stop presenting"];
const SHARING_IDS: &[&str] = &["stop-sharing-button", "stop-presenting-button", "share-stop-button"];
/// The panel Teams fills when live captions are on: one group per caption, the speaker's name
/// then what they said, each an AXStaticText.
const CAPTIONS_TITLE: &str = "Live Captions";

/// What one of Teams' windows shows besides people.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TeamsWindow {
    pub in_call: bool,
    /// You are sharing your screen.
    pub sharing: bool,
    /// Live captions on screen, oldest first: (speaker as Teams writes it, words).
    pub captions: Option<Vec<(String, String)>>,
    /// The titles of the participant tiles.
    pub tiles: Vec<String>,
    /// What stands inside the call's clock, when it is there.
    pub clock: Option<Vec<String>>,
}

pub fn teams_window(tree: &Tree) -> TeamsWindow {
    let sharing = |n: &Node| {
        let says_stop = |t: &str| SHARING_MARKS.iter().any(|m| t.trim().to_lowercase().starts_with(m));
        SHARING_IDS.contains(&n.id.as_str()) || says_stop(&n.title) || says_stop(&n.description)
    };
    let panel = tree.nodes.iter().position(|n| n.title == CAPTIONS_TITLE);
    // What is said in captions is not a button.
    let inside: BTreeSet<usize> = panel.map(|p| tree.under(p).into_iter().collect()).unwrap_or_default();
    TeamsWindow {
        in_call: in_teams_call(tree),
        sharing: tree.nodes.iter().enumerate().any(|(i, n)| !inside.contains(&i) && sharing(n)),
        captions: panel.map(|p| captions(tree, p)),
        tiles: teams(tree).into_iter().map(|t| tree.nodes[t.node].label().to_owned()).collect(),
        clock: tree.nodes.iter().position(|n| n.id == TEAMS_CLOCK_ID).map(|c| {
            let texts = tree.under(c).into_iter().map(|i| &tree.nodes[i]).filter(|n| is_role(n, &["StaticText"]) && !n.value.is_empty());
            texts.map(|n| n.value.clone()).collect()
        }),
    }
}

/// The captions inside the "Live Captions" panel: every group whose first two children are
/// texts (the speaker, then the words).
fn captions(tree: &Tree, panel: usize) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![panel];
    while let Some(id) = stack.pop() {
        let kids = &tree.nodes[id].kids;
        if let [a, b, ..] = kids[..] {
            let (a, b) = (&tree.nodes[a], &tree.nodes[b]);
            if is_role(a, &["StaticText"]) && is_role(b, &["StaticText"]) && !a.value.is_empty() && !b.value.is_empty() {
                out.push((a.value.trim().to_owned(), b.value.trim().to_owned()));
                continue;
            }
        }
        // In reverse, so captions come out in screen order (oldest first).
        stack.extend(kids.iter().rev());
    }
    out
}

/// The people in a call's window. `me` is how the user is called.
pub fn tiles(app: App, tree: &Tree, me: &str) -> Vec<Tile> {
    if app == App::Teams && !in_teams_call(tree) {
        return Vec::new();
    }
    let mut found = match app {
        App::Teams | App::TeamsWeb => teams(tree),
        App::Meet => by_name_tags(tree, &meet_names(tree)),
        App::Slack => slack(tree),
        App::Zoom => by_labels(tree, true),
        App::Webex | App::Other => by_labels(tree, false),
    };
    for t in &mut found {
        t.person.me |= same_name(&t.person.name, me);
    }
    // whisp may know you by your first name only.
    if !found.iter().any(|t| t.person.me) && !me.trim().contains(' ') {
        let first = |t: &Tile| t.person.name.split_whitespace().next().is_some_and(|f| f.to_lowercase() == me.trim().to_lowercase());
        let alike: BTreeSet<&str> = found.iter().filter(|t| first(t)).map(|t| t.person.name.as_str()).collect();
        if alike.len() == 1 {
            found.iter_mut().filter(|t| first(t)).for_each(|t| t.person.me = true);
        }
    }
    // Your own tile often has your name twice: once as you.
    let mine: BTreeSet<String> = found.iter().filter(|t| t.person.me).map(|t| t.person.name.clone()).collect();
    for t in &mut found {
        t.person.me |= mine.contains(&t.person.name);
    }
    found
}

/// What a tile says now, read again on its own (`tile` starts at it). `None` when it is no longer
/// this person's: apps give a tile to someone else when people come, go or speak.
pub fn again(app: App, tile: &Tree, was: &Tile) -> Option<Tile> {
    let now = match app {
        App::Teams | App::TeamsWeb => teams(tile),
        App::Zoom => by_labels(tile, true),
        App::Webex | App::Other => by_labels(tile, false),
        App::Meet | App::Slack => {
            let there = tile.nodes.iter().flat_map(Node::texts).any(|t| t.contains(&was.person.name) || roster::display_name(t) == was.person.name);
            return there.then(|| was.clone());
        }
    };
    now.into_iter().find(|t| t.node == 0 && t.person.name == was.person.name).map(|t| Tile {
        person: Person { me: was.person.me, ..t.person },
        node: was.node,
        ..t
    })
}

fn same_name(a: &str, b: &str) -> bool {
    let words = |s: &str| s.split_whitespace().map(str::to_lowercase).collect::<Vec<_>>();
    let (a, b) = (words(a), words(b));
    !a.is_empty() && a == b && (a.len() > 1 || a[0] != "me")
}

/// The parts of a label between commas; what stands in brackets ("(Design, Acme)") is not split.
fn parts(label: &str) -> Vec<&str> {
    let (mut out, mut depth, mut from) = (Vec::new(), 0i32, 0);
    for (i, c) in label.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' | '،' | '、' | '，' if depth <= 0 => {
                out.push(label[from..i].trim());
                from = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(label[from..].trim());
    out
}

fn is_role(n: &Node, roles: &[&str]) -> bool {
    roles.contains(&n.role.trim_start_matches("AX"))
}

fn teams(tree: &Tree) -> Vec<Tile> {
    let mut out = Vec::new();
    for (id, n) in tree.nodes.iter().enumerate() {
        let label = n.label();
        if label.is_empty() || !is_role(n, &["MenuItem", "Image"]) {
            continue;
        }
        let groups = n.kids.iter().filter(|k| is_role(&tree.nodes[**k], &["Group"])).count();
        if let Some(person) = roster::parse_tile(label) {
            out.push(Tile { person, mute_known: true, node: id });
            continue;
        }
        if let Some(name) = teams_name_inside(tree, id) {
            out.push(Tile { person: Person { name, muted: false, me: false }, mute_known: false, node: id });
            continue;
        }
        // Teams in another language: a menu item made of three groups, four while unmuted.
        if !is_role(n, &["MenuItem"]) || groups != n.kids.len() || !(3..=4).contains(&groups) {
            continue;
        }
        let p = parts(label);
        if p.len() < 2 {
            continue;
        }
        // Your own tile's label starts with a word for "my video"; the name inside it doesn't.
        let written: Vec<String> = tree.under(id).into_iter().filter(|i| is_role(&tree.nodes[*i], &["StaticText"])).flat_map(|i| tree.nodes[i].texts().map(str::to_owned).collect::<Vec<_>>()).collect();
        let me = p.len() > 2 && !written.iter().any(|w| w == p[0]) && written.iter().any(|w| w == p[1]);
        let name = roster::display_name(if me { p[1] } else { p[0] });
        if !name.is_empty() {
            out.push(Tile { person: Person { name, muted: groups == 3 && !me, me }, mute_known: !me, node: id });
        }
    }
    out
}

/// The name on a tile whose label says nothing else about the person, as Teams writes them for
/// someone who joined as a guest: "Mei Lin", or "Mei Lin Unverified" with that word on an element
/// of its own inside the tile. Whether they are muted isn't said.
fn teams_name_inside(tree: &Tree, id: usize) -> Option<String> {
    let n = &tree.nodes[id];
    // Menus are made of such items too, but open outside the main part of the page. A tile read
    // again on its own has nothing above it.
    let mut above = std::iter::successors(n.parent, |p| tree.nodes[*p].parent).peekable();
    let in_main = above.peek().is_none() || above.any(|p| tree.nodes[p].subrole == "AXLandmarkMain");
    if !in_main || !is_role(n, &["MenuItem"]) || n.kids.is_empty() || n.kids.iter().any(|k| !is_role(&tree.nodes[*k], &["Group"])) {
        return None;
    }
    let inside = tree.under(id).split_off(1);
    let name = inside.iter().map(|i| &tree.nodes[*i]).filter(|n| is_role(n, &["StaticText"])).flat_map(Node::texts).next()?;
    let rest = n.label().strip_prefix(name)?.trim();
    let elsewhere = || inside.iter().flat_map(|i| tree.nodes[*i].texts()).any(|t| t == rest);
    (rest.is_empty() || elsewhere()).then(|| roster::display_name(name)).filter(|name| !name.is_empty())
}

/// Tiles whose label is a name followed by what the app says about them, one of which is whether
/// they are muted. `sound` also takes "… audio connected" and the like, as Zoom writes it.
fn by_labels(tree: &Tree, sound: bool) -> Vec<Tile> {
    let mut out = Vec::new();
    for (id, n) in tree.nodes.iter().enumerate() {
        for label in [n.title.trim(), n.description.trim()] {
            let p = parts(label);
            if p.len() < 2 || label.len() > 300 {
                continue;
            }
            let rest: Vec<String> = p[1..].iter().map(|s| s.to_lowercase()).collect();
            let says = |w: &str| rest.iter().any(|r| r.contains(w));
            if !(says("muted") || (sound && says("audio"))) {
                continue;
            }
            let (name, me) = without_me(p[0]);
            // A button ("Mute, currently unmuted") is not a person.
            if name.is_empty() || is_role(n, &["Button", "CheckBox", "MenuButton", "PopUpButton"]) {
                continue;
            }
            let muted = rest.iter().any(|r| r.contains("muted") && !r.contains("unmuted"));
            out.push(Tile { person: Person { name: roster::display_name(&name), muted, me }, mute_known: says("muted"), node: id });
            break;
        }
    }
    out
}

/// "Alex Lee (Host, me)" → ("Alex Lee", true).
fn without_me(name: &str) -> (String, bool) {
    let Some(i) = name.find('(') else { return (name.trim().to_owned(), false) };
    let me = name[i + 1..].split([',', ')']).any(|w| ["me", "you"].contains(&w.trim().to_lowercase().as_str()));
    (name[..i].trim().to_owned(), me)
}

/// How Google Meet's buttons name the person they are for.
const MEET_BUTTONS: &[(&str, &str)] = &[
    ("More options for ", ""),
    ("Pin ", " to your main screen"),
    ("Unpin ", " from your main screen"),
    ("Mute ", "'s microphone"),
    ("Mute ", "’s microphone"),
    ("You can't remotely mute ", "'s microphone"),
    ("You can’t remotely mute ", "’s microphone"),
];

/// Meet also has buttons for what someone shares: that is not a person.
const MEET_SHARED: &[&str] = &["'s presentation", "’s presentation"];

/// A tile in Meet's main part is made of at least this many elements; a notice is not.
const MEET_TILE: usize = 8;

/// The names written on the tiles: the text in the page's main part, outside its buttons.
fn meet_tile_names(tree: &Tree) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(main) = tree.nodes.iter().position(|n| n.subrole == "AXLandmarkMain") else { return out };
    for part in &tree.nodes[main].kids {
        let mut inside = vec![*part];
        let mut names = Vec::new();
        let mut size = 0;
        while let Some(id) = inside.pop() {
            size += 1;
            let n = &tree.nodes[id];
            if is_role(n, &["Button", "MenuButton", "PopUpButton", "Link", "Heading", "TextField", "TextArea"]) {
                continue;
            }
            // "3 others" is a tile too.
            let counts = |t: &str| t.starts_with(|c: char| c.is_numeric() || c == '+');
            if is_role(n, &["StaticText"]) {
                names.extend(n.texts().filter(|t| could_be_a_name(t) && !counts(t) && !["You", "(You)"].contains(t)).map(str::to_owned));
            }
            inside.extend(&n.kids);
        }
        if size >= MEET_TILE {
            out.extend(names);
        }
    }
    out
}

/// Names in a Meet window: on the tiles, in text marked as not to be translated, and in buttons.
fn meet_names(tree: &Tree) -> BTreeSet<String> {
    let mut out = meet_tile_names(tree);
    for (id, n) in tree.nodes.iter().enumerate() {
        if n.classes.iter().any(|c| c == "notranslate") {
            let written: BTreeSet<&str> = tree.under(id).into_iter().flat_map(|i| tree.nodes[i].texts()).filter(|t| could_be_a_name(t)).collect();
            if let [one] = written.into_iter().collect::<Vec<_>>()[..] {
                out.insert(one.to_owned());
            }
        }
        for t in n.texts() {
            for (before, after) in MEET_BUTTONS {
                let person = |r: &&str| could_be_a_name(r) && !MEET_SHARED.iter().any(|s| r.trim().ends_with(s));
                if let Some(name) = t.strip_prefix(before).and_then(|r| r.strip_suffix(after)).filter(person) {
                    out.insert(name.trim().to_owned());
                }
            }
        }
    }
    out
}

/// Not an icon's name ("mic_off"), a number, a time or a sentence.
fn could_be_a_name(t: &str) -> bool {
    let t = t.trim();
    (2..=60).contains(&t.chars().count())
        && t.chars().any(char::is_alphabetic)
        && !t.contains(['_', '\n', ':', '?', '!', '@', '/'])
        && t.split_whitespace().count() <= 6
}

/// For each name, the largest part of the window that is about nobody else.
fn by_name_tags(tree: &Tree, names: &BTreeSet<String>) -> Vec<Tile> {
    // The names each element holds, itself included.
    let mut holds: Vec<BTreeSet<&str>> = vec![BTreeSet::new(); tree.nodes.len()];
    let mut size = vec![1usize; tree.nodes.len()];
    for (id, n) in tree.nodes.iter().enumerate().rev() {
        for t in n.texts() {
            if let Some(name) = names.get(t) {
                holds[id].insert(name);
            } else if let Some(name) = MEET_BUTTONS.iter().find_map(|(b, a)| names.get(t.strip_prefix(b)?.strip_suffix(a)?.trim())) {
                holds[id].insert(name);
            }
        }
        if let Some(p) = n.parent {
            let up = holds[id].clone();
            holds[p].extend(up);
            size[p] += size[id];
        }
    }
    let mut out = Vec::new();
    for (id, n) in tree.nodes.iter().enumerate() {
        let [name] = holds[id].iter().copied().collect::<Vec<_>>()[..] else { continue };
        let top = n.parent.is_none_or(|p| holds[p].len() > 1);
        // Alone in the call, the whole window is about one person: their part is where the name
        // stands beside other things, not the page.
        let node = if top && n.parent.is_none() || size[id] > MAX_TILE { smallest_worthwhile(tree, &holds, &size, id) } else { id };
        if top && size[node] > 1 {
            let you = tree.under(node).into_iter().any(|i| tree.nodes[i].texts().any(|t| ["(You)", "You"].contains(&t)));
            out.push(Tile { person: Person { name: roster::display_name(name), muted: false, me: you }, mute_known: false, node });
        }
    }
    out
}

/// A tile has fewer elements than this.
const MAX_TILE: usize = 150;

/// Goes down from a part too large to be one tile, to where the name is within `MAX_TILE`.
fn smallest_worthwhile(tree: &Tree, holds: &[BTreeSet<&str>], size: &[usize], from: usize) -> usize {
    let mut at = from;
    while size[at] > MAX_TILE || tree.nodes[at].parent.is_none() {
        let Some(next) = tree.nodes[at].kids.iter().filter(|k| !holds[**k].is_empty()).max_by_key(|k| size[**k]) else { break };
        at = *next;
    }
    at
}

fn slack(tree: &Tree) -> Vec<Tile> {
    let is_tile = |n: &Node| n.classes.iter().any(|c| c.contains("peer_tile") || c.contains("huddle_participant") || c.contains("huddle_tile"));
    let mut out: Vec<Tile> = Vec::new();
    for (id, n) in tree.nodes.iter().enumerate() {
        let mut up = n.parent;
        let mut inside = false;
        while let Some(p) = up {
            inside |= is_tile(&tree.nodes[p]);
            up = tree.nodes[p].parent;
        }
        if !is_tile(n) || inside {
            continue;
        }
        let texts: Vec<&str> = tree.under(id).into_iter().flat_map(|i| tree.nodes[i].texts()).collect();
        let profile = |t: &str| t.strip_prefix("View ").and_then(|r| r.strip_suffix("'s profile").or(r.strip_suffix("’s profile"))).map(str::to_owned);
        let name = texts.iter().find_map(|t| profile(t)).or_else(|| texts.iter().find(|t| could_be_a_name(t) && !t.to_lowercase().contains("mute")).map(|t| (*t).to_owned()));
        let Some(name) = name else { continue };
        let (name, me) = without_me(&name);
        let muted = texts.iter().any(|t| { let t = t.to_lowercase(); t.contains("muted") && !t.contains("unmuted") });
        out.push(Tile { person: Person { name: roster::display_name(&name), muted, me: me || texts.contains(&"(you)") }, mute_known: muted, node: id });
    }
    if out.is_empty() {
        // Huddle windows without those class names: people have a button to their profile.
        let names: BTreeSet<String> = tree.nodes.iter().flat_map(Node::texts).filter_map(|t| t.strip_prefix("View ")?.strip_suffix("'s profile").map(str::to_owned)).collect();
        out = by_name_tags(tree, &names);
    }
    out
}

/// Text longer than this is not a mark (a caption, a message).
const MARK_CHARS: usize = 40;

/// The marks of a tile: its and its insides' class names, and what they say other than the name.
pub fn marks(tile: &Tree, name: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let name = name.to_lowercase();
    // Teams names the background of a tile after the person ("bkg_MeiLin"). Marks can be kept.
    let letters = |t: &str| t.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let in_class = letters(&name);
    let of_person = |c: &str| in_class.chars().count() > 2 && letters(c).contains(&in_class);
    for (i, n) in tile.nodes.iter().enumerate() {
        out.extend(n.classes.iter().filter(|c| !of_person(c)).map(|c| format!("class:{c}")));
        for t in n.texts() {
            // The tile's own label starts with the name.
            for p in parts(t).into_iter().map(str::to_lowercase) {
                let about = p.split(" (").next().unwrap_or_default();
                if p.is_empty() || p.chars().count() > MARK_CHARS || p.contains(&name) || (!about.is_empty() && name.contains(about)) {
                    continue;
                }
                out.insert(format!("says:{p}"));
            }
        }
        if i > 0 && !n.role.is_empty() {
            // An element that comes and goes.
            let place = n.parent.and_then(|p| tile.nodes[p].kids.iter().position(|k| *k == i)).unwrap_or(0);
            if n.parent == Some(0) {
                out.insert(format!("part:{}{place}", n.role.trim_start_matches("AX")));
            }
        }
    }
    out
}

/// What whisp can see of the call's people.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sight {
    /// The system doesn't let whisp read any window.
    NotAllowed,
    /// The app is there but doesn't answer: closed windows, or the system doesn't let whisp read it.
    Shut,
    /// Its windows can be read, but show nobody.
    Nobody,
    People,
}

/// One look at the call's window.
#[derive(Debug, Clone)]
pub struct Reading {
    pub sight: Sight,
    pub people: Vec<(Tile, BTreeSet<String>)>,
}

impl Reading {
    pub fn nothing(sight: Sight) -> Self {
        Self { sight, people: Vec::new() }
    }
}

/// A mark must go with the voices this well to be used live on the next call.
const LEARN_FIT: f32 = 0.5;

/// Marks found on earlier calls, one per app: `call-marks.json`. Only class names are kept: a label
/// could hold something about a person.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Learnt(BTreeMap<String, Mark>);

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Mark {
    mark: String,
    late_ms: i64,
}

impl Learnt {
    fn path() -> std::path::PathBuf {
        crate::config::user_dir().join("call-marks.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    /// What shows the speaker in an app: found on an earlier call first, then built in.
    pub fn known(&self, app: App) -> Vec<(String, i64)> {
        let found = self.0.get(app.name()).map(|m| (m.mark.clone(), m.late_ms));
        let built_in = app.speaking_marks().iter().map(|(m, l)| ((*m).to_owned(), *l));
        let mut out: Vec<(String, i64)> = found.into_iter().chain(built_in).collect();
        out.dedup_by(|a, b| a.0 == b.0);
        out
    }

    /// Remembers the mark that went with a call's voices. True when that is news.
    pub fn found(&mut self, app: App, found: &Found) -> bool {
        if app.speaking_marks().iter().any(|(m, _)| *m == found.mark) {
            // The built-in one works (again).
            return self.0.remove(app.name()).is_some();
        }
        // Google Meet's class names mean nothing and are new in every release.
        if !found.mark.starts_with("class:") || app == App::Meet || app == App::Other || found.fit < LEARN_FIT {
            return false;
        }
        let new = Mark { mark: found.mark.clone(), late_ms: found.late_ms };
        self.0.insert(app.name().to_owned(), new.clone()) != Some(new)
    }

    pub fn save(&self) -> anyhow::Result<()> {
        crate::voices::write_whole(&Self::path(), &serde_json::to_string(self)?)
    }
}

#[cfg(test)]
mod tests;
