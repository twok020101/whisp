//! What some heard words may do.
//!
//! The microphone hears more than what is meant for whisp: colleagues, a call, its user talking
//! to somebody else. Taking all of it for requests lost the task in progress again and again. So
//! what words may do depends on three things: what whisp is doing, how the words came (after the
//! key or the name, or unasked), and whether the voice was proven to be the user's.
//!
//! While a task runs only a few words get in: "stop", which ends it, and "no, the other file" or
//! "wait, …", which is handed to it. New work needs the key or the name, and waits its turn. All
//! else is for somebody else, and nothing changes.
//!
//! Words alone can't tell "Leave it" said to whisp from "Leave it" said to a colleague. In a
//! voice nobody vouched for, such words only make whisp pause, and count when they are said
//! again. "Stop", "cancel that" or "ruk jao" always count: hardly anyone says them to a person,
//! and a new user, whose voice whisp doesn't know yet, must be able to stop it.
//!
//! Plain rules on text, in English and Hindi, in both of its scripts. No model is asked what
//! counts as a stop or a yes.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::owner::Is;

/// What whisp is doing when the words come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doing {
    /// Nothing.
    Idle,
    /// A task is under way, silently or while whisp talks.
    Working,
    /// The task is done and its answer is still being read aloud.
    Answering,
    /// It has answered and listens for what comes next. `asked`: the answer ended in a question.
    After { asked: bool },
}

/// How the words came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// The key, the app's button, or typed: someone at this Mac asked.
    Key,
    /// After its name.
    Name,
    /// Nobody called whisp: said over its voice, or after its answer. Whether the voice was
    /// proven to be the user's decides what the words may do.
    Unasked(Is),
}

impl How {
    /// The key or the name: surely for whisp, whoever's voice it is.
    pub fn called(self) -> bool {
        matches!(self, How::Key | How::Name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    pub doing: Doing,
    pub how: How,
    /// Something like it was said moments ago, and was not sure enough to count.
    pub again: bool,
    /// Whisp was told to wait, or a lone "no", and this is what came next.
    pub more: bool,
}

/// What the words may do. `sure: false`: they may have been meant for somebody else, and the
/// model is told so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Meant {
    /// Not for whisp: nothing changes, and its voice goes on where it was.
    Nothing,
    /// Like `Nothing`, but it is the user who talks while a task runs: the card says how to get
    /// a word in.
    NeedsName,
    /// Maybe a stop, but people say this to each other too: whisp pauses for a moment, and it
    /// counts when it is said again.
    Perhaps,
    /// They don't want to hear it; the work goes on. `all`: nothing more of this task either ("Be
    /// quiet"), not only what is being said now ("Got it").
    Quiet { all: bool },
    /// End what whisp is doing, now.
    Stop,
    /// End it and do this instead ("Stop and open Slack").
    Instead,
    /// Hold still: more is coming ("Wait.").
    Wait,
    /// A "no" by itself: what is wrong comes next, or nothing does.
    No,
    /// A change to the running task ("No, the other file").
    Change { sure: bool },
    /// Go on with what was stopped or is waiting.
    GoOn,
    /// Something to do or to answer.
    Request { sure: bool },
}

/// What the words say, whoever they are for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Said {
    /// `plain`: not something people often say to each other.
    Stop { plain: bool },
    /// A stop, and then what they want: "Stop. The other one."
    StopThen,
    /// "Stop and open Slack."
    Instead,
    Quiet { plain: bool },
    Wait,
    No,
    Change,
    GoOn,
    Thanks,
    /// "Hmm", "haan", "okay": I'm listening.
    Nod,
    Other,
}

/// A change is a short sentence. A longer one that starts with "no" is a conversation.
const MAX_CHANGE_WORDS: usize = 12;
/// The most words an unknown voice may use to answer a question whisp asked.
const MAX_REPLY_WORDS: usize = 6;
/// The most words in a yes.
const MAX_YES_WORDS: usize = 5;

/// What these words may do now.
pub fn meant(text: &str, now: Now) -> Meant {
    let mut said = said(text, now.how.called());
    // "Wait." Then, a moment later: "The March one."
    if now.more && said == Said::Other && (now.how.called() || count(text) <= MAX_CHANGE_WORDS) {
        said = Said::Change;
    }
    match now.how {
        How::Key | How::Name => surely(said, now, true),
        How::Unasked(Is::Them) => match said {
            // "Stop it, yaar" names who it is for.
            Said::Stop { .. } if !now.again && to_somebody(text) => Meant::Perhaps,
            said => surely(said, now, false),
        },
        How::Unasked(Is::Unsure) => perhaps(said, text, now),
        // Someone else's words do nothing. Only a repeated "stop" does: the voice check may be
        // wrong about its own user (a cold, a new microphone), and they must be able to stop it.
        How::Unasked(Is::Another) => match said {
            Said::Stop { plain: true } if now.again && now.doing != Doing::Idle => Meant::Stop,
            _ => Meant::Nothing,
        },
    }
}

/// What the user's words do. `called`: they used the key or the name.
fn surely(said: Said, now: Now, called: bool) -> Meant {
    let busy = now.doing == Doing::Working;
    let open = matches!(now.doing, Doing::After { .. } | Doing::Idle);
    let asked = now.doing == Doing::After { asked: true };
    match said {
        Said::Stop { .. } => Meant::Stop,
        Said::StopThen | Said::Instead if open => Meant::Request { sure: true },
        Said::StopThen | Said::Instead => Meant::Instead,
        Said::Quiet { plain } => Meant::Quiet { all: plain },
        Said::Wait if now.doing != Doing::Idle => Meant::Wait,
        // An answer to its question, or to nothing in particular: the model knows.
        Said::No if open => Meant::Request { sure: true },
        Said::No => Meant::No,
        Said::Change if busy => Meant::Change { sure: called },
        Said::Change => Meant::Request { sure: true },
        Said::GoOn if asked => Meant::Request { sure: true },
        Said::GoOn => Meant::GoOn,
        // They have heard enough of the answer.
        Said::Thanks if now.doing == Doing::Answering => Meant::Quiet { all: false },
        Said::Thanks | Said::Nod if asked || (called && open) => Meant::Request { sure: true },
        Said::Thanks | Said::Nod => Meant::Nothing,
        Said::Other if busy && !called => Meant::NeedsName,
        // Over its answer they may be talking to a colleague: the model is told so.
        Said::Wait | Said::Other => Meant::Request { sure: called || open },
    }
}

/// What words may do in a voice nobody vouched for.
fn perhaps(said: Said, text: &str, now: Now) -> Meant {
    match now.doing {
        Doing::Idle => return Meant::Nothing,
        // After its answer: a short reply to its question, or a change. Talk between other
        // people is neither, and the ear closes without a word.
        Doing::After { asked } => {
            return match said {
                Said::Stop { plain: true } if !to_somebody(text) => Meant::Stop,
                Said::Change | Said::Instead | Said::StopThen => Meant::Request { sure: false },
                // An answer is short, asks nothing back and names nobody.
                _ if asked && count(text) <= MAX_REPLY_WORDS && !to_somebody(text) && !sentences(text).iter().any(|s| s.asks) => Meant::Request { sure: false },
                _ => Meant::Nothing,
            };
        }
        Doing::Working | Doing::Answering => {}
    }
    let twice = |meant: Meant| if now.again { meant } else { Meant::Perhaps };
    match said {
        Said::Stop { plain: true } if !to_somebody(text) => Meant::Stop,
        Said::StopThen => Meant::Stop,
        Said::Stop { .. } => twice(Meant::Stop),
        Said::Quiet { plain: true } if !to_somebody(text) => Meant::Quiet { all: true },
        Said::Quiet { plain } => twice(Meant::Quiet { all: plain }),
        Said::Wait => twice(Meant::Wait),
        Said::No => twice(Meant::No),
        // Only a voice whisp knows may throw work away for other work.
        Said::Change | Said::Instead if now.doing == Doing::Working => Meant::Change { sure: false },
        Said::Change | Said::Instead => Meant::Request { sure: false },
        Said::GoOn => Meant::GoOn,
        Said::Thanks | Said::Nod | Said::Other => Meant::Nothing,
    }
}

/// Reads the words by themselves. `called`: they are surely for whisp, so a long sentence or a
/// trailing "instead" is a change too.
fn said(text: &str, called: bool) -> Said {
    let all = sentences(text);
    let spoken: Vec<&Sentence> = all.iter().filter(|s| !s.core.is_empty()).collect();
    if all.iter().any(|s| is(THANKS, s)) && all.iter().all(|s| s.core.is_empty() || is(THANKS, s)) {
        return Said::Thanks;
    }
    if spoken.is_empty() {
        return Said::Nod;
    }
    let noes = noes(&all);
    if noes >= 3 {
        return Said::Stop { plain: false };
    }
    if noes > 0 {
        return Said::No;
    }
    // "No. Wait." is "wait".
    let rest: Vec<&Sentence> = spoken.iter().filter(|s| !s.core.iter().all(|w| w == "no" || w == "nahi")).copied().collect();
    let every = |lists: &[&[&str]]| rest.iter().all(|s| lists.iter().any(|l| is(l, s) || is_after_no(l, s)));
    if rest.iter().any(|s| is(STOP, s) || is_after_no(STOP, s)) {
        let next = rest.iter().any(|s| !is(STOP, s) && !is(STOP_OR_LEAVE, s) && !is_after_no(STOP, s) && (opens(CHANGE, &s.core) || points(&s.core)));
        return if next { Said::StopThen } else { Said::Stop { plain: true } };
    }
    if every(&[STOP_OR_LEAVE]) {
        return Said::Stop { plain: false };
    }
    if every(&[QUIET, QUIET_OR_CLEAR]) {
        return Said::Quiet { plain: every(&[QUIET]) };
    }
    if every(&[WAIT]) {
        return Said::Wait;
    }
    if spoken.iter().any(|s| opens(INSTEAD, &s.core)) {
        return Said::Instead;
    }
    if called || count(text) <= MAX_CHANGE_WORDS {
        let change = spoken.iter().enumerate().any(|(i, s)| {
            let behind = |n: usize| s.core.len() > n || spoken.len() > i + 1;
            let instead_of = s.core.len() > 1 && s.core[0] == "instead" && s.core[1] == "of";
            points(&s.core)
                || (!instead_of && opens(CHANGE, &s.core) && !opens(NOT_A_NO, &s.core))
                || (1..=2).any(|n| s.core.len() >= n && whole(BEFORE_MORE, &s.core[..n]) && behind(n))
                || (called && s.core.last().is_some_and(|w| w == "instead"))
        });
        if change {
            return Said::Change;
        }
    }
    if every(&[GO_ON]) {
        return Said::GoOn;
    }
    if count(text) <= 4 && all.iter().flat_map(|s| &s.words).all(|w| NOD.contains(&w.as_str()) || filler(w)) {
        return Said::Nod;
    }
    Said::Other
}

/// Whether these words mean nothing whisp knows, so that a short one is worth reading again.
pub fn is_other(text: &str) -> bool {
    said(text, false) == Said::Other
}

/// The Hindi stop in words read with `HINDI_STOPS` as hints, in one spelling: told to expect them
/// Whisper writes "Ruko." for most "रुक जाओ" too, and said again it must come out the same.
pub fn hindi_stop(text: &str) -> Option<&'static str> {
    let all = sentences(text);
    let only = |ways: &[&str]| all.iter().any(|s| is(ways, s)) && all.iter().all(|s| s.core.is_empty() || is(ways, s));
    [HINDI_STOPS[0], HINDI_STOPS[2]].into_iter().zip([&["ruko", "ruk jao", "ruko jao"][..], &["bas karo"]]).find(|(_, ways)| only(ways)).map(|(stop, _)| stop)
}

/// The hints for that. Only Hindi: "Stop." and "Wait." are read well without, and as hints they
/// were written for a colleague's "चुप रहो यार".
pub const HINDI_STOPS: &[&str] = &["Ruko.", "Ruk jao.", "Bas karo."];

/// An answer to a yes/no question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    /// Neither. Never taken for a yes.
    Unclear,
}

/// Reads the answer to `question` (what whisp is about to do: `press "Send" in Mail (send)`).
///
/// The whole answer must be a yes, not have one in it: "Okay, please send me the deck" is for
/// somebody else. In a quiet room, or with the key or the name, any yes will do. With others
/// talking (`others`), or in a voice nobody vouched for, it takes the action's own word ("send
/// it", "bhej do"): "yes", "okay" and "go ahead" are all over an office. And a voice nobody
/// vouched for must say nothing else: "Yes, send it. I'll put the comments there only" and
/// "Haan bhai, bhej do" are two colleagues about a mail.
pub fn answer(text: &str, how: How, others: bool, question: &str) -> Answer {
    if how == How::Unasked(Is::Another) {
        return Answer::Unclear;
    }
    let sure = how != How::Unasked(Is::Unsure);
    let verbs = verbs(question);
    let all = sentences(text);
    // A no is never too quick: it only means that nothing is done.
    if noes(&all) > 0 || all.iter().any(|s| no(s, &verbs)) {
        return Answer::No;
    }
    let is_yes = |s: &Sentence, own_word: bool| !s.asks && yes(&s.words, &verbs, own_word);
    let named = all.iter().any(|s| is_yes(s, true));
    if !sure && to_somebody(text) {
        return Answer::Unclear;
    }
    if all.iter().all(|s| is_yes(s, false) || s.words.iter().all(|w| filler(w)) || is(THANKS, s)) {
        let any_yes_will_do = how.called() || (sure && !others);
        let short = count(text) <= MAX_YES_WORDS && all.iter().any(|s| is_yes(s, false));
        return if named || (any_yes_will_do && short) { Answer::Yes } else { Answer::Unclear };
    }
    // "No, make it Thursday": the words are for the model.
    if sure && matches!(said(text, how.called()), Said::Stop { .. } | Said::StopThen | Said::Instead | Said::Change) {
        return Answer::No;
    }
    // Somebody else may have talked before or after it.
    if named && sure { Answer::Yes } else { Answer::Unclear }
}

/// What to say for a yes that always counts: "send it".
pub fn yes_words(question: &str) -> String {
    match verbs(question).first() {
        Some(verb) => match *verb {
            "log out" | "sign out" | "shut down" | "sign in" => (*verb).to_owned(),
            verb => format!("{verb} it"),
        },
        None => "yes, do it".to_owned(),
    }
}

/// Whether these words are a yes and nothing else. `own_word`: one of `verbs` must be in it.
fn yes(words: &[String], verbs: &[&str], own_word: bool) -> bool {
    let (rest, before) = after_yes(words);
    if rest.is_empty() {
        return before && (!own_word || (verbs.is_empty() && whole(YES_DO_IT, &core(words))));
    }
    // "Yes, go ahead and send it."
    let rest = if before && rest[0] == "and" { &rest[1..] } else { rest };
    let named = (1..=rest.len().min(4)).rev().find(|n| verbs.iter().any(|v| names(v, &rest[..*n].concat())));
    named.is_some_and(|n| after_yes(&rest[n..]).0.is_empty())
}

/// Whether these words are a no and nothing else, whoever says it.
fn no(s: &Sentence, verbs: &[&str]) -> bool {
    let core = after_yes(&s.core).0;
    if is(NO, s) || whole(NO, core) {
        return true;
    }
    // "Don't delete it", "nahi, mat bhejo".
    let rest = &core[core.iter().take_while(|w| ["no", "nahi"].contains(&w.as_str())).count()..];
    let rest = match rest {
        [a, b, rest @ ..] if a == "do" && b == "not" => rest,
        [a, rest @ ..] if a == "don't" || a == "mat" => rest,
        _ => return false,
    };
    verbs.iter().any(|v| names(v, &rest.concat()))
}

/// Whether `said` (without spaces) is this action in one of the ways people name it.
fn names(verb: &str, said: &str) -> bool {
    let own = said.strip_prefix(verb.replace(' ', "").as_str());
    own.is_some_and(|rest| ["", "it", "that", "this", "them", "karo", "karodo"].contains(&rest))
        || HINDI_VERBS.iter().any(|(v, ways)| *v == verb && ways.contains(&said))
}

/// The words after the yes words and fillers at the front, and whether there were yes words.
fn after_yes(mut words: &[String]) -> (&[String], bool) {
    let mut any = false;
    loop {
        if let Some(n) = (1..=words.len().min(3)).rev().find(|n| whole(YES, &words[..*n])) {
            words = &words[n..];
            any = true;
        } else if words.first().is_some_and(|w| filler(w)) {
            words = &words[1..];
        } else {
            return (words, any);
        }
    }
}

/// The actions named in a question, the one to say first. The button's name or the command says
/// best what it is: "install or remove software: `brew uninstall jq`" is no install.
fn verbs(question: &str) -> Vec<&'static str> {
    let find = |text: &str| -> Vec<&'static str> {
        let text = text.to_lowercase();
        let text = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
        VERBS.iter().filter(|v| format!(" {text} ").contains(&format!(" {v} "))).copied().collect()
    };
    let quoted = find(&question.split(['`', '"']).skip(1).step_by(2).collect::<Vec<_>>().join(" "));
    if quoted.is_empty() { find(question) } else { quoted }
}

/// The actions whisp asks about, the telling ones first: "press "Send" in Mail" is a send.
const VERBS: &[&str] = &[
    "send", "delete", "remove", "erase", "buy", "pay", "purchase", "order", "submit", "post", "publish", "push", "merge", "deploy",
    "install", "uninstall", "log out", "sign out", "sign in", "restart", "shut down", "discard", "transfer", "approve", "allow",
    "authorize", "confirm", "reset", "revoke", "terminate", "empty", "rewrite", "throw", "drop", "start", "change", "write", "run",
    "type", "set", "choose", "click", "press",
];

/// How the Hindi for them is said, without spaces, spelled as in `SPELLINGS`. "Send karo" and
/// "send kar do" work for every verb.
const HINDI_VERBS: &[(&str, &[&str])] = &[
    // "Haan, Beige to." and "Haan, Beige.": what Whisper made of "हाँ, भेज दो" with English set. Not
    // "bhej du", which is how a colleague asks whether to.
    ("send", &["bhejdo", "bhejo", "bhejto", "bhej"]),
    ("delete", &["hatado", "mitado"]),
    ("remove", &["hatado"]),
    ("erase", &["mitado"]),
    ("buy", &["kharidlo"]),
    ("run", &["chalado"]),
    ("change", &["badaldo"]),
];

/// One sentence, its words spelled one way.
struct Sentence {
    words: Vec<String>,
    /// Without the fillers and names around it, repeats once: "Okay, stop stop, yaar" is "stop".
    core: Vec<String>,
    asks: bool,
}

fn sentences(text: &str) -> Vec<Sentence> {
    let mut out = Vec::new();
    for part in text.split_inclusive(['.', '?', '!', '।', ';', '…', '\n']) {
        let words = words(part);
        if !words.is_empty() {
            let core = core(&words);
            out.push(Sentence { words, core, asks: part.trim_end().ends_with('?') });
        }
    }
    out
}

fn count(text: &str) -> usize {
    words(text).len()
}

/// Lower-case words, each in the one spelling the lists below use.
fn words(text: &str) -> Vec<String> {
    static TABLE: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut table = HashMap::new();
        for (one, ways) in SPELLINGS {
            for way in letters(ways) {
                table.insert(way, *one);
            }
        }
        table
    });
    let mut out = Vec::new();
    for word in letters(text) {
        match table.get(&word) {
            // "Kardo" is two words.
            Some(one) => out.extend(one.split(' ').map(str::to_owned)),
            None => out.push(word),
        }
    }
    out
}

/// Splits into words. Rust doesn't count Devanagari's vowel signs and joining mark as letters,
/// so they are named here; without them "रुको" falls apart. The dot under a letter (ज़), the
/// moon over one (हाँ) and invisible joiners come and go in what Whisper writes: they are made
/// alike.
fn letters(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut word = String::new();
    for c in text.to_lowercase().chars().chain([' ']) {
        match c {
            '\u{2019}' | '\'' => word.push('\''),
            '\u{93c}' | '\u{200c}' | '\u{200d}' => {}
            '\u{901}' => word.push('\u{902}'),
            // The letters that have the dot built in.
            '\u{958}'..='\u{95f}' => word.push(['क', 'ख', 'ग', 'ज', 'ड', 'ढ', 'फ', 'य'][c as usize - 0x958]),
            c if c.is_alphanumeric() || matches!(c, '\u{900}'..='\u{963}' | '\u{971}'..='\u{97f}') => word.push(c),
            _ => {
                let done = word.trim_matches('\'');
                if !done.is_empty() {
                    out.push(done.to_owned());
                }
                word.clear();
            }
        }
    }
    out
}

fn filler(word: &str) -> bool {
    FILLERS.contains(&word) || PEOPLE.contains(&word)
}

/// Whether it names who it is said to: "Stop it, yaar."
fn to_somebody(text: &str) -> bool {
    words(text).iter().any(|w| PEOPLE.contains(&w.as_str()))
}

fn core(words: &[String]) -> Vec<String> {
    let mut words = words;
    while words.first().is_some_and(|w| filler(w)) {
        words = &words[1..];
    }
    loop {
        if words.last().is_some_and(|w| filler(w)) {
            words = &words[..words.len() - 1];
        } else if words.len() >= 2 && words[words.len() - 2] == "thank" && words[words.len() - 1] == "you" {
            words = &words[..words.len() - 2];
        } else {
            break;
        }
    }
    once(words)
}

/// Said over and over is said once: "stop stop stop", "hold on, hold on".
fn once(words: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in words {
        if out.last() != Some(w) {
            out.push(w.clone());
        }
    }
    for n in 1..=out.len() / 2 {
        if out.len() % n == 0 && out.chunks(n).all(|c| c == &out[..n]) {
            out.truncate(n);
            break;
        }
    }
    out
}

/// Whether it says the same as `before`: "Leave it, leave it!" after "Leave it." Another of the
/// everyday words ("Enough.") is just more talk.
pub fn repeats(text: &str, before: &str) -> bool {
    let said = |t: &str| once(&sentences(t).into_iter().flat_map(|s| s.core).collect::<Vec<_>>());
    let said_now = said(text);
    !said_now.is_empty() && said_now == said(before)
}

/// How often it says "no", when it says nothing else.
fn noes(all: &[Sentence]) -> usize {
    let mut n = 0;
    for w in all.iter().flat_map(|s| &s.words).filter(|w| !filler(w)) {
        if !["no", "nope", "nah", "nahi"].contains(&w.as_str()) {
            return 0;
        }
        n += 1;
    }
    n
}

/// Whether the words are one of these phrases. Compared without spaces: Whisper writes
/// "Baskaro" too.
fn whole(phrases: &[&str], words: &[String]) -> bool {
    let said = words.concat();
    !said.is_empty() && phrases.iter().any(|p| p.bytes().filter(|b| *b != b' ').eq(said.bytes()))
}

/// Whether the sentence is one of these phrases, with or without the fillers around it ("just a
/// second" starts with one).
fn is(phrases: &[&str], s: &Sentence) -> bool {
    whole(phrases, &s.core) || whole(phrases, &once(&s.words))
}

/// "No, stop."
fn is_after_no(phrases: &[&str], s: &Sentence) -> bool {
    let skip = s.core.iter().take_while(|w| ["no", "nahi"].contains(&w.as_str())).count();
    skip > 0 && whole(phrases, &once(&s.core[skip..]))
}

/// Whether the sentence starts with one of these phrases.
fn opens(phrases: &[&str], core: &[String]) -> bool {
    (1..=core.len().min(3)).any(|n| whole(phrases, &core[..n]))
}

/// A whole sentence that points at another one: "the second file", "pehla wala".
fn points(core: &[String]) -> bool {
    let core = match core.first() {
        Some(w) if w == "the" || w == "that" => &core[1..],
        _ => core,
    };
    let [which, what] = core else { return false };
    let (which, what) = (which.as_str(), what.as_str());
    (what == "wala" && WHICH_HINDI.contains(&which)) || (["one", "file", "tab"].contains(&what) && WHICH.contains(&which))
}

// The lists. A phrase is written once, in the spelling `SPELLINGS` gives its words.

/// Ends what whisp is doing, whoever says it.
const STOP: &[&str] = &[
    "stop", "stop it", "stop that", "stop this", "stop there", "stop talking", "stop working", "stop everything", "stop the task",
    "cancel", "cancel it", "cancel that", "cancel this", "cancel everything", "cancel the task", "don't do that", "don't do it",
    "abort", "pause", "ruk", "ruk jao", "rook jao", "band karo", "band karo do", "mat karo", "stop karo", "stop karo do", "cancel karo",
    "cancel karo do",
];

/// A stop that colleagues also say to each other about anything.
const STOP_OR_LEAVE: &[&str] = &[
    "never mind", "nevermind", "forget it", "forget that", "leave it", "leave that", "drop it", "enough", "that's enough", "don't", "ruko", "bas",
    "bas karo", "rehne do", "chhodo", "chhod do", "jaane do", "mat",
];

/// Ends what whisp is saying.
const QUIET: &[&str] = &["quiet", "be quiet", "shut up", "shush", "chup", "chup karo", "chup raho", "chup ho jao"];
const QUIET_OR_CLEAR: &[&str] = &["got it", "i got it", "samajh gaya", "samajh aa gaya"];
const THANKS: &[&str] = &["thanks", "thank you", "ok thanks", "ok thank you", "achha thanks", "ok thanks yaar"];

const WAIT: &[&str] = &[
    "wait", "wait a minute", "wait a second", "hold on", "hold on a second", "hold on a minute", "hang on", "hang on a second", "one second",
    "one minute", "one moment", "just a second", "just a minute", "just a moment", "give me a second", "give me a minute", "ek minute",
    "ek second", "zara ruko", "thoda ruko", "ek minute ruko", "ek second ruko",
    // What whisp's own model writes for "एक minute रुको" with English set.
    "one minute wait", "one minute ruko",
];

/// Drops the running task for what follows.
const INSTEAD: &[&str] = &[
    "stop and", "stop that and", "cancel and", "cancel that and", "forget that and", "leave that and", "ruko aur", "chhodo aur",
];

/// Opens a sentence that changes the running task.
const CHANGE: &[&str] = &[
    "no", "nope", "nah", "not that", "not this", "not the", "not him", "not her", "not them", "not here", "wrong", "actually", "instead",
    "don't", "do not", "i meant", "i said", "the other one", "the other file", "other one", "change it", "change that", "make it", "make that",
    "that's wrong", "that's not", "that's the wrong", "nahi", "galat", "woh nahi", "yeh nahi", "dusra", "mera matlab", "iski jagah",
    "uski jagah", "iski bajay", "balki", "mat", "asal mein",
];

/// These start with "no" and turn nothing down.
const NOT_A_NO: &[&str] = &["no problem", "no worries", "no idea", "no doubt", "no one"];

/// The same, but only with more words behind it: "wait, the other file".
const BEFORE_MORE: &[&str] = &[
    "wait", "hold on", "hang on", "stop", "cancel", "leave it", "never mind", "forget it", "enough", "ruko", "ruk jao", "ek minute", "bas",
    "rehne do", "chhodo",
];

const WHICH: &[&str] = &[
    "first", "second", "third", "last", "latest", "other", "left", "right", "top", "bottom", "old", "older", "new", "newer", "next",
    "previous", "big", "bigger", "small", "smaller",
];
const WHICH_HINDI: &[&str] = &[
    "pehla", "dusra", "teesra", "aakhri", "agla", "pichla", "upar", "neeche", "naya", "purana", "bada", "chhota", "woh", "yeh",
];

/// Goes on with what was stopped.
const GO_ON: &[&str] = &[
    "carry on", "go on", "continue", "keep going", "resume", "finish it", "finish that", "chalu rakho", "jaari rakho", "aage badho", "aage bolo",
    "karte raho", "continue karo", "poora karo",
];

const NOD: &[&str] = &[
    "mm", "mmm", "mhm", "mmhmm", "hm", "hmm", "uh", "huh", "um", "ah", "aha", "oh", "yeah", "yes", "yep", "right", "ok", "sure", "nice",
    "great", "cool", "haan", "ji", "achha", "theek", "hai", "sahi", "हम्म", "हं",
];

const YES: &[&str] = &[
    "yes", "yeah", "yep", "yup", "sure", "ok", "alright", "all right", "fine", "correct", "confirm", "confirmed", "absolutely", "definitely",
    "please", "please do", "of course", "sounds good", "that's right", "that's fine", "go ahead", "do it", "haan", "ji", "theek hai", "theek",
    "chalo", "bilkul", "sahi hai", "sahi", "karo", "karo do",
];

/// A yes that counts anywhere when the question names no action.
const YES_DO_IT: &[&str] = &["yes do it", "yes do that", "yes go ahead", "yes please do it", "haan karo", "haan karo do", "haan ji karo do"];

const NO: &[&str] = &[
    "no", "nope", "nah", "no thanks", "no thank you", "don't", "don't send", "don't send it", "do not send", "do not send it", "don't do it",
    "don't do that", "not now", "not yet", "not this", "not that", "later", "cancel", "cancel it", "cancel that", "stop", "stop it", "never mind",
    "leave it", "no don't", "no don't send it", "no stop", "no wait", "nahi", "mat", "mat bhejo", "mat karo", "nahi mat bhejo",
    "nahi mat karo", "abhi nahi", "baad mein", "baad me", "rehne do", "ruko", "bas",
];

/// Said around a sentence without changing it, and whisp's own name.
const FILLERS: &[&str] = &[
    "hey", "oh", "ok", "please", "um", "uh", "umm", "hmm", "mm", "so", "well", "now", "just", "thanks", "arre", "are", "abe", "achha", "ji",
    "ab", "na", "wisp", "whisp", "wispr", "विस्प", "व्हिस्प",
];

/// Words for the person it is said to.
const PEOPLE: &[&str] = &["man", "yaar", "bhai", "boss", "sir", "bro", "dude", "guys"];

/// How the words above are written: Hindi in Latin letters and in its own script, and English in
/// Devanagari. Each is turned into the first spelling, so "Stop करो" and "एक minute" just work.
const SPELLINGS: &[(&str, &str)] = &[
    ("ruk", "रुक रूक"),
    ("ruko", "rukho ruku rukku rukiye rukiyega रुको रूको रुकिए रुकिये"),
    ("jao", "jaao jau jow ja jaiye jaye जाओ जा जाइए जाइये"),
    ("ruk jao", "rukjao rukja रुकजाओ"),
    ("bas", "bass bus बस"),
    ("karo", "kar kariye kijiye करो कर करिए कीजिए"),
    ("karo do", "kardo करदो"),
    ("bas karo", "buskaro buskaru"),
    ("do", "de dijiye दो दे दीजिए दीजिये"),
    ("band", "bandh बंद बन्द"),
    ("rehne", "rahne रहने"),
    ("rehne do", "rehnedo rahnedo रहनेदो"),
    ("chhodo", "chodo choro chhoro छोड़ो"),
    ("chhod", "chod chhor छोड़"),
    ("jaane", "jane जाने"),
    ("mat", "मत"),
    ("nahi", "nahin nahee nai nhi naheen नहीं नही"),
    ("ek", "eek एक"),
    ("one", "1"),
    ("minute", "min minat minit मिनट मिनिट"),
    ("second", "sec सेकंड सेकेंड सेकण्ड"),
    ("zara", "jara ज़रा"),
    ("thoda", "thora थोड़ा"),
    ("galat", "ghalat गलत"),
    ("woh", "wo vo voh vah वो वह"),
    ("yeh", "ye yah ये यह"),
    ("dusra", "doosra dusri doosri dusre doosre दूसरा दूसरी दूसरे"),
    ("teesra", "teesri tisra तीसरा तीसरी"),
    ("pehla", "pahla pehli pahli पहला पहली"),
    ("aakhri", "akhri aakhiri आखिरी आख़री"),
    ("agla", "agli अगला अगली"),
    ("pichla", "pichli पिछला पिछली"),
    ("upar", "oopar ऊपर"),
    ("neeche", "niche नीचे"),
    ("naya", "nayi नया नयी नई"),
    ("purana", "purani पुराना पुरानी"),
    ("bada", "badi बड़ा बड़ी"),
    ("chhota", "chhoti chota choti छोटा छोटी"),
    ("wala", "wali waala waali vala vali wale वाला वाली वाले"),
    ("mera", "मेरा"),
    ("matlab", "मतलब"),
    ("iski", "iske इसकी इसके"),
    ("uski", "uske उसकी उसके"),
    ("jagah", "जगह"),
    ("bajay", "bajaye बजाय बजाए"),
    ("balki", "बल्कि"),
    ("chup", "चुप"),
    ("raho", "रहो"),
    ("ho", "हो"),
    ("samajh", "samaj समझ"),
    ("gaya", "gayi gya गया गयी गई"),
    ("aa", "आ"),
    ("aur", "और"),
    ("haan", "han haa haanji हाँ हां हा"),
    ("ji", "jee जी"),
    ("theek", "thik teek ठीक"),
    ("hai", "है"),
    ("achha", "acha accha achchha अच्छा"),
    ("sahi", "सही"),
    ("bilkul", "बिल्कुल बिलकुल"),
    ("chalo", "चलो"),
    ("bhej", "bej beige beege भेज भेष"),
    ("bhejo", "भेजो"),
    ("bhej do", "bhejdo भेजदो"),
    ("hata", "हटा"),
    ("mita", "मिटा"),
    ("chala", "चला"),
    ("badal", "बदल"),
    ("kharid", "खरीद"),
    ("lo", "लो"),
    ("asal", "असल"),
    ("abhi", "अभी"),
    ("baad", "बाद"),
    ("mein", "में"),
    ("chalu", "chaalu चालू"),
    ("jaari", "jari जारी"),
    ("rakho", "रखो"),
    ("aage", "आगे"),
    ("badho", "बढ़ो"),
    ("bolo", "बोलो"),
    ("karte", "करते"),
    ("poora", "pura poori puri पूरा पूरी"),
    ("stop", "स्टॉप स्टाप"),
    ("cancel", "कैंसल कैंसिल"),
    ("wait", "वेट"),
    ("ok", "okay okey ओके"),
    ("yes", "यस"),
    ("no", "नो"),
    ("don't", "dont"),
    ("please", "pls plz प्लीज़"),
    ("send", "सेंड"),
    ("delete", "डिलीट"),
    ("continue", "कंटिन्यू"),
    ("yaar", "yar यार"),
    ("bhai", "भाई"),
    ("arre", "arey aare अरे"),
    ("ab", "अब"),
    ("na", "ना"),
    ("sir", "सर"),
];

#[cfg(test)]
pub mod testing {
    /// Ways people tell a machine to stop, wait or be quiet: 64 of them, in three scripts. Written
    /// for the audit of the stopping code, not for these rules.
    pub const WAYS_TO_STOP: &str = include_str!("testdata/ways-to-say-stop.tsv");
    /// 253 sentences heard near a desk, none of them meant for whisp.
    pub const OFFICE_TALK: &str = include_str!("testdata/office-talk.tsv");

    /// The sentences of one of the lists above.
    pub fn lines(list: &'static str) -> Vec<&'static str> {
        list.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('\t')).map(|(_, words)| words.trim()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{lines, OFFICE_TALK, WAYS_TO_STOP};
    use super::*;

    const THEM: How = How::Unasked(Is::Them);
    const UNSURE: How = How::Unasked(Is::Unsure);
    const ANOTHER: How = How::Unasked(Is::Another);
    const SEND: &str = "press \"Send\" in Mail (send)";

    fn now(doing: Doing, how: How) -> Now {
        Now { doing, how, again: false, more: false }
    }

    fn working(text: &str, how: How) -> Meant {
        meant(text, now(Doing::Working, how))
    }

    /// Every question whisp can ask, as the safety rules word them.
    const QUESTIONS: &[&str] = &[
        SEND,
        "press return in Slack (it may send)",
        "press cmd+delete in Finder (it may delete)",
        "press \"Move to Trash\" in Finder (trash)",
        "press \"Delete\" in Finder (delete)",
        "delete ~/dev/notes.txt",
        "press \"Buy now\" in Safari (buy)",
        "press \"Post\" in Safari (post)",
        "press \"Submit\" in Chrome (submit)",
        "press \"Install\" in Chrome (install)",
        "push to the remote: `git push`",
        "change a pull request: `gh pr merge 12`",
        "install or remove software: `brew uninstall jq`",
        "run `launchctl unload x`",
        "type `cargo run` in Warp",
        "change System Settings",
        "restart the Mac",
        "shut the Mac down",
        "log out",
        "empty the Trash",
        "keys in Slack",
        "write to ~/notes.txt",
        "throw away local changes: `git checkout -- .`",
    ];

    #[test]
    fn every_way_to_say_stop_is_understood() {
        let ways = lines(WAYS_TO_STOP);
        assert_eq!(ways.len(), 64);
        for how in [How::Key, How::Name, THEM] {
            let mut counts = [0; 5];
            for way in &ways {
                counts[match working(way, how) {
                    Meant::Stop => 0,
                    Meant::Wait => 1,
                    Meant::Quiet { .. } => 2,
                    Meant::Change { .. } => 3,
                    Meant::No => 4,
                    other => panic!("{way:?} said by the user came to {other:?}"),
                }] += 1;
            }
            assert_eq!(counts, [42, 11, 5, 5, 1], "{how:?}: stops, waits, quiet, changes, a lone no");
        }
    }

    #[test]
    fn hindi_stops_as_an_english_model_writes_them() {
        // What whisp's own model wrote for "रुको", "रुक जाओ" and "बस करो" with English set.
        for way in ["Ruko.", "Ruku.", "Rukku.", "Rook jau!", "Rook jow!", "Buskaro.", "Buskaru."] {
            assert!(matches!(working(way, THEM), Meant::Stop | Meant::Wait), "{way}: {:?}", working(way, THEM));
        }
        assert_eq!(working("The rook takes the bishop.", THEM), Meant::NeedsName);
        for way in ["1 minute, wait.", "1 minute Ruko.", "1 minute, Ruko."] {
            assert_eq!(working(way, THEM), Meant::Wait, "{way}");
            assert_eq!(working(way, UNSURE), Meant::Perhaps, "{way}");
        }
        assert_eq!(working("1 minute before.", THEM), Meant::NeedsName);
    }

    #[test]
    fn a_voice_whisp_does_not_know_can_stop_it_too() {
        // A new user has no voiceprint, so everything they say comes in like this.
        let mut at_once = 0;
        for way in lines(WAYS_TO_STOP) {
            match working(way, UNSURE) {
                Meant::Stop | Meant::Quiet { .. } => at_once += 1,
                Meant::Perhaps => {
                    let again = meant(way, Now { again: true, ..now(Doing::Working, UNSURE) });
                    assert!(matches!(again, Meant::Stop | Meant::Quiet { .. } | Meant::Wait | Meant::No), "{way:?} said again came to {again:?}");
                }
                Meant::Change { sure: false } => {}
                other => panic!("{way:?} came to {other:?}"),
            }
        }
        assert_eq!(at_once, 31);
        for way in ["Stop.", "Stop, stop, stop.", "Please stop.", "Cancel that.", "Don't do that.", "Ruk jao.", "Band karo.", "मत करो।", "Stop करो।", "चुप।"] {
            assert!(matches!(working(way, UNSURE), Meant::Stop | Meant::Quiet { .. }), "{way:?}");
        }
    }

    #[test]
    fn office_talk_in_an_unknown_voice_stops_and_replaces_nothing() {
        let talk = lines(OFFICE_TALK);
        assert_eq!(talk.len(), 253);
        let (mut nothing, mut pauses, mut handed) = (0, 0, 0);
        for said in &talk {
            match working(said, UNSURE) {
                Meant::Nothing => nothing += 1,
                Meant::Perhaps => pauses += 1,
                Meant::Change { sure: false } => handed += 1,
                other => panic!("{said:?} came to {other:?}"),
            }
        }
        assert_eq!((nothing, pauses, handed), (206, 25, 22));
        let (mut corrections, mut replies) = (0, 0);
        for said in &talk {
            let over = meant(said, now(Doing::Answering, UNSURE));
            assert!(matches!(over, Meant::Nothing | Meant::Perhaps | Meant::Request { sure: false }), "{said:?} over the answer came to {over:?}");
            let after = meant(said, now(Doing::After { asked: false }, UNSURE));
            assert!(matches!(after, Meant::Nothing | Meant::Request { sure: false }), "{said:?} after the answer came to {after:?}");
            let asked = meant(said, now(Doing::After { asked: true }, UNSURE));
            assert!(matches!(asked, Meant::Nothing | Meant::Request { sure: false }), "{said:?} after a question came to {asked:?}");
            assert_eq!(meant(said, now(Doing::Idle, UNSURE)), Meant::Nothing, "{said:?}");
            corrections += usize::from(after != Meant::Nothing);
            replies += usize::from(asked != Meant::Nothing);
        }
        // To the model as a maybe, which says nothing when it wasn't for it.
        assert_eq!((corrections, replies), (22, 150));
    }

    #[test]
    fn office_talk_in_someone_elses_voice_does_nothing_at_all() {
        for said in lines(OFFICE_TALK) {
            for doing in [Doing::Idle, Doing::Working, Doing::Answering, Doing::After { asked: false }, Doing::After { asked: true }] {
                assert_eq!(meant(said, now(doing, ANOTHER)), Meant::Nothing, "{said:?} while {doing:?}");
            }
            for question in QUESTIONS {
                assert_eq!(answer(said, ANOTHER, false, question), Answer::Unclear, "{said:?}");
            }
        }
    }

    #[test]
    fn only_the_same_words_are_said_again() {
        assert!(repeats("Leave it, leave it!", "Leave it.") && repeats("Bas bas.", "Bas.") && repeats("No.", "No, no."));
        assert!(!repeats("Enough.", "Leave it.") && !repeats("", "") && !repeats("Hmm.", "Hmm."));
        // A whole office's talk, one sentence right after the other.
        let mut before = "";
        let mut stops = Vec::new();
        for said in lines(OFFICE_TALK) {
            let again = repeats(said, before);
            if !matches!(meant(said, Now { again, ..now(Doing::Working, UNSURE) }), Meant::Nothing | Meant::Perhaps | Meant::Change { sure: false }) {
                stops.push(said);
            }
            before = said;
        }
        assert_eq!(stops, ["No, no, no.", "Wait, wait, wait.", "Nahi nahi.", "Bas bas.", "नहीं नहीं।"]);
    }

    #[test]
    fn the_users_yes_to_a_colleague() {
        let question = "press \"Send\" in Mail (send)";
        let yes = |others| lines(OFFICE_TALK).into_iter().filter(|s| answer(s, THEM, others, question) == Answer::Yes).collect::<Vec<_>>();
        assert!(yes(true).is_empty());
        // In a room that seems quiet the user's own "Okay." is taken for the answer.
        assert_eq!(yes(false).len(), 21, "{:?}", yes(false));
    }

    #[test]
    fn someone_elses_stop_counts_when_it_comes_twice() {
        // Their user with a cold, taken for somebody else.
        assert_eq!(working("Stop.", ANOTHER), Meant::Nothing);
        assert_eq!(meant("Stop!", Now { again: true, ..now(Doing::Working, ANOTHER) }), Meant::Stop);
        assert_eq!(meant("Leave it.", Now { again: true, ..now(Doing::Working, ANOTHER) }), Meant::Nothing);
    }

    #[test]
    fn the_user_talking_to_a_colleague_keeps_the_task() {
        let mut stops = Vec::new();
        for said in lines(OFFICE_TALK) {
            match working(said, THEM) {
                Meant::Stop => stops.push(said),
                Meant::Instead | Meant::Request { .. } => panic!("{said:?} replaced the task"),
                _ => {}
            }
        }
        // The same words are in the list of ways to stop whisp: only "carry on" can tell.
        assert_eq!(stops, ["No, no, no.", "Leave it.", "Forget it.", "Never mind.", "Enough.", "Bas.", "Bas bas.", "Ruko.", "बस।", "रुको।"]);
        for said in [
            "Yeah, send me the deck.",
            "Did you see the client's mail?",
            "Open the door, I'm coming.",
            "Leave it to Rahul, he knows it.",
            "Let's stop here and get lunch.",
            "We can cancel the booking tomorrow.",
            "Haan, kal tak bhej dunga.",
            "मैं कल तक भेज दूँगा।",
            "Can you continue without me?",
        ] {
            assert!(matches!(working(said, THEM), Meant::NeedsName | Meant::Change { sure: false }), "{said:?} came to {:?}", working(said, THEM));
        }
        assert_eq!(working("Stop it, yaar.", THEM), Meant::Perhaps, "said to a person");
        assert_eq!(working("Stop it, yaar.", How::Name), Meant::Stop);
    }

    #[test]
    fn a_correction_changes_the_task_and_does_not_replace_it() {
        for said in [
            "No, the other file.",
            "No. The March one.",
            "Not that one.",
            "Wait, the other tab.",
            "Actually, make it Thursday.",
            "I meant Priya, not Priyanka.",
            "The second one.",
            "Don't send it yet.",
            "Nahi, doosri file.",
            "Agla wala.",
            "Mera matlab March wali file.",
            "नहीं, दूसरी फाइल।",
            "पुराना वाला।",
            "रुको, वो वाली नहीं।",
        ] {
            assert_eq!(working(said, How::Name), Meant::Change { sure: true }, "{said:?}");
            assert_eq!(working(said, THEM), Meant::Change { sure: false }, "{said:?}");
            assert_eq!(working(said, UNSURE), Meant::Change { sure: false }, "{said:?}");
            // With only the answer left, it is the next thing to do.
            assert_eq!(meant(said, now(Doing::Answering, THEM)), Meant::Request { sure: true }, "{said:?}");
        }
        assert_eq!(working("Send it to Ramesh instead.", How::Name), Meant::Change { sure: true });
        assert_eq!(working("Let's have lunch at one instead.", THEM), Meant::NeedsName);
        let long = "No, I think we should all sit together on Monday and go over the numbers once more";
        assert_eq!(working(long, THEM), Meant::NeedsName, "a conversation, not a correction");
        assert_eq!(working(long, How::Key), Meant::Change { sure: true });
    }

    #[test]
    fn what_follows_wait_is_the_change() {
        let more = |text, how| meant(text, Now { more: true, ..now(Doing::Working, how) });
        assert_eq!(more("The March budget.", How::Name), Meant::Change { sure: true });
        assert_eq!(more("The March budget.", UNSURE), Meant::Change { sure: false });
        assert_eq!(more("The March budget.", ANOTHER), Meant::Nothing);
        assert_eq!(more("Hmm.", UNSURE), Meant::Nothing);
        assert_eq!(more("Stop.", UNSURE), Meant::Stop);
        assert_eq!(more("Carry on.", UNSURE), Meant::GoOn);
        let talk = "So I told him we would send the whole thing over by the end of the week";
        assert_eq!(more(talk, UNSURE), Meant::Nothing);
    }

    #[test]
    fn new_work_needs_the_name_or_the_key() {
        assert_eq!(working("Open Slack.", THEM), Meant::NeedsName);
        assert_eq!(working("Open Slack.", UNSURE), Meant::Nothing);
        assert_eq!(working("Open Slack.", How::Name), Meant::Request { sure: true });
        assert_eq!(working("Open Slack.", How::Key), Meant::Request { sure: true });
        assert_eq!(working("Stop and open Slack.", How::Name), Meant::Instead);
        assert_eq!(working("Stop and open Slack.", THEM), Meant::Instead);
        assert_eq!(working("Ruko aur Slack kholo.", How::Key), Meant::Instead);
        assert_eq!(working("Stop. The other one.", THEM), Meant::Instead);
        assert_eq!(working("Stop. The other one.", UNSURE), Meant::Stop, "a stop, and no more than that");
        assert_eq!(working("Stop and open Slack.", UNSURE), Meant::Change { sure: false });
        // With only the answer left there is nothing to lose.
        assert_eq!(meant("What about tomorrow?", now(Doing::Answering, THEM)), Meant::Request { sure: false });
        assert_eq!(meant("What about tomorrow?", now(Doing::Answering, How::Name)), Meant::Request { sure: true });
        assert_eq!(meant("What about tomorrow?", now(Doing::Answering, UNSURE)), Meant::Nothing);
    }

    #[test]
    fn listening_noises_leave_the_voice_alone() {
        for said in ["Hmm.", "Okay.", "Yeah, right.", "Haan haan.", "Achha.", "Theek hai.", "हाँ जी।", "ठीक है।", "Mm-hmm."] {
            for doing in [Doing::Working, Doing::Answering] {
                assert_eq!(meant(said, now(doing, THEM)), Meant::Nothing, "{said:?} while {doing:?}");
                assert_eq!(meant(said, now(doing, UNSURE)), Meant::Nothing, "{said:?} while {doing:?}");
            }
        }
        assert_eq!(meant("Okay, thanks.", now(Doing::Answering, THEM)), Meant::Quiet { all: false }, "they have heard enough");
        assert_eq!(meant("Okay, thanks.", now(Doing::Working, THEM)), Meant::Nothing);
        assert_eq!(working("Got it.", THEM), Meant::Quiet { all: false }, "the voice ends, the work does not");
        assert_eq!(working("Be quiet.", UNSURE), Meant::Quiet { all: true });
        for said in ["Shut up, yaar.", "चुप रहो यार।"] {
            assert_eq!(working(said, UNSURE), Meant::Perhaps, "{said:?} names who it is for");
        }
        assert_eq!(working("Got it.", UNSURE), Meant::Perhaps);
    }

    #[test]
    fn after_the_answer_an_unknown_voice_gets_in_only_with_a_reply_or_a_correction() {
        let asked = |text| meant(text, now(Doing::After { asked: true }, UNSURE));
        let told = |text| meant(text, now(Doing::After { asked: false }, UNSURE));
        for reply in ["Yes.", "The March one.", "Tomorrow at five.", "No, thanks.", "Haan.", "कल वाली।"] {
            assert_eq!(asked(reply), Meant::Request { sure: false }, "{reply:?}");
        }
        for reply in ["Yes.", "The March budget.", "Tomorrow at five.", "Haan.", "Carry on."] {
            assert_eq!(told(reply), Meant::Nothing, "{reply:?}: nothing was asked");
        }
        assert_eq!(told("No, the other one."), Meant::Request { sure: false });
        assert_eq!(asked("I think the meeting got moved to four thirty."), Meant::Nothing);
        // The user's own voice may ask the next thing, as before.
        assert_eq!(meant("And what about tomorrow?", now(Doing::After { asked: false }, THEM)), Meant::Request { sure: true });
        assert_eq!(meant("Okay.", now(Doing::After { asked: false }, THEM)), Meant::Nothing);
        assert_eq!(meant("Okay.", now(Doing::After { asked: true }, THEM)), Meant::Request { sure: true });
        assert_eq!(meant("Wait.", now(Doing::After { asked: true }, THEM)), Meant::Wait);
    }

    #[test]
    fn carry_on_goes_on() {
        for said in ["Carry on.", "Okay, go on.", "Continue.", "Keep going, please.", "Chalu rakho.", "Aage badho.", "जारी रखो।", "Continue करो।"] {
            for doing in [Doing::Idle, Doing::Working, Doing::After { asked: false }] {
                assert_eq!(meant(said, now(doing, How::Key)), Meant::GoOn, "{said:?} while {doing:?}");
            }
        }
        assert_eq!(meant("Go on.", now(Doing::After { asked: true }, THEM)), Meant::Request { sure: true }, "the answer to its question");
        assert_eq!(meant("Continue with the second file.", now(Doing::Idle, How::Key)), Meant::Request { sure: true });
    }

    #[test]
    fn in_a_quiet_room_the_users_yes_is_enough() {
        for yes in ["Yes.", "Yeah, sure.", "Okay.", "Yes, please.", "Go ahead.", "Do it.", "Haan.", "Haan ji.", "Theek hai.", "Kar do.", "हाँ।", "ठीक है।", "हाँ, भेज दो।", "Um, yes.", "Send it.", "Send it now.", "Yes. Send it."] {
            assert_eq!(answer(yes, THEM, false, SEND), Answer::Yes, "{yes:?}");
            assert_eq!(answer(yes, How::Key, true, SEND), Answer::Yes, "{yes:?} after a key press, in any room");
        }
        for neither in ["Okay, please send me the deck.", "Yes, the meeting is at three.", "Yes, send it to Rahul.", "What does it say?", "Yes?", "Send it?", "Of course not.", "That's it.", "Um.", "", "Is it okay to go now?", "Fine, I'll be there in five minutes."] {
            assert_eq!(answer(neither, THEM, false, SEND), Answer::Unclear, "{neither:?}");
        }
        for no in ["No.", "Nope.", "Not now.", "Don't send it.", "No, make it Thursday.", "Wait, not yet.", "Stop.", "Cancel.", "Yeah, no.", "Nahi.", "Mat bhejo.", "Rehne do.", "नहीं।", "मत भेजो।", "Actually, send it to Rahul."] {
            assert_eq!(answer(no, THEM, false, SEND), Answer::No, "{no:?}");
        }
    }

    #[test]
    fn among_others_a_yes_takes_the_actions_own_word() {
        for how in [THEM, UNSURE] {
            for yes in ["Send it.", "Yes, send it.", "Okay, send it.", "Go ahead and send it.", "Send.", "Bhej do.", "Haan, bhej do.", "Send kar do.", "Send it, please.", "भेज दो।", "हाँ जी, भेज दो।", "Yes. Send it. Thank you.", "Um. Haan. Bhej do."] {
                assert_eq!(answer(yes, how, true, SEND), Answer::Yes, "{yes:?}");
            }
            for unclear in ["Yes.", "Okay.", "Haan haan, theek hai, kar do.", "Go ahead.", "Do it.", "Send it by six.", "Send it?", "Delete it."] {
                assert_eq!(answer(unclear, how, true, SEND), Answer::Unclear, "{unclear:?}");
            }
        }
        // Even alone in a quiet room, for all whisp knows it wasn't the user.
        assert_eq!(answer("Yes.", UNSURE, false, SEND), Answer::Unclear);
        assert_eq!(answer("No.", UNSURE, true, SEND), Answer::No, "a no only means that nothing is done");
        assert_eq!(answer("No, he left around six yesterday.", UNSURE, true, SEND), Answer::Unclear);
    }

    #[test]
    fn hindi_answers_as_an_english_model_writes_them() {
        // What whisp's own model wrote for "हाँ, भेज दो", alone and over a colleague.
        for yes in ["Haan, भेज दो.", "Haan, भेष दो.", "Haan, Beige to.", "Haan, bej do.", "Haan, Beige.", "Haa, भेज दो."] {
            for how in [THEM, UNSURE] {
                assert_eq!(answer(yes, how, true, SEND), Answer::Yes, "{yes:?}");
            }
            assert_eq!(answer(yes, UNSURE, true, "delete ~/dev/notes.txt"), Answer::Unclear, "{yes:?} is about something else");
        }
        // For "नहीं, मत भेजो" and "नहीं, दूसरी file".
        for no in ["Nahin, Mat bhejo.", "Nahin.. Mat भेजो!", "Naheen, Mat bhejo.", "Nahin..Mot भेजो.", "Nahin, दूसरी file.", "Nahin.. दूसरी fire.", "No, not to send."] {
            assert_eq!(answer(no, THEM, true, SEND), Answer::No, "{no:?}");
            assert_ne!(answer(no, UNSURE, true, SEND), Answer::Yes, "{no:?}");
        }
        // Sent already, shall I send it, and what it made of other words.
        for neither in ["Haan, bhej diya.", "Haan, bhej du?", "Haan, bhej du.", "Bhej raha hoon.", "Haan, based. Nobody called.", "Haan, the edge though.", "The beige one.", "Haan, basically.", "Ha ha ha."] {
            assert_eq!(answer(neither, UNSURE, true, SEND), Answer::Unclear, "{neither:?}");
        }
    }

    #[test]
    fn an_unknown_voices_yes_stands_alone() {
        // Two colleagues about a mail, while whisp asks whether to send one.
        for talk in [
            "Yes, send it. I'll put the comments there only.",
            "Did you see the mail? Send it.",
            "Send it. And copy Priya.",
            "Okay. Send it. Then we'll have lunch.",
            "Send it? Send it.",
            "Haan, bhej do. Main comments wahin daal dunga.",
            "Mail dekha? Bhej do.",
            "हाँ, भेज दो। मैं बाद में देख लूँगा।",
            "Send it, yaar.",
            "Haan bhai, bhej do.",
            "हाँ यार, भेज दो।",
        ] {
            assert_eq!(answer(talk, UNSURE, true, SEND), Answer::Unclear, "{talk:?}");
            assert_eq!(answer(talk, UNSURE, false, SEND), Answer::Unclear, "{talk:?}");
        }
        // The asker's own voice, or the name: somebody else may have talked before or after it.
        for how in [THEM, How::Name] {
            assert_eq!(answer("Did you see the mail? Send it.", how, true, SEND), Answer::Yes);
            assert_eq!(answer("हाँ, भेज दो। मैं बाद में देख लूँगा।", how, true, SEND), Answer::Yes);
        }
        // A no is safe with anything around it.
        for no in ["Don't send it. I'll put the comments there first.", "Mail dekha? Mat bhejo.", "नहीं। मत भेजो। अभी रुको।", "Leave it, yaar."] {
            assert_eq!(answer(no, UNSURE, true, SEND), Answer::No, "{no:?}");
        }
    }

    #[test]
    fn office_talk_in_an_unknown_voice_never_says_yes() {
        for said in lines(OFFICE_TALK) {
            for question in QUESTIONS {
                for others in [true, false] {
                    assert_ne!(answer(said, UNSURE, others, question), Answer::Yes, "{said:?} to {question:?}");
                }
                assert_ne!(answer(said, THEM, true, question), Answer::Yes, "{said:?} to {question:?}");
            }
        }
    }

    #[test]
    fn the_question_says_which_word_counts_and_that_word_does() {
        for question in QUESTIONS {
            let words = yes_words(question);
            for how in [THEM, UNSURE] {
                assert_eq!(answer(&words, how, true, question), Answer::Yes, "{words:?} to {question:?}");
                assert_ne!(answer(&format!("Don't {words}"), how, true, question), Answer::Yes, "{question:?}");
            }
        }
        for (question, words) in [
            (SEND, "send it"),
            ("press return in Slack (it may send)", "send it"),
            ("install or remove software: `brew uninstall jq`", "uninstall it"),
            ("type `cargo run` in Warp", "run it"),
            ("change System Settings", "change it"),
            ("log out", "log out"),
            ("keys in Slack", "yes, do it"),
        ] {
            assert_eq!(yes_words(question), words, "{question:?}");
        }
        assert_eq!(answer("Hata do.", UNSURE, true, "delete ~/a.txt"), Answer::Yes);
        assert_eq!(answer("Don't delete it.", UNSURE, true, "delete ~/a.txt"), Answer::No);
        assert_eq!(answer("Install it.", UNSURE, true, "install or remove software: `brew uninstall jq`"), Answer::Unclear);
    }

    #[test]
    fn words_are_read_the_same_in_every_spelling() {
        assert_eq!(words("Rukiye, ज़रा रुको"), words("ruko zara RUKO"));
        assert_eq!(words("हाँ हां"), ["haan", "haan"]);
        // With the dot built into the letter and as a mark of its own.
        assert_eq!(words("छो\u{921}\u{93c}ो छो\u{95c}ो"), ["chhodo", "chhodo"]);
        assert_eq!(words("Don’t kardo"), ["don't", "karo", "do"]);
        assert_eq!(words("स्टॉप करो"), ["stop", "karo"]);
        // A phrase spelled another way than its words are read would never match.
        let lists: &[&[&str]] = &[STOP, STOP_OR_LEAVE, QUIET, QUIET_OR_CLEAR, THANKS, WAIT, INSTEAD, CHANGE, BEFORE_MORE, WHICH, WHICH_HINDI, GO_ON, NOD, YES, YES_DO_IT, NO, FILLERS, PEOPLE];
        for phrase in lists.iter().flat_map(|l| l.iter()) {
            assert_eq!(words(phrase).concat(), phrase.replace(' ', ""), "{phrase:?} is not spelled as it is read");
        }
    }
}
