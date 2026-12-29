//! Reads an errand out of what was said, by rule.
//!
//! Only sentences that can mean one thing: a rule that guesses would play, open or write the
//! wrong thing before anyone could stop it. Everything else is the model's, which has the same
//! errands as a tool.

use super::{system, Errand};

/// A window a request is about, so that it can be read before the model is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Chat(&'static str),
    Mail,
}

/// One word: lowercase, and where it stands in the text.
struct Word {
    low: String,
    from: usize,
    to: usize,
}

fn split(text: &str) -> Vec<Word> {
    // Hindi vowel signs and the like belong to the letter before them.
    let of_word = |c: char| c.is_alphanumeric() || matches!(c, '\'' | '’' | '\u{0900}'..='\u{0963}');
    let mut out: Vec<Word> = Vec::new();
    let mut open = false;
    for (i, c) in text.char_indices() {
        if !of_word(c) {
            open = false;
            continue;
        }
        if !open {
            out.push(Word { low: String::new(), from: i, to: i });
            open = true;
        }
        let w = out.last_mut().expect("just pushed");
        w.low.extend(c.to_lowercase().map(|c| if c == '’' { '\'' } else { c }));
        w.to = i + c.len_utf8();
    }
    out
}

const LEAD: &[&[&str]] = &[
    &["hey"], &["ok"], &["okay"], &["please"], &["can", "you"], &["could", "you"], &["would", "you"], &["will", "you"], &["just"], &["kindly"], &["now"],
    &["i", "want", "to"], &["i", "want", "you", "to"],
];
const TRAIL: &[&[&str]] = &[&["please"], &["for", "me"], &["right", "now"], &["now"], &["thanks"], &["thank", "you"], &["quickly"]];

/// A request being read: its words, with the original text for what is quoted from it.
#[derive(Clone, Copy)]
struct Said<'a> {
    text: &'a str,
    words: &'a [Word],
}

impl<'a> Said<'a> {
    fn starts(self, with: &[&str]) -> bool {
        self.words.len() >= with.len() && self.words.iter().zip(with).all(|(w, x)| w.low == *x)
    }
    fn after(self, with: &[&str]) -> Option<Self> {
        self.starts(with).then(|| self.cut(with.len(), self.words.len()))
    }
    /// What follows whichever of these comes first.
    fn after_any(self, all: &[&[&str]]) -> Option<Self> {
        all.iter().find_map(|w| self.after(w))
    }
    fn before(self, end: &[&str]) -> Option<Self> {
        let at = self.words.len().checked_sub(end.len())?;
        self.words[at..].iter().zip(end).all(|(w, x)| w.low == *x).then(|| self.cut(0, at))
    }
    fn before_any(self, all: &[&[&str]]) -> Option<Self> {
        all.iter().find_map(|w| self.before(w))
    }
    fn cut(self, from: usize, to: usize) -> Self {
        Self { words: &self.words[from..to], ..self }
    }
    fn is(self, all: &[&str]) -> bool {
        all.contains(&self.low().as_str())
    }
    fn low(self) -> String {
        self.words.iter().map(|w| w.low.as_str()).collect::<Vec<_>>().join(" ")
    }
    fn has(self, any: &[&str]) -> bool {
        self.words.iter().any(|w| any.contains(&w.low.as_str()))
    }
    /// These words as they were written, without the signs around them.
    fn quoted(self) -> String {
        match (self.words.first(), self.words.last()) {
            (Some(a), Some(b)) => self.text[a.from..b.to].to_owned(),
            _ => String::new(),
        }
    }
    fn polite(mut self) -> Self {
        while let Some(rest) = self.after_any(LEAD) {
            self = rest;
        }
        while let Some(rest) = self.before_any(TRAIL) {
            self = rest;
        }
        self
    }
}

/// The errand these words ask for, when a rule can tell.
pub fn read(text: &str) -> Option<Errand> {
    let words = split(text);
    let all = Said { text, words: &words };
    let said = all.polite();
    if said.words.is_empty() {
        return None;
    }
    // Everything after "saying" is the message, down to a "please" at the end of it.
    message(all).or_else(|| player(said)).or_else(|| volume(said)).or_else(|| brightness(said)).or_else(|| system(said)).or_else(|| keys(said)).or_else(|| web(said)).or_else(|| play(said)).or_else(|| file(said))
}

fn player(said: Said) -> Option<Errand> {
    const PAUSE: &[&str] = &[
        "pause", "pause music", "pause the music", "pause song", "pause the song", "pause this song", "stop the music", "stop music", "stop the song", "stop playing", "stop playing music", "music band karo",
        "gaana band karo", "gana band karo", "गाना बंद करो", "music बंद करो", "pause spotify", "pause youtube music",
    ];
    const RESUME: &[&str] =
        &["resume", "resume music", "resume the music", "resume the song", "resume playing", "continue the music", "continue playing", "unpause", "unpause the music", "play", "play the music again", "play music again"];
    const NEXT: &[&str] = &["next song", "next track", "play the next song", "play next song", "play the next track", "skip this song", "skip the song", "skip song", "skip this track", "skip this one", "agla gaana", "agla gana", "agla gaana bajao", "अगला गाना", "अगला गाना बजाओ"];
    const PREVIOUS: &[&str] = &["previous song", "previous track", "last song", "play the previous song", "play previous song", "play the last song", "go back a song", "pichla gaana", "pichla gana", "पिछला गाना"];
    let command = [("pause", PAUSE), ("resume", RESUME), ("next", NEXT), ("previous", PREVIOUS)].iter().find(|(_, ways)| said.is(ways))?.0;
    Some(Errand::Player { command: command.into() })
}

fn volume(said: Said) -> Option<Errand> {
    const UP: &[&str] = &[
        "volume up", "turn up the volume", "turn the volume up", "turn it up", "increase the volume", "increase volume", "raise the volume", "louder", "make it louder", "volume badhao", "volume badha do", "awaaz badhao",
        "volume बढ़ाओ", "आवाज़ बढ़ाओ",
    ];
    const DOWN: &[&str] = &[
        "volume down", "turn down the volume", "turn the volume down", "turn it down", "decrease the volume", "decrease volume", "reduce the volume", "lower the volume", "quieter", "make it quieter", "volume kam karo",
        "volume kam kar do", "awaaz kam karo", "volume कम करो", "आवाज़ कम करो",
    ];
    // "Mute" alone may be the microphone in a call.
    const MUTE: &[&str] = &["mute the sound", "mute the volume", "mute sound", "mute the mac", "mute my mac", "mute the speakers", "turn off the sound", "turn the sound off"];
    const UNMUTE: &[&str] = &["unmute the sound", "unmute the volume", "unmute sound", "unmute the mac", "unmute my mac", "unmute the speakers", "turn on the sound", "turn the sound on"];
    if let Some((to, _)) = [("up", UP), ("down", DOWN), ("mute", MUTE), ("unmute", UNMUTE)].iter().find(|(_, ways)| said.is(ways)) {
        return Some(Errand::Volume { to: (*to).into() });
    }
    if said.is(&["full volume", "volume full", "max volume", "maximum volume", "volume to the max"]) {
        return Some(Errand::Volume { to: "100".into() });
    }
    let level = said.after_any(&[
        &["set", "the", "volume", "to"], &["set", "volume", "to"], &["turn", "the", "volume", "to"], &["put", "the", "volume", "at"], &["put", "the", "volume", "to"], &["volume", "to"], &["volume", "at"], &["volume"],
    ])?;
    percent(level).map(|to| Errand::Volume { to })
}

/// A number from 0 to 100, and nothing else.
fn percent(said: Said) -> Option<String> {
    let said = said.before_any(&[&["percent"], &["per", "cent"]]).unwrap_or(said);
    let [n] = said.words else { return None };
    n.low.parse::<u8>().ok().filter(|n| *n <= 100).map(|n| n.to_string())
}

fn brightness(said: Said) -> Option<Errand> {
    const UP: &[&str] = &[
        "brightness up", "turn up the brightness", "turn the brightness up", "turn brightness up", "increase the brightness", "increase brightness", "increase the screen brightness", "increase screen brightness", "raise the brightness",
        "brighter", "make it brighter", "make the screen brighter", "make my screen brighter", "brighten the screen", "brightness badhao", "brightness badha do", "screen ki brightness badhao", "brightness बढ़ाओ", "brightness बढ़ा दो", "ब्राइटनेस बढ़ाओ",
    ];
    const DOWN: &[&str] = &[
        "brightness down", "turn down the brightness", "turn the brightness down", "turn brightness down", "decrease the brightness", "decrease brightness", "decrease the screen brightness", "decrease screen brightness", "reduce the brightness",
        "reduce brightness", "reduce the screen brightness", "lower the brightness", "lower brightness", "dim the screen", "dim my screen", "dim the display", "make the screen dimmer", "make the screen darker", "brightness kam karo", "brightness kam kar do",
        "screen ki brightness kam karo", "brightness कम करो", "brightness कम कर दो", "ब्राइटनेस कम करो",
    ];
    const FULL: &[&str] = &["full brightness", "brightness full", "max brightness", "maximum brightness", "brightness to the max", "set the brightness to maximum", "set brightness to maximum", "set the brightness to full", "brightness full karo", "brightness full kar do"];
    const LOWEST: &[&str] = &["lowest brightness", "minimum brightness", "min brightness", "set the brightness to minimum", "set brightness to minimum"];
    if let Some((to, _)) = [("up", UP), ("down", DOWN), ("100", FULL), ("0", LOWEST)].iter().find(|(_, ways)| said.is(ways)) {
        return Some(Errand::Brightness { to: (*to).into() });
    }
    let level = said.after_any(&[
        &["set", "the", "brightness", "to"], &["set", "the", "brightness", "at"], &["set", "brightness", "to"], &["set", "the", "screen", "brightness", "to"], &["set", "screen", "brightness", "to"], &["turn", "the", "brightness", "to"],
        &["put", "the", "brightness", "at"], &["put", "the", "brightness", "to"], &["screen", "brightness"], &["brightness", "to"], &["brightness", "at"], &["brightness"],
    ])?;
    percent(level).map(|to| Errand::Brightness { to })
}

fn system(said: Said) -> Option<Errand> {
    let named = |name: &str| Some(Errand::System { name: name.into() });
    if let Some(action) = system::ACTIONS.iter().find(|a| said.is(a.says)) {
        return named(action.name);
    }
    let rest = said.after_any(&[&["go", "to", "desktop"], &["switch", "to", "desktop"], &["show", "desktop"], &["desktop"], &["go", "to", "space"]])?;
    let [n] = rest.words else { return None };
    const NUMBERS: &[&str] = &["one", "two", "three", "four", "five", "six", "seven", "eight", "nine"];
    let n = NUMBERS.iter().position(|w| *w == n.low).map(|i| i as i32 + 1).or_else(|| n.low.parse().ok()).filter(|n| system::DESKTOPS.contains(n))?;
    named(&format!("desktop_{n}"))
}

/// "Press command shift 5": modifiers and one key, by name.
fn keys(said: Said) -> Option<Errand> {
    let rest = said.after_any(&[&["press"], &["hit"]])?;
    let words: Vec<&str> = rest.words.iter().map(|w| w.low.as_str()).filter(|w| *w != "plus" && *w != "and").collect();
    let (key, mods) = words.split_last()?;
    let mods = mods
        .iter()
        .map(|m| match *m {
            "command" | "cmd" => Some("cmd"),
            "control" | "ctrl" => Some("ctrl"),
            "option" | "alt" => Some("option"),
            "shift" => Some("shift"),
            "function" | "fn" | "globe" => Some("fn"),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    if mods.is_empty() {
        return None;
    }
    let combo = format!("{}+{key}", mods.join("+"));
    crate::agent::uiplan::parse_keys(&combo).ok()?;
    Some(Errand::Keys { combo })
}

/// "Message Asha on Teams saying I'll be late": a name, and the words themselves. Anything
/// that leaves whisp to find the words is for the model.
fn message(all: Said) -> Option<Errand> {
    let mut said = all;
    while let Some(rest) = said.after_any(LEAD) {
        said = rest;
    }
    let (rest, sends) = match said.after(&["send"]) {
        Some(rest) => (rest, true),
        None => (said.after_any(&[&["message"], &["text"], &["ping"], &["dm"]])?, false),
    };
    let at = rest.words.iter().position(|w| ["saying", "says"].contains(&w.low.as_str()))?;
    let words = rest.cut(at + 1, rest.words.len());
    let mut head = rest.cut(0, at);
    head = head.before(&["that"]).unwrap_or(head);
    let app = head.words.iter().position(|w| w.low == "on" || w.low == "in").filter(|i| *i > 0);
    let mut on = "";
    if let Some(at) = app {
        let named = head.cut(at + 1, head.words.len());
        on = if named.is(&["teams", "microsoft teams", "ms teams"]) {
            "teams"
        } else if named.is(&["slack"]) {
            "slack"
        } else {
            return None;
        };
        head = head.cut(0, at);
    }
    const NOTE: &[&[&str]] = &[&["a", "message"], &["message"], &["a", "text"], &["a", "teams", "message"], &["a", "slack", "message"]];
    let who = if sends {
        // "Send a message to Asha", "send Asha a message".
        let to_her = NOTE.iter().find_map(|n| head.after(n).map(|rest| (rest, n))).and_then(|(rest, n)| rest.after(&["to"]).map(|r| (r, n)));
        let (who, note) = to_her.or_else(|| NOTE.iter().find_map(|n| head.before(n).map(|who| (who, n))))?;
        if on.is_empty() {
            on = if note.contains(&"teams") { "teams" } else if note.contains(&"slack") { "slack" } else { "" };
        }
        who
    } else {
        head
    };
    const NOT_A_NAME: &[&str] = &[
        "to", "and", "him", "her", "them", "me", "my", "everyone", "everybody", "all", "team", "the", "group", "channel", "this", "that", "a", "an", "back", "boss", "manager", "or", "for", "about", "from", "his", "their", "our",
        "it", "someone", "mail", "email", "message", "whatsapp", "with",
    ];
    if who.words.is_empty() || who.words.len() > 3 || who.has(NOT_A_NAME) {
        return None;
    }
    // "…saying she should call me" is about her, but written to her it would be "you".
    if words.words.is_empty() || words.words.len() > 80 || ["he", "she", "they", "he's", "she's", "they're", "that", "something", "what"].contains(&words.words[0].low.as_str()) {
        return None;
    }
    let from = words.words[0].from;
    let text = all.text[from..].trim().trim_end_matches(['"', '”', '\'']).trim();
    let mut letters = text.chars();
    let text = letters.next().map(|c| c.to_uppercase().chain(letters).collect::<String>())?;
    Some(Errand::Message { to: who.quoted(), text, app: on.into() })
}

fn play(said: Said) -> Option<Errand> {
    const APPS: &[(&[&str], &str)] = &[
        (&["youtube", "music"], "youtube music"), (&["yt", "music"], "youtube music"), (&["apple", "music"], "apple music"), (&["spotify"], "spotify"), (&["the", "music", "app"], "apple music"),
    ];
    let mut what = said.after(&["play"]).or_else(|| said.before_any(&[&["bajao"], &["play", "karo"], &["baja", "do"], &["chalao"], &["बजाओ"], &["बजा", "दो"], &["play", "करो"], &["चलाओ"]]))?;
    let mut app = "";
    for (words, name) in APPS {
        for lead in ["on", "in", "from", "using"] {
            if let Some(rest) = what.before(&[&[lead], *words].concat()) {
                (what, app) = (rest, name);
            }
        }
        if app.is_empty() && what.is(&[&words.join(" ")]) {
            // "Play Spotify": whatever it has.
            (what, app) = (what.cut(0, 0), name);
        }
    }
    const NOT_MUSIC: &[&str] = &[
        "youtube", "video", "videos", "movie", "film", "episode", "game", "games", "recording", "meeting", "chess", "slideshow", "presentation", "netflix", "podcast", "speaker", "speakers", "tv", "shuffle", "repeat", "loop", "voicemail",
        "voice", "message", "news",
    ];
    const POINTS: &[&str] = &["it", "this", "that", "them", "these", "those", "again", "back", "with", "a role", "the first one", "the next one"];
    if what.has(NOT_MUSIC) || what.is(POINTS) || what.words.first().is_some_and(|w| ["this", "that", "with", "back", "both", "all"].contains(&w.low.as_str())) || what.words.len() > 12 {
        return None;
    }
    // "… and turn it up": a second thing to do. "Simon and Garfunkel" is one.
    const VERBS: &[&str] = &["then", "turn", "open", "set", "tell", "send", "start", "stop", "play", "show", "close", "search", "find", "write", "remind", "add", "lower", "increase", "put", "make"];
    if what.words.windows(2).any(|w| ["and", "then", "aur"].contains(&w[0].low.as_str()) && VERBS.contains(&w[1].low.as_str())) {
        return None;
    }
    if what.is(&["some music", "music", "my music", "something", "some songs", "songs", "some song", "a song", "gaana", "gana", "gaane", "गाना", "गाने"]) {
        what = what.cut(0, 0);
    }
    let what = what.after_any(&[&["the", "song"], &["the", "album"], &["a", "song", "by"], &["songs", "by"], &["some", "songs", "by"], &["something", "by"], &["me"], &["some"]]).filter(|r| !r.words.is_empty()).unwrap_or(what);
    Some(Errand::Play { what: what.quoted(), app: app.into() })
}

fn web(said: Said) -> Option<Errand> {
    const YOUTUBE: &[&[&str]] = &[&["search", "youtube", "for"], &["search", "on", "youtube", "for"], &["youtube", "search", "for"], &["search", "in", "youtube", "for"]];
    const GOOGLE: &[&[&str]] = &[
        &["search", "google", "for"], &["search", "on", "google", "for"], &["search", "the", "web", "for"], &["search", "the", "internet", "for"], &["search", "online", "for"], &["google", "search", "for"], &["google", "for"],
        &["search", "in", "google", "for"],
    ];
    let found = |what: Said, on: &str| (!what.words.is_empty() && what.words.len() <= 25).then(|| Errand::Search { what: what.quoted(), on: on.into() });
    if let Some(what) = said.after_any(YOUTUBE) {
        return found(what, "youtube");
    }
    if let Some(what) = said.after_any(GOOGLE) {
        return found(what, "google");
    }
    if let Some(what) = said.after_any(&[&["search", "for"], &["look", "up"], &["look", "for"], &["search"], &["find"]]) {
        if let Some(what) = what.before_any(&[&["on", "youtube"], &["in", "youtube"]]) {
            return found(what, "youtube");
        }
        if let Some(what) = what.before_any(&[&["on", "google"], &["in", "google"], &["on", "the", "web"], &["on", "the", "internet"], &["online"]]) {
            return found(what, "google");
        }
        return None;
    }
    // "Google the weather in Pune", but not "Google Docs" or "Google is down".
    let what = said.after(&["google"])?;
    const PRODUCTS: &[&str] = &["docs", "doc", "sheets", "sheet", "slides", "drive", "chrome", "maps", "meet", "calendar", "photos", "mail", "play", "pay", "translate", "earth", "keep", "cloud", "home", "is", "has", "it", "this", "that", "kholo", "account"];
    if PRODUCTS.contains(&what.words.first()?.low.as_str()) {
        return None;
    }
    found(what, "google")
}

fn file(said: Said) -> Option<Errand> {
    let (rest, open) = match said.after_any(&[&["open", "up"], &["open"]]) {
        Some(rest) => (rest, true),
        None => (
            said.after_any(&[&["find", "me"], &["find"], &["search", "for"], &["look", "for"], &["locate"], &["where", "is"], &["where's"], &["where", "are"], &["show", "me"], &["get", "me"], &["get"]])?,
            false,
        ),
    };
    let rest = rest.after_any(&[&["the"], &["my"], &["a"], &["our"]]).unwrap_or(rest);
    /// What people call them, and what they are.
    const KINDS: &[(&[&str], &str)] = &[
        (&["excel", "file"], "excel"), (&["excel", "sheet"], "excel"), (&["excel"], "excel"), (&["spreadsheet"], "excel"), (&["xlsx"], "excel"), (&["powerpoint", "file"], "powerpoint"), (&["powerpoint"], "powerpoint"),
        (&["ppt", "file"], "powerpoint"), (&["ppt"], "powerpoint"), (&["presentation"], "powerpoint"), (&["deck"], "powerpoint"), (&["pdf", "file"], "pdf"), (&["pdf"], "pdf"), (&["word", "file"], "word"), (&["word", "document"], "word"),
        (&["word", "doc"], "word"), (&["image", "file"], "image"), (&["image"], "image"), (&["photo"], "image"), (&["folder"], "folder"), (&["file"], "any"), (&["document"], "any"),
    ];
    let named = KINDS.iter().find_map(|(words, kind)| {
        let rest = rest.after(words)?;
        rest.after_any(&[&["called"], &["named"], &["with", "the", "name"]]).map(|name| (name, *kind))
    });
    let (name, kind) = named.or_else(|| KINDS.iter().find_map(|(words, kind)| rest.before(words).map(|name| (name, *kind))))?;
    // Words that describe the file instead of naming it: finding out which one takes more.
    const DESCRIBES: &[&str] = &[
        "i", "we", "he", "she", "they", "was", "were", "is", "that", "which", "this", "these", "yesterday", "today", "last", "latest", "recent", "newest", "old", "new", "another", "first", "sent", "shared", "from", "in", "on", "to", "and",
        "with", "about", "for", "attached", "same", "any", "all", "some", "me", "by", "of", "it", "his", "her", "their", "downloaded", "current",
    ];
    if name.words.is_empty() || name.words.len() > 6 || name.has(DESCRIBES) || name.is(&["google", "microsoft", "ms", "apple", "log", "source", "code"]) {
        return None;
    }
    Some(Errand::File { name: name.quoted(), kind: kind.into(), open })
}

/// The window a request is about, when it asks what is new there or answers what is open.
pub fn window_wanted(text: &str) -> Option<Window> {
    let words = split(text);
    let said = Said { text, words: &words }.polite();
    let asks_whats_new = said.has(&["new", "unread", "any", "anything", "check", "read", "summarize", "summarise", "latest", "missed", "mentions", "mentioned", "waiting", "catch"]);
    if said.starts(&["open"]) || said.starts(&["send"]) || said.starts(&["message"]) || said.starts(&["write"]) || said.starts(&["draft"]) {
        return None;
    }
    if asks_whats_new && said.has(&["teams"]) {
        return Some(Window::Chat("teams"));
    }
    if asks_whats_new && said.has(&["slack"]) {
        return Some(Window::Chat("slack"));
    }
    let mail = said.has(&["mail", "mails", "email", "emails", "inbox", "outlook"]);
    let answers = said.words.iter().take(3).any(|w| ["reply", "respond", "answer"].contains(&w.low.as_str())) || said.starts(&["write", "back"]);
    (mail && (asks_whats_new || answers)).then_some(Window::Mail)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(to: &str, text: &str, app: &str) -> Option<Errand> {
        Some(Errand::Message { to: to.into(), text: text.into(), app: app.into() })
    }
    fn play(what: &str, app: &str) -> Option<Errand> {
        Some(Errand::Play { what: what.into(), app: app.into() })
    }
    fn file(name: &str, kind: &str, open: bool) -> Option<Errand> {
        Some(Errand::File { name: name.into(), kind: kind.into(), open })
    }
    fn search(what: &str, on: &str) -> Option<Errand> {
        Some(Errand::Search { what: what.into(), on: on.into() })
    }

    #[test]
    fn a_message_is_read_with_its_words_as_they_were_said() {
        assert_eq!(read("Message Asha on Teams saying I'll be ten minutes late, start without me."), message("Asha", "I'll be ten minutes late, start without me.", "teams"));
        assert_eq!(read("Can you send a message to Rohan Mehta on Slack saying can you review it now?"), message("Rohan Mehta", "Can you review it now?", "slack"));
        assert_eq!(read("send Asha a message that says \"lunch at one\""), message("Asha", "Lunch at one", ""));
        assert_eq!(read("send a teams message to Asha saying thank you"), message("Asha", "Thank you", "teams"));
        for more in [
            "message Asha that I'll be late",
            "message her saying I'm late",
            "message Asha and Rohan saying hi",
            "message the team saying we ship today",
            "message Asha saying she should call me",
            "message Asha on WhatsApp saying hi",
            "send an email to Asha saying hi",
            "message Asha on Teams saying",
            "send a message to my manager saying I'm sick",
        ] {
            assert!(!matches!(read(more), Some(Errand::Message { .. })), "{more}: {:?}", read(more));
        }
    }

    #[test]
    fn music_is_played_by_name_or_left_to_the_player() {
        assert_eq!(read("Play Tum Hi Ho."), play("Tum Hi Ho", ""));
        assert_eq!(read("Can you play Shape of You by Ed Sheeran on Spotify?"), play("Shape of You by Ed Sheeran", "spotify"));
        assert_eq!(read("play some lo-fi on YouTube Music please"), play("lo-fi", "youtube music"));
        assert_eq!(read("play music"), play("", ""));
        assert_eq!(read("play some music on apple music"), play("", "apple music"));
        assert_eq!(read("Play Simon and Garfunkel"), play("Simon and Garfunkel", ""));
        assert_eq!(read("Tum Hi Ho bajao"), play("Tum Hi Ho", ""));
        assert_eq!(read("तुम ही हो बजाओ"), play("तुम ही हो", ""));
        for more in ["play the video", "play it", "play this on the TV", "play despacito on youtube", "play Tum Hi Ho and turn it up", "play the recording of yesterday", "play a game"] {
            assert_eq!(read(more), None, "{more}");
        }
    }

    #[test]
    fn the_player_and_the_volume_have_their_phrases() {
        let player = |c: &str| Some(Errand::Player { command: c.into() });
        assert_eq!(read("Pause."), player("pause"));
        assert_eq!(read("stop the music please"), player("pause"));
        assert_eq!(read("Next song"), player("next"));
        assert_eq!(read("अगला गाना"), player("next"));
        let volume = |c: &str| Some(Errand::Volume { to: c.into() });
        assert_eq!(read("Turn the volume down."), volume("down"));
        assert_eq!(read("volume बढ़ाओ"), volume("up"));
        assert_eq!(read("set the volume to 40%"), volume("40"));
        assert_eq!(read("set volume to 40 percent"), volume("40"));
        // A call's microphone, a slide, and a level that isn't one.
        for more in ["mute", "next", "stop", "volume 400"] {
            assert_eq!(read(more), None, "{more}");
        }
    }

    #[test]
    fn the_brightness_has_its_phrases_and_its_number() {
        let brightness = |c: &str| Some(Errand::Brightness { to: c.into() });
        assert_eq!(read("Can you increase the brightness?"), brightness("up"));
        assert_eq!(read("Brightness kam karo."), brightness("down"));
        assert_eq!(read("brightness बढ़ाओ"), brightness("up"));
        assert_eq!(read("Set the brightness to 40%."), brightness("40"));
        assert_eq!(read("brightness 70 percent"), brightness("70"));
        assert_eq!(read("full brightness"), brightness("100"));
        for more in ["brightness 400", "what's the brightness?", "increase the brightness of this photo", "set the brightness to normal", "make the logo brighter"] {
            assert_eq!(read(more), None, "{more}");
        }
    }

    #[test]
    fn what_the_mac_does_itself_is_asked_for_in_whole_phrases() {
        let system = |c: &str| Some(Errand::System { name: c.into() });
        for (said, name) in [
            ("Take a screenshot.", "screenshot"),
            ("Lock my screen please", "lock_screen"),
            ("laptop lock karo", "lock_screen"),
            ("Can you show the desktop?", "show_desktop"),
            ("Open Mission Control", "mission_control"),
            ("Switch back to the last app", "previous_app"),
            ("put this window on the left", "window_left"),
            ("Go to desktop 2", "desktop_2"),
            ("switch to desktop three", "desktop_3"),
            ("dim the keyboard", "keyboard_light_down"),
            ("Shut down my laptop", "shut_down"),
        ] {
            assert_eq!(read(said), system(name), "{said}");
        }
        // To whisp, to a server, to a file, or more than one thing.
        for more in ["go to sleep", "sleep", "restart", "restart the server", "log out", "lock it", "shut down the docker containers", "take a screenshot and send it to Asha", "desktop 12", "open the desktop files", "hide this row"] {
            assert!(!matches!(read(more), Some(Errand::System { .. })), "{more}: {:?}", read(more));
        }
    }

    #[test]
    fn a_phrase_means_one_thing_only() {
        let mut seen = std::collections::HashMap::new();
        for action in system::ACTIONS {
            for says in action.says {
                assert_eq!(read(says), Some(Errand::System { name: action.name.into() }), "\"{says}\" is read as something else");
                assert_eq!(seen.insert(*says, action.name), None, "\"{says}\" is there twice");
            }
        }
    }

    #[test]
    fn named_keys_are_pressed_as_said() {
        let keys = |c: &str| Some(Errand::Keys { combo: c.into() });
        assert_eq!(read("Press Command-Shift-5"), keys("cmd+shift+5"));
        assert_eq!(read("press control plus up"), keys("ctrl+up"));
        assert_eq!(read("hit command and k"), keys("cmd+k"));
        for more in ["press enter", "press send", "press command", "press the save button", "press command and tell me what happens"] {
            assert_eq!(read(more), None, "{more}");
        }
    }

    #[test]
    fn a_search_says_where() {
        assert_eq!(read("Google the weather in Pune"), search("the weather in Pune", "google"));
        assert_eq!(read("search for rust borrow checker on YouTube"), search("rust borrow checker", "youtube"));
        assert_eq!(read("Search Google for C++ templates."), search("C++ templates", "google"));
        for more in ["google docs", "search for the brokerage mail", "look for Asha"] {
            assert_eq!(read(more), None, "{more}");
        }
    }

    #[test]
    fn a_file_has_a_name() {
        assert_eq!(read("Open the brokerage plan Excel."), file("brokerage plan", "excel", true));
        assert_eq!(read("where is the Q3 budget file?"), file("Q3 budget", "any", false));
        assert_eq!(read("find the pdf called rent agreement"), file("rent agreement", "pdf", false));
        assert_eq!(read("open the downloads folder"), file("downloads", "folder", true));
        for more in [
            "open the file I was working on yesterday evening",
            "open the latest presentation",
            "open the email from Asha",
            "find the file Asha sent",
            "open Microsoft PowerPoint",
            "open Excel",
            "open a new file",
            "open Outlook",
        ] {
            assert_eq!(read(more), None, "{more}");
        }
    }

    #[test]
    fn a_question_about_a_window_names_it() {
        assert_eq!(window_wanted("Any new messages on Teams?"), Some(Window::Chat("teams")));
        assert_eq!(window_wanted("what did I miss on slack, check it"), Some(Window::Chat("slack")));
        assert_eq!(window_wanted("how many unread emails do I have?"), Some(Window::Mail));
        assert_eq!(window_wanted("Reply to this mail that Friday works"), Some(Window::Mail));
        for other in ["open Teams", "message Asha on Teams saying any news?", "write a mail to Asha about new laptops", "what's the weather"] {
            assert_eq!(window_wanted(other), None, "{other}");
        }
    }
}
