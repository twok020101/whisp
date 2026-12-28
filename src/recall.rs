//! Finding what was said across meetings: the passages of the saved notes and transcripts that
//! bear on a question, from every meeting they are in ("what did Asha tell me about pricing",
//! "how did the release date move over the last three standups").
//!
//! There is no index: the notes are read when a question is asked and forgotten afterwards, so
//! nothing about your meetings is stored a second time. No model is used here either. `ask.rs`
//! turns a question into a [`Query`] and the passages into an answer; the voice agent does both
//! itself.
//!
//! Who said something is only ever what the transcript says. `Asha: …` was named by the call or
//! by hand, `Asha?: …` is whisp's guess, and `Speaker 2`, `Others` and `Room` are voices without
//! a name. A search for Asha keeps those voices' lines, far down, but never as hers.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use serde::Serialize;

use crate::notes::{self, Contents, Meeting};
use crate::voices;

/// About this much text makes one passage to weigh: a few turns of talk.
const CHUNK_CHARS: usize = 700;
/// A run of passages is shown in pieces no longer than this, so a source points somewhere.
const PASSAGE_CHARS: usize = 1500;
/// Never more passages than this, however short they are.
const MAX_PICKS: usize = 60;
/// How many of somebody's own passages are added when only others were on the subject.
const MAX_OWN: usize = 12;

/// What to look for. Everything is optional; an empty query gives the newest meetings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query {
    /// Whose words are wanted. Any of them counts.
    pub people: Vec<String>,
    /// Words or short phrases; any of them counts, more of them count more.
    pub words: Vec<String>,
    /// Meetings, by words of their title. Each one named gets a place in the result.
    pub meetings: Vec<String>,
    /// First and last day, "YYYY-MM-DD".
    pub since: Option<String>,
    pub until: Option<String>,
}

impl Query {
    fn is_empty(&self) -> bool {
        self == &Query::default()
    }
}

/// How sure the transcript is of a speaker's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Sure {
    /// The call named them, their voice did, or a person did.
    Named,
    /// whisp's guess (`Asha?`).
    Guessed,
    /// A voice with no name.
    Unnamed,
}

/// A transcript label's name, without the mark of a guess, and how sure it is.
pub fn who(label: &str) -> (&str, Sure) {
    match label.strip_suffix('?') {
        Some(name) => (name.trim_end(), Sure::Guessed),
        None if voices::is_unnamed(label) || voices::is_placeholder(label) => (label, Sure::Unnamed),
        None => (label, Sure::Named),
    }
}

/// Lines of one meeting that go together.
#[derive(Debug, Clone, PartialEq)]
pub struct Passage {
    pub id: String,
    pub title: String,
    /// "2026-12-17 10:30"
    pub date: String,
    pub live: bool,
    /// The notes' heading these lines are under; none for the transcript.
    pub section: Option<String>,
    pub lines: Vec<String>,
    /// The line that matched best.
    pub best: usize,
}

/// What a search found.
#[derive(Debug, Clone, Default)]
pub struct Found {
    pub passages: Vec<Passage>,
    /// How many meetings were looked through.
    pub looked_at: usize,
    /// Names asked for that no transcript holds.
    pub unheard: Vec<String>,
    /// For each name asked for that several speakers have: those speakers.
    pub namesakes: Vec<(String, Vec<String>)>,
    /// Meetings asked for that no title matches.
    pub unknown_meetings: Vec<String>,
    /// Nothing was in the days asked for, so all meetings were searched.
    pub widened: bool,
    /// None of the words asked for were there; these are the person's or the meeting's lines.
    pub off_subject: bool,
}

/// All saved meetings, read once for one question.
pub struct Library {
    docs: Vec<Doc>,
}

struct Doc {
    m: Meeting,
    /// The notes' lines with the heading each is under, then the transcript's lines.
    notes: Vec<(usize, String)>,
    sections: Vec<String>,
    lines: Vec<String>,
}

impl Library {
    pub fn read(dir: &Path) -> Self {
        Self { docs: notes::read_all(dir).into_iter().map(|(m, c)| Doc::new(m, c)).collect() }
    }

    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    /// The names heard in the meetings, most recently heard first. Guesses count: the person
    /// exists, only the voice was unsure.
    pub fn people(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for label in self.docs.iter().flat_map(|d| &d.m.speakers) {
            let (name, sure) = who(label);
            if sure != Sure::Unnamed && !out.iter().any(|n| n == name) {
                out.push(name.to_owned());
            }
        }
        out
    }

    /// Titles with their day, newest first.
    pub fn titles(&self) -> Vec<(&str, &str)> {
        self.docs.iter().map(|d| (d.m.title.as_str(), d.m.date.get(..10).unwrap_or(""))).collect()
    }

    /// The passages that bear on `q`, best meetings and lines first chosen, up to about
    /// `max_chars` of text, then put in order: newest meeting first, each from its start.
    pub fn search(&self, q: &Query, my_name: &str, max_chars: usize) -> Found {
        let mut found = self.search_once(q, my_name, max_chars);
        if found.passages.is_empty() && (q.since.is_some() || q.until.is_some()) {
            let wider = Query { since: None, until: None, ..q.clone() };
            if !wider.is_empty() {
                found = self.search_once(&wider, my_name, max_chars);
                found.widened = !found.passages.is_empty();
            }
        }
        // The subject may have been called something else: a model reading what the person said,
        // or what happened in the meeting, can still tell.
        if found.passages.is_empty() && !q.words.is_empty() && found.unheard.is_empty() && found.unknown_meetings.is_empty() && !(q.people.is_empty() && q.meetings.is_empty()) {
            found = self.search_once(&Query { words: Vec::new(), ..q.clone() }, my_name, max_chars);
            found.off_subject = !found.passages.is_empty();
        }
        found
    }

    fn search_once(&self, q: &Query, my_name: &str, max_chars: usize) -> Found {
        let in_days: Vec<&Doc> = self.docs.iter().filter(|d| notes::in_range(&d.m, q.since.as_deref(), q.until.as_deref())).collect();
        let mut found = Found { looked_at: in_days.len(), ..Default::default() };

        // Who is meant. Names are looked up among everyone ever heard, so "nobody by that name"
        // is not said of someone who was only quiet this week.
        let everyone = self.people();
        let mut wanted: BTreeSet<String> = BTreeSet::new();
        for asked in &q.people {
            let me = ["me", "i", "myself"].contains(&asked.trim().to_lowercase().as_str());
            // "Speaker 2" is somebody only within a meeting, but may be asked for as such.
            let names = if who(asked.trim()).1 == Sure::Unnamed { vec![asked.trim().to_owned()] } else { same_name(if me { my_name } else { asked }, &everyone) };
            if names.is_empty() {
                found.unheard.push(asked.clone());
            }
            // "Asha" beside "Asha Verma" is taken for her; two surnames are two people.
            let longest: Vec<String> = names.iter().filter(|n| !names.iter().any(|o| o != *n && tokens(n).iter().all(|t| tokens(o).contains(t)))).cloned().collect();
            if longest.len() > 1 {
                found.namesakes.push((asked.clone(), longest));
            }
            wanted.extend(names);
        }

        // Which meetings are meant. A title that matches nothing may be what a meeting was
        // about ("the pricing meeting" in a file called "Teams call"), so its words count too.
        let mut words = q.words.clone();
        let mut named: Vec<Vec<usize>> = Vec::new();
        for asked in &q.meetings {
            let hits = titled(asked, &in_days);
            if hits.is_empty() {
                found.unknown_meetings.push(asked.clone());
                words.push(asked.clone());
            } else {
                named.push(hits);
            }
        }
        let docs: Vec<usize> = if named.is_empty() || !found.unknown_meetings.is_empty() {
            (0..in_days.len()).collect()
        } else {
            named.iter().flatten().copied().collect::<BTreeSet<_>>().into_iter().collect()
        };

        let terms = Terms::new(&words);
        let asks = Asks { terms: &terms, people: &q.people, wanted: &wanted, my_name };
        let mut chunks = weigh(&in_days, &docs, &asks);
        chunks.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.doc.cmp(&b.doc)).then(a.from.cmp(&b.from)));
        // Far below the best there is only noise.
        let floor = chunks.first().map_or(0.0, |c| c.score * 0.08);
        chunks.retain(|c| c.score > 0.0 && c.score >= floor);
        chunks.truncate(2000);

        let mut picks = Picks::new(&in_days, max_chars);
        // First the best of each meeting named, so a question about three gets all three.
        for hits in &named {
            if let Some(i) = chunks.iter().position(|c| hits.contains(&c.doc)) {
                picks.take(&chunks.remove(i));
            }
        }
        // Whether anything the wanted person said, or that speaks of them, is on the subject.
        let mut theirs = false;
        while picks.count < MAX_PICKS && !chunks.is_empty() {
            // Each passage already taken from a meeting makes its next one worth a bit less:
            // an answer often lies in several.
            let worth = |c: &Chunk| c.score * 0.75f32.powi(picks.taken.get(&c.doc).copied().unwrap_or(0));
            let i = (0..chunks.len()).max_by(|&a, &b| worth(&chunks[a]).total_cmp(&worth(&chunks[b])).then(b.cmp(&a))).unwrap_or(0);
            let c = chunks.swap_remove(i);
            if !picks.take(&c) {
                break;
            }
            theirs |= c.transcript && c.person >= 0.35;
        }
        // Room left goes to the rest of the meetings named, which may say it in other words, and
        // of those only to what the person asked about said. With no meeting named, their own
        // lines are worth reading when only others' were on the subject.
        let everyones = q.people.is_empty();
        let more = if !named.is_empty() { everyones || !wanted.is_empty() } else { !wanted.is_empty() && !theirs && picks.count > 0 };
        if more && !terms.phrases.is_empty() {
            let rest = Asks { terms: &Terms::new(&[]), ..asks };
            let all: Vec<usize> = if named.is_empty() { docs } else { named.iter().flatten().copied().collect::<BTreeSet<_>>().into_iter().collect() };
            let most = if named.is_empty() { picks.count + MAX_OWN } else { MAX_PICKS };
            let mut more = weigh(&in_days, &all, &rest);
            more.retain(|c| everyones || (c.transcript && c.person >= 0.8));
            more.sort_by(|a, b| b.score.total_cmp(&a.score));
            for c in &more {
                if picks.count >= most.min(MAX_PICKS) || !picks.take(c) {
                    break;
                }
            }
        }
        found.passages = picks.passages(&asks);
        found
    }
}

impl Doc {
    fn new(m: Meeting, c: Contents) -> Self {
        let mut sections = vec![String::new()];
        let mut lines = Vec::new();
        if m.has_notes {
            for l in c.notes.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()) {
                match l.trim_start().strip_prefix('#') {
                    Some(h) => sections.push(h.trim_start_matches('#').trim().to_owned()),
                    None => lines.push((sections.len() - 1, l.to_owned())),
                }
            }
        }
        Self { m, notes: lines, sections, lines: c.transcript }
    }

    fn line(&self, transcript: bool, i: usize) -> &str {
        if transcript { &self.lines[i] } else { &self.notes[i].1 }
    }
}

/// A few lines of one meeting, weighed as one.
struct Chunk {
    doc: usize,
    transcript: bool,
    from: usize,
    to: usize,
    chars: usize,
    /// For each phrase asked for, how much of it is here.
    hits: Vec<f32>,
    /// How far these lines are the wanted person's.
    person: f32,
    score: f32,
}

/// What a chunk is weighed against.
#[derive(Clone, Copy)]
struct Asks<'a> {
    terms: &'a Terms,
    /// The names as asked, which may only be mentioned.
    people: &'a [String],
    /// The speakers they are.
    wanted: &'a BTreeSet<String>,
    my_name: &'a str,
}

/// Cuts the meetings into chunks and scores each.
fn weigh(in_days: &[&Doc], docs: &[usize], asks: &Asks) -> Vec<Chunk> {
    // Long archives are read by a few threads; a question should not take seconds.
    let threads = if docs.len() < 40 { 1 } else { std::thread::available_parallelism().map_or(2, |n| n.get()).min(4) };
    let part = docs.len().div_ceil(threads).max(1);
    let mut chunks: Vec<Chunk> = std::thread::scope(|s| {
        let work: Vec<_> = docs.chunks(part).map(|some| s.spawn(move || some.iter().fold((Vec::new(), Seen::new(asks.terms)), |(mut out, mut seen), &i| {
            cut(i, in_days[i], asks, &mut seen, &mut out);
            (out, seen)
        }).0)).collect();
        work.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
    });

    let today = chrono::Local::now().date_naive();
    let ages: Vec<f32> = in_days
        .iter()
        .map(|d| d.m.date.get(..10).and_then(|x| x.parse::<chrono::NaiveDate>().ok()).map_or(365.0, |x| (today - x).num_days().max(0) as f32))
        .collect();
    let total = chunks.len().max(1) as f32;
    let mean = (chunks.iter().map(|c| c.chars).sum::<usize>() as f32 / total).max(1.0);
    let idf: Vec<f32> = (0..asks.terms.phrases.len())
        .map(|p| {
            let with = chunks.iter().filter(|c| c.hits[p] > 0.0).count() as f32;
            (1.0 + (total - with + 0.5) / (with + 0.5)).ln()
        })
        .collect();
    for c in &mut chunks {
        c.score = if asks.terms.phrases.is_empty() {
            // No subject, only a person, a meeting or some days: the notes say most in the
            // fewest words, and the newest meetings are the ones meant.
            let kind = if c.transcript { 0.6 } else { 1.0 };
            kind * (0.15 + 0.85 * (-ages[c.doc] / 21.0).exp()) * c.person
        } else {
            let mut sum = 0.0;
            let mut several = 0.0;
            for (p, &tf) in c.hits.iter().enumerate().filter(|(_, tf)| **tf > 0.0) {
                sum += idf[p] * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * c.chars as f32 / mean));
                several += 1.0;
            }
            let kind = if c.transcript { 1.0 } else { 1.15 };
            sum * (1.0 + 0.15 * (several - 1.0f32).max(0.0)) * kind * (0.7 + 0.3 * (-ages[c.doc] / 60.0).exp()) * c.person
        };
    }
    if asks.terms.phrases.is_empty() {
        by_what_they_say(in_days, &mut chunks, asks);
    }
    chunks
}

/// Without a subject to look for, "the audit slips to Friday" is still worth more than "okay,
/// next point": chunks count by how many words they hold that are rare in the others.
fn by_what_they_say(in_days: &[&Doc], chunks: &mut Vec<Chunk>, asks: &Asks) {
    chunks.retain(|c| c.score > 0.0);
    chunks.sort_by(|a, b| b.score.total_cmp(&a.score));
    chunks.truncate(3000);
    let words: Vec<BTreeSet<String>> = chunks
        .iter()
        .map(|c| {
            let d = in_days[c.doc];
            // In a stretch of talk with the person asked about, only what they said.
            let own = |i: &usize| !c.transcript || c.person < 0.8 || asks.wanted.is_empty() || notes::line_speaker(&d.lines[*i]).is_some_and(|w| asks.wanted.contains(who(w).0));
            (c.from..c.to).filter(own).flat_map(|i| tokens(spoken(d.line(c.transcript, i)))).filter(|w| !is_filler(w)).map(|w| stem(&w).to_owned()).collect()
        })
        .collect();
    let mut with: HashMap<&str, f32> = HashMap::new();
    for w in words.iter().flatten() {
        *with.entry(w).or_default() += 1.0;
    }
    let total = chunks.len() as f32;
    let telling: Vec<f32> = words.iter().map(|ws| ws.iter().map(|w| (total / with[w.as_str()]).ln()).sum()).collect();
    let mean = (telling.iter().sum::<f32>() / total.max(1.0)).max(0.1);
    for (c, t) in chunks.iter_mut().zip(telling) {
        c.score *= 0.2 + t / (t + mean);
    }
}

/// Cuts one meeting into chunks.
fn cut(doc: usize, d: &Doc, asks: &Asks, seen: &mut Seen, out: &mut Vec<Chunk>) {
    let title = seen.hits(&d.m.title);
    for transcript in [false, true] {
        let count = if transcript { d.lines.len() } else { d.notes.len() };
        let mut from = 0;
        while from < count {
            let mut to = from;
            let mut chars = 0;
            while to < count {
                let n = d.line(transcript, to).len();
                let other = !transcript && d.notes[to].0 != d.notes[from].0;
                if to > from && (other || chars + n > CHUNK_CHARS) {
                    break;
                }
                chars += n;
                to += 1;
            }
            let mut hits = vec![0.0; asks.terms.phrases.len()];
            for i in from..to {
                for (h, n) in hits.iter_mut().zip(seen.hits(spoken(d.line(transcript, i)))) {
                    *h += n;
                }
            }
            // The meeting's name says what all of it is about.
            for (h, n) in hits.iter_mut().zip(&title) {
                *h += n * 0.5;
            }
            let person = person_share(d, transcript, from, to, asks);
            // Everything somebody said lately: their own lines, not all the talk around them.
            let own = |i: &usize| notes::line_speaker(&d.lines[*i]).is_some_and(|w| asks.wanted.contains(who(w).0));
            let (mut first, mut last) = (from, to);
            if transcript && asks.terms.phrases.is_empty() && !asks.wanted.is_empty() && person >= 0.8 {
                first = (from..to).find(own).unwrap_or(from);
                last = (from..to).rfind(own).map_or(to, |i| i + 1);
            }
            out.push(Chunk { doc, transcript, from: first, to: last, chars, hits, person, score: 0.0 });
            from = to;
        }
    }
}

/// The words of a transcript line, without its time and speaker.
fn spoken(line: &str) -> &str {
    match notes::line_speaker(line) {
        Some(_) => line.split_once(": ").map_or(line, |(_, t)| t),
        None => line,
    }
}

/// How far lines are what a wanted person said: 1 for their own, little for a voice without a
/// name (it may be theirs), nothing for somebody else's who doesn't even speak of them.
fn person_share(d: &Doc, transcript: bool, from: usize, to: usize, asks: &Asks) -> f32 {
    if asks.people.is_empty() {
        return 1.0;
    }
    let mentioned = (from..to).any(|i| {
        let words = tokens(spoken(d.line(transcript, i)));
        asks.people.iter().map(String::as_str).chain(asks.wanted.iter().map(String::as_str)).any(|p| {
            tokens(p).first().is_some_and(|first| words.iter().any(|w| w == first || (first.chars().count() > 2 && same_sound(first, w))))
        })
    });
    if !transcript {
        return if mentioned { 0.9 } else { 0.2 };
    }
    let mut share: f32 = if mentioned { 0.35 } else { 0.0 };
    for label in (from..to).filter_map(|i| notes::line_speaker(&d.lines[i])) {
        let (name, sure) = who(label);
        share = share.max(match sure {
            // Theirs or not cannot be known; worth reading only when it is on the subject.
            Sure::Unnamed if !asks.wanted.contains(name) => if asks.terms.phrases.is_empty() { 0.02 } else { 0.12 },
            Sure::Named | Sure::Unnamed if asks.wanted.contains(name) => 1.0,
            Sure::Guessed if asks.wanted.contains(name) => 0.8,
            _ => 0.0,
        });
    }
    // "Told me": said right before or after something of yours.
    let is = |i: usize, f: &dyn Fn(&str) -> bool| d.lines.get(i).and_then(|l| notes::line_speaker(l)).is_some_and(|w| f(who(w).0));
    let to_me = share >= 0.8 && (from..to).any(|i| is(i, &|w| asks.wanted.contains(w)) && (is(i + 1, &|w| w == asks.my_name) || (i > 0 && is(i - 1, &|w| w == asks.my_name))));
    if to_me { share * 1.3 } else { share }
}

/// The lines chosen so far.
struct Picks<'a> {
    docs: &'a [&'a Doc],
    lines: BTreeMap<(usize, bool), BTreeSet<usize>>,
    taken: HashMap<usize, i32>,
    left: usize,
    count: usize,
}

impl<'a> Picks<'a> {
    fn new(docs: &'a [&'a Doc], max_chars: usize) -> Self {
        Self { docs, lines: BTreeMap::new(), taken: HashMap::new(), left: max_chars, count: 0 }
    }

    /// Takes a chunk, with a line before and two after it in a transcript: a question and its
    /// answer are often cut apart. False when there is no room left.
    fn take(&mut self, c: &Chunk) -> bool {
        let d = self.docs[c.doc];
        let range = if c.transcript { c.from.saturating_sub(1)..(c.to + 2).min(d.lines.len()) } else { c.from..c.to };
        let have = self.lines.entry((c.doc, c.transcript)).or_default();
        let new: Vec<usize> = range.filter(|i| !have.contains(i)).collect();
        let cost: usize = new.iter().map(|&i| d.line(c.transcript, i).chars().count() + 1).sum();
        if cost > self.left {
            return false;
        }
        self.left -= cost;
        have.extend(new);
        *self.taken.entry(c.doc).or_default() += 1;
        self.count += 1;
        true
    }

    fn passages(self, asks: &Asks) -> Vec<Passage> {
        let mut seen = Seen::new(asks.terms);
        let mut out = Vec::new();
        for ((doc, transcript), lines) in self.lines {
            let d = self.docs[doc];
            let mut run: Vec<usize> = Vec::new();
            let mut size = 0;
            let mut close = |run: &mut Vec<usize>| {
                if run.is_empty() {
                    return;
                }
                let worth = |i: usize| -> f32 {
                    let l = d.line(transcript, i);
                    let words: f32 = seen.hits(spoken(l)).iter().sum();
                    let theirs = notes::line_speaker(l).filter(|_| transcript).is_some_and(|w| asks.wanted.contains(who(w).0));
                    words + if theirs { 1.0 + (l.len().min(400) as f32) / 1000.0 } else { 0.0 }
                };
                let weights: Vec<f32> = run.iter().copied().map(worth).collect();
                let best = (0..run.len()).max_by(|&a, &b| weights[a].total_cmp(&weights[b]).then(b.cmp(&a))).unwrap_or(0);
                out.push(Passage {
                    id: d.m.id.clone(),
                    title: d.m.title.clone(),
                    date: d.m.date.clone(),
                    live: d.m.live,
                    section: (!transcript).then(|| d.sections[d.notes[run[0]].0].clone()),
                    lines: run.iter().map(|&i| d.line(transcript, i).to_owned()).collect(),
                    best,
                });
                run.clear();
            };
            for i in lines {
                let n = d.line(transcript, i).chars().count();
                let gap = run.last().is_some_and(|&l| l + 1 != i || (!transcript && d.notes[l].0 != d.notes[i].0));
                if gap || size + n > PASSAGE_CHARS {
                    close(&mut run);
                    size = 0;
                }
                run.push(i);
                size += n;
            }
            close(&mut run);
        }
        out
    }
}

/// Meetings whose title holds the words asked for: all of them if any title does, else most.
/// "latest" is the newest finished one, "live" the one being recorded.
fn titled(asked: &str, docs: &[&Doc]) -> Vec<usize> {
    if let Some(i) = docs.iter().position(|d| d.m.id == asked.trim() || d.m.title.eq_ignore_ascii_case(asked.trim())) {
        // Meetings that repeat have the same title.
        let title = &docs[i].m.title;
        return if docs[i].m.id == asked.trim() { vec![i] } else { (0..docs.len()).filter(|&j| docs[j].m.title.eq_ignore_ascii_case(title)).collect() };
    }
    match asked.trim().to_lowercase().as_str() {
        "latest" | "last" | "newest" => return docs.iter().position(|d| !d.m.live).into_iter().collect(),
        "live" | "now" | "current" => return docs.iter().position(|d| d.m.live).into_iter().collect(),
        _ => {}
    }
    let words = telling_words(asked);
    if words.is_empty() {
        return Vec::new();
    }
    let share: Vec<usize> = docs
        .iter()
        .map(|d| {
            let title = tokens(&format!("{} {}", d.m.title, d.m.id.get(..10).unwrap_or("")));
            words.iter().filter(|w| title.iter().any(|t| alike(w, t) >= 0.7)).count()
        })
        .collect();
    let best = share.iter().copied().max().unwrap_or(0);
    if best * 3 < words.len() * 2 {
        return Vec::new();
    }
    (0..docs.len()).filter(|&i| share[i] == best && best > 0).collect()
}

/// The words of a title that tell a meeting from others: "Teams call 15:00" has none.
pub fn telling_words(title: &str) -> Vec<String> {
    const EVERY_CALL: [&str; 11] = ["teams", "zoom", "meet", "google", "slack", "webex", "whatsapp", "chat", "huddle", "room", "last"];
    tokens(title).into_iter().filter(|w| !is_filler(w) && !EVERY_CALL.contains(&w.as_str()) && !w.chars().all(|c| c.is_ascii_digit())).collect()
}

/// The speakers a name means: those with all its words ("Asha" is "Asha Verma"), or whose whole
/// name is part of it; only when there are none, those that sound the same or are one letter off.
pub fn same_name(asked: &str, everyone: &[String]) -> Vec<String> {
    let words = tokens(asked);
    if words.is_empty() {
        return Vec::new();
    }
    let with = |same: &dyn Fn(&str, &str) -> bool| -> Vec<String> {
        let mut full = Vec::new();
        let mut part = Vec::new();
        for n in everyone {
            let name = tokens(n);
            if words.iter().all(|w| name.iter().any(|t| same(w, t))) {
                full.push(n.clone());
            } else if !name.is_empty() && name.iter().all(|t| words.iter().any(|w| same(w, t))) {
                part.push(n.clone());
            }
        }
        if full.is_empty() { part } else { full }
    };
    let exact = with(&|a, b| a == b);
    if !exact.is_empty() {
        return exact;
    }
    with(&|a, b| same_sound(a, b) || (a.chars().count() >= 4 && one_letter_off(a, b)))
}

/// The phrases asked for, ready to be compared.
struct Terms {
    /// Each phrase's words, as numbers into `words`.
    phrases: Vec<Vec<usize>>,
    words: Vec<String>,
}

impl Terms {
    fn new(asked: &[String]) -> Self {
        let mut t = Terms { phrases: Vec::new(), words: Vec::new() };
        for phrase in asked {
            let mut ids: Vec<usize> = Vec::new();
            for w in tokens(phrase).into_iter().filter(|w| !is_filler(w)) {
                let id = t.words.iter().position(|x| stem(x) == stem(&w)).unwrap_or_else(|| {
                    t.words.push(w);
                    t.words.len() - 1
                });
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            if !ids.is_empty() && !t.phrases.contains(&ids) {
                t.phrases.push(ids);
            }
        }
        t
    }
}

/// Which of the words asked for each word met so far is. Transcripts repeat the same few
/// thousand words, so each is compared once.
struct Seen<'a> {
    terms: &'a Terms,
    words: HashMap<String, Vec<(usize, f32)>>,
}

impl<'a> Seen<'a> {
    fn new(terms: &'a Terms) -> Self {
        Self { terms, words: HashMap::new() }
    }

    /// For each phrase, how often it is in a line. A phrase of which only some words are there
    /// counts for a part of them.
    fn hits(&mut self, line: &str) -> Vec<f32> {
        let mut out = vec![0.0; self.terms.phrases.len()];
        if out.is_empty() {
            return out;
        }
        let mut found = vec![0.0f32; self.terms.words.len()];
        let mut any = false;
        for w in tokens(line) {
            if !self.words.contains_key(&w) {
                let same = self.terms.words.iter().enumerate().map(|(i, t)| (i, alike(t, &w))).filter(|(_, a)| *a > 0.0).collect();
                self.words.insert(w.clone(), same);
            }
            for &(i, a) in &self.words[&w] {
                found[i] += a;
                any = true;
            }
        }
        if any {
            for (o, ids) in out.iter_mut().zip(&self.terms.phrases) {
                let least = ids.iter().map(|&i| found[i]).fold(f32::MAX, f32::min);
                let part = ids.iter().filter(|&&i| found[i] > 0.0).count() as f32 / ids.len() as f32;
                *o = if least > 0.0 { least } else { 0.3 * part };
            }
        }
        out
    }
}

/// How far a word in a meeting is the word asked for, 0 to 1.
pub fn alike(asked: &str, met: &str) -> f32 {
    if asked == met {
        return 1.0;
    }
    let (a, b) = (stem(asked), stem(met));
    if a == b {
        return 1.0;
    }
    if is_devanagari(asked) != is_devanagari(met) {
        return if same_sound(asked, met) { 0.7 } else { 0.0 };
    }
    let long = a.chars().count().min(b.chars().count()) >= 5;
    if long && b.starts_with(a) {
        0.8
    } else if (long && a.starts_with(b)) || (a.chars().count() >= 6 && one_letter_off(a, b)) {
        0.6
    } else {
        0.0
    }
}

/// Lowercase words. Hindi vowel signs belong to their word; everything else that is no letter
/// or digit separates.
pub fn tokens(s: &str) -> Vec<String> {
    let in_word = |c: char| c.is_alphanumeric() || (('\u{900}'..='\u{97f}').contains(&c) && c != '।' && c != '॥');
    s.split(|c| !in_word(c)).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// A word without the endings English and Hinglish put on it.
fn stem(w: &str) -> &str {
    if !w.is_ascii() || w.len() < 4 {
        return w;
    }
    let mut s = w;
    for (end, least) in [("ies", 3), ("ing", 4), ("ed", 4), ("es", 4), ("s", 3)] {
        if let Some(cut) = s.strip_suffix(end) {
            if cut.len() >= least && !(end == "s" && cut.ends_with('s')) {
                s = cut;
                break;
            }
        }
    }
    // "planned" is "plan", "release" and "releasing" are "releas", "policy" and "policies" "polic".
    let b = s.as_bytes();
    if s.len() > 4 && b[b.len() - 1] == b[b.len() - 2] && s.len() < w.len() && !s.ends_with("ss") && !s.ends_with("ll") {
        return &s[..s.len() - 1];
    }
    match s.strip_suffix(['e', 'y']) {
        Some(cut) if cut.len() >= 3 => cut,
        _ => s,
    }
}

fn is_devanagari(w: &str) -> bool {
    w.chars().any(|c| ('\u{900}'..='\u{97f}').contains(&c))
}

/// The same word in the other script: "budget" and "बजट". whisp writes Hindi speech in
/// Devanagari, English words in it included.
fn same_sound(a: &str, b: &str) -> bool {
    if is_devanagari(a) == is_devanagari(b) {
        return false;
    }
    let (a, b) = (consonants(a), consonants(b));
    a == b && a.len() >= 3
}

/// A word's consonants by sound, with a mark for a vowel in front, the same for both scripts.
/// Sounds the two spell differently share a letter: g/j/z, s/sh, m before p.
fn consonants(w: &str) -> String {
    let c: Vec<char> = w.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        let next = c.get(i + 1).copied().unwrap_or(' ');
        let (sound, used) = match c[i] {
            'a' | 'e' | 'i' | 'o' | 'u' | 'अ'..='औ' if i == 0 => ('a', 1),
            't' if c[i..].starts_with(&['t', 'i', 'o']) => ('s', 2),
            'c' if next == 'h' => ('c', 2),
            'c' if matches!(next, 'e' | 'i' | 'y') => ('s', 1),
            'c' if next == 'k' => ('k', 2),
            'd' if next == 'g' => ('g', 2),
            'p' if next == 'h' => ('f', 2),
            's' if i > 0 && "aeiou".contains(c[i - 1]) && "aeiou".contains(next) => ('g', 1), // spoken as z
            'c' | 'k' | 'q' | 'क' | 'ख' | '\u{958}' | '\u{959}' => ('k', 1),
            'g' | 'j' | 'z' | 'ग' | 'घ' | 'ज' | 'झ' | '\u{95a}' | '\u{95b}' => ('g', 1),
            'x' => {
                out.push('k');
                ('s', 1)
            }
            'च' | 'छ' => ('c', 1),
            't' | 'ट' | 'ठ' | 'त' | 'थ' => ('t', 1),
            'd' | 'ड' | 'ढ' | 'द' | 'ध' | '\u{95c}' | '\u{95d}' => ('d', 1),
            'm' | 'म' if matches!(next, 'p' | 'b') => ('n', 1),
            'n' | 'ङ' | 'ञ' | 'ण' | 'न' | 'ं' | 'ँ' => ('n', 1),
            'p' | 'प' => ('p', 1),
            'f' | 'फ' | '\u{95e}' => ('f', 1),
            'b' | 'ब' | 'भ' => ('b', 1),
            'm' | 'म' => ('m', 1),
            'r' | 'र' => ('r', 1),
            'l' | 'ल' | 'ळ' => ('l', 1),
            'v' | 'w' | 'व' => ('v', 1),
            's' | 'श' | 'ष' | 'स' => ('s', 1),
            '0'..='9' => (c[i], 1),
            _ => {
                i += 1; // vowels, h, y and signs
                continue;
            }
        };
        // "pp" is one sound in Latin, "प्प" too.
        let doubled = i > 0 && c[i] == c[i - 1] && out.ends_with(sound);
        if !doubled {
            out.push(sound);
        }
        i += used;
    }
    out
}

/// One letter added, dropped or changed, the first letter the same.
fn one_letter_off(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (a, b) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if b.len() - a.len() > 1 || a.first() != b.first() {
        return false;
    }
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if a.len() == b.len() { a[same.min(a.len())..].iter().skip(1).eq(b[same.min(b.len())..].iter().skip(1)) } else { a[same..] == b[same + 1..] }
}

/// Words too common to look for, in English, Hinglish and Hindi.
pub fn is_filler(w: &str) -> bool {
    const FILLER: &str = " a an the this that these those it its is are was were be been being am do does did done has have had having \
        of in on at to for from by with about into over under between as and or but if so than then there here when where what which who whom whose why how \
        i me my mine we us our you your he him his she her they them their \
        will would shall should can could may might must not no yes ok okay just also very really \
        any some all each every other another more most much many few \
        said say says saying tell tells told telling ask asked talk talked talking discuss discussed discussion mention mentioned speak spoke spoken happen happened happening \
        meeting meetings call calls thing things something anything recently recent lately last latest week today yesterday month \
        ka ki ke ko se mein me hai hain tha thi the ho hua hui kya kab kaise kaun kisne kahan aur ya par pe ne bhi to toh na nahi haan ye yeh wo woh jo is us un in \
        का की के को से में है हैं था थी थे हो हुआ हुई क्या कब कैसे कौन किसने कहाँ कहां और या पर पे ने भी तो ना न नहीं हाँ हां ये यह वो वह जो इस उस उन इन एक कि ही कर करना करने किया कहा बोला बताया मीटिंग कॉल ";
    FILLER.contains(&format!(" {w} "))
}

/// "2026-12-17 10:30" → "Thu 17 Dec 2026, 10:30".
pub fn spoken_date(date: &str) -> String {
    match chrono::NaiveDateTime::parse_from_str(date, "%Y-%m-%d %H:%M") {
        Ok(d) => d.format("%a %-d %b %Y, %H:%M").to_string(),
        Err(_) => date.to_owned(),
    }
}

/// The passages as numbered text for a model, each under its meeting.
pub fn render(found: &Found) -> String {
    let mut out = String::new();
    for (i, p) in found.passages.iter().enumerate() {
        let part = match &p.section {
            Some(s) if s.is_empty() => "whisp's notes".to_owned(),
            Some(s) => format!("whisp's notes, {s}"),
            None => "transcript".to_owned(),
        };
        let now = if p.live { ", being recorded now" } else { "" };
        out.push_str(&format!("[{}] {} · {}{now} · {part}\n", i + 1, p.title, spoken_date(&p.date)));
        for l in &p.lines {
            out.push_str(l);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

/// What the reader of the passages must know about the search itself.
pub fn remarks(found: &Found, heard: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for name in &found.unheard {
        let known: Vec<&str> = heard.iter().take(25).map(String::as_str).collect();
        out.push(format!(
            "No speaker called \"{name}\" is in any transcript, so nothing here is known to be said by them; at most others speak of them.{}",
            if known.is_empty() { String::new() } else { format!(" Names heard: {}.", known.join(", ")) }
        ));
    }
    for (asked, names) in &found.namesakes {
        out.push(format!("\"{asked}\" may be any of: {}. Keep them apart.", names.join(", ")));
    }
    for m in &found.unknown_meetings {
        out.push(format!("No meeting is titled \"{m}\"; these passages come from meetings that speak of it."));
    }
    if found.off_subject {
        out.push("None of the words searched for were said there; these passages are what was said instead.".into());
    }
    if found.widened {
        out.push("Nothing was found in the days asked for; these passages are from other days.".into());
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Meetings as whisp saves them. Days are counted back from today.
    pub fn library(meetings: &[(&str, i64, &str, &str)]) -> Library {
        let today = chrono::Local::now().date_naive();
        let docs = meetings
            .iter()
            .map(|(title, days, notes, transcript)| {
                let date = format!("{} 10:30", today - chrono::Duration::days(*days));
                let md = crate::transcript::note_markdown(title, &date, 30, Some(*notes).filter(|n| !n.is_empty()), transcript);
                let c = notes::parse(&md);
                let mut speakers: Vec<String> = Vec::new();
                for w in c.transcript.iter().filter_map(|l| notes::line_speaker(l)) {
                    if !speakers.iter().any(|s| s == w) {
                        speakers.push(w.to_owned());
                    }
                }
                let m = Meeting { id: format!("{} 1030 {title}", &date[..10]), title: (*title).into(), date, minutes: Some(30), speakers, has_notes: !notes.is_empty(), live: false, path: Default::default() };
                Doc::new(m, c)
            })
            .collect();
        Library { docs }
    }

    fn sample() -> Library {
        library(&[
            (
                "Standup",
                1,
                "## Summary\n\n- The release moves to 9 January\n\n## Action items\n\n- [ ] Tell the client — Kshitij",
                "[00:05] Kshitij: Morning, where are we with the release\n[01:10] Asha Verma (en): We are releasing on the ninth now, the audit is late\n[02:00] Kshitij: Fine, I will tell the client\n[03:00] Rohit: My tickets are closed\n",
            ),
            (
                "Teams call 15:00",
                3,
                "",
                "[00:10] Speaker 1 (hi): बजट के बारे में क्या सोचा है\n[00:40] Asha? (en): Eleven lakh is too much for one quarter\n[01:30] Rohit: Finance wants eight\n",
            ),
            (
                "Design review",
                5,
                "## Decisions\n\n- Keep the old onboarding",
                "[00:10] Meera: The onboarding has too many steps\n[00:50] Asha Verma: Let us keep the old onboarding for the release\n",
            ),
            ("Standup", 8, "## Summary\n\n- The release is planned for 2 January", "[00:30] Asha Verma: The release is planned for the second\n[01:00] Rohit: Lunch is at one\n"),
            ("1:1 Meera", 40, "", "[00:30] Meera: I would like to work on search next quarter\n[02:00] Kshitij: Let us plan it in January\n"),
        ])
    }

    fn q(people: &[&str], words: &[&str], meetings: &[&str]) -> Query {
        let v = |x: &[&str]| x.iter().map(|s| (*s).to_owned()).collect();
        Query { people: v(people), words: v(words), meetings: v(meetings), ..Default::default() }
    }

    fn text(f: &Found) -> String {
        render(f)
    }

    #[test]
    fn a_subject_is_found_in_every_meeting_that_had_it() {
        let f = sample().search(&q(&[], &["release date", "release"], &[]), "Kshitij", 10_000);
        let days: BTreeSet<&str> = f.passages.iter().map(|p| &p.date[..10]).collect();
        assert_eq!(days.len(), 3, "both standups and the design review: {}", text(&f));
        assert!(text(&f).contains("releasing on the ninth"), "other forms of the word count");
        assert!(!text(&f).contains("Lunch") || text(&f).contains("planned for the second"));
        assert!(!text(&f).contains("work on search"), "an unrelated meeting stays out");
        assert_eq!(f.looked_at, 5);
    }

    #[test]
    fn a_persons_words_come_first_and_only_as_theirs() {
        let f = sample().search(&q(&["asha"], &[], &[]), "Kshitij", 10_000);
        let t = text(&f);
        assert!(t.contains("the audit is late") && t.contains("keep the old onboarding"));
        assert!(!t.contains("work on search"), "meetings without her stay out: {t}");
        let best = &f.passages.iter().find(|p| p.title == "Standup" && p.section.is_none()).unwrap();
        assert!(best.lines[best.best].contains("Asha Verma"));
        assert!(f.unheard.is_empty() && f.namesakes.is_empty());
        // The guess is still marked as one in what the model reads.
        let f = sample().search(&q(&["asha"], &["lakh"], &[]), "Kshitij", 10_000);
        assert!(text(&f).contains("Asha? (en): Eleven lakh"));
    }

    #[test]
    fn a_name_nobody_has_is_said() {
        let lib = sample();
        let f = lib.search(&q(&["Farhan"], &["release"], &[]), "Kshitij", 10_000);
        assert_eq!(f.unheard, ["Farhan"]);
        let r = remarks(&f, &lib.people());
        assert!(r[0].contains("No speaker called \"Farhan\"") && r[0].contains("Asha Verma"), "{r:?}");
        assert!(!r[0].contains("Speaker 1"), "voices without a name are no names");
    }

    #[test]
    fn several_meetings_named_all_get_a_place() {
        let f = sample().search(&q(&[], &["release"], &["design review", "standup"]), "Kshitij", 700);
        let titles: BTreeSet<&str> = f.passages.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(titles.into_iter().collect::<Vec<_>>(), ["Design review", "Standup"], "{}", text(&f));
        let f = sample().search(&q(&[], &[], &["the design review meeting"]), "Kshitij", 10_000);
        assert!(f.passages.iter().all(|p| p.title == "Design review") && f.passages.len() == 2);
        assert!(f.unknown_meetings.is_empty());
    }

    #[test]
    fn a_meeting_is_also_found_by_what_it_was_about() {
        let f = sample().search(&q(&[], &[], &["budget meeting"]), "Kshitij", 10_000);
        assert_eq!(f.unknown_meetings, ["budget meeting"]);
        assert_eq!(f.passages[0].title, "Teams call 15:00", "Hindi said in Devanagari counts: {}", text(&f));
    }

    #[test]
    fn days_limit_the_search_unless_nothing_is_there() {
        let day = |n: i64| Some((chrono::Local::now().date_naive() - chrono::Duration::days(n)).to_string());
        let lib = sample();
        let f = lib.search(&Query { since: day(2), ..q(&[], &["release"], &[]) }, "Kshitij", 10_000);
        assert!(f.passages.iter().all(|p| p.date[..10] == day(1).unwrap()));
        assert!(!f.widened);
        let f = lib.search(&Query { since: day(2), ..q(&["Meera"], &["search"], &[]) }, "Kshitij", 10_000);
        assert!(f.widened && text(&f).contains("work on search"));
        let f = lib.search(&Query { since: day(0), ..Default::default() }, "Kshitij", 10_000);
        assert!(f.passages.is_empty() && !f.widened, "\"what happened today\" is not answered with last week");
    }

    #[test]
    fn other_words_than_the_question_still_find_the_person() {
        let f = sample().search(&q(&["Meera"], &["cryptography"], &[]), "Kshitij", 10_000);
        assert!(f.off_subject && text(&f).contains("work on search"), "{}", text(&f));
        let r = remarks(&f, &sample().people());
        assert!(!r.is_empty(), "the model is told that these lines are not about it");
        let f = sample().search(&q(&[], &["cryptography"], &[]), "Kshitij", 10_000);
        assert!(f.passages.is_empty(), "nobody and no meeting named: nothing to show instead");
    }

    #[test]
    fn what_somebody_said_in_other_words_is_found_beside_others_who_used_them() {
        // Far enough apart that neither line is only taken along with the other.
        let between: String = (1..9).map(|m| format!("[0{m}:00] Meera: {}\n", "The coffee machine is broken again and nobody picked that up yet. ".repeat(6))).collect();
        let talk = format!("[00:10] Meera: Dark mode first\n[00:20] Others: We need better release notes, that is what I want\n{between}[10:40] Speaker 2: I still think the sidebar should collapse by itself\n[10:55] Meera: Okay\n");
        let l = library(&[("Design review", 6, "## Decisions\n\n- Dark mode ships first", &talk), ("Standup", 2, "", "[00:10] Speaker 2: The build is green\n")]);
        let words = ["need", "want", "layout"].map(str::to_owned).to_vec();
        let mut query = Query { people: vec!["Speaker 2".into()], words, meetings: vec!["Design review".into()], ..Default::default() };
        let f = l.search(&query, "Kabir", 40_000);
        assert!(text(&f).contains("sidebar should collapse"), "{}", text(&f));
        assert!(!text(&f).contains("build is green"), "only the meeting named: {}", text(&f));
        query.meetings.clear();
        let f = l.search(&query, "Kabir", 40_000);
        assert!(text(&f).contains("sidebar should collapse") && text(&f).contains("release notes"), "{}", text(&f));
    }

    #[test]
    fn a_voice_without_a_name_can_be_asked_about() {
        let f = sample().search(&q(&["Speaker 1"], &[], &[]), "Kshitij", 10_000);
        assert!(f.unheard.is_empty() && text(&f).contains("बजट"), "{}", text(&f));
    }

    #[test]
    fn small_talk_does_not_hide_what_somebody_said() {
        let talk: String = (0..200).map(|i| format!("[{:02}:{:02}] Asha: Okay, going to the next point\n[{:02}:{:02}] Rohit: Fine from my side\n", i / 6, i % 6 * 10, i / 6, i % 6 * 10 + 5)).collect();
        let lib = library(&[("Planning", 1, "", &format!("{talk}[40:00] Asha: Please take the interviews from next week\n{talk}"))]);
        let f = lib.search(&q(&["Asha"], &[], &[]), "Me", 3000);
        assert!(text(&f).contains("take the interviews"), "{}", text(&f));
    }

    #[test]
    fn the_limit_on_text_holds() {
        let long: String = (0..400).map(|i| format!("[{:02}:{:02}] Asha: The release plan number {i} needs one more look from all of us\n", i / 60, i % 60)).collect();
        let lib = library(&[("Planning", 1, "", &long), ("Standup", 2, "", "[00:01] Rohit: The release is fine\n")]);
        let f = lib.search(&q(&[], &["release"], &[]), "Me", 4000);
        let chars: usize = f.passages.iter().flat_map(|p| &p.lines).map(|l| l.chars().count() + 1).sum();
        assert!(chars <= 4000, "{chars}");
        assert!(f.passages.iter().any(|p| p.title == "Standup"), "one long meeting doesn't push the other out");
        assert!(f.passages.iter().all(|p| p.lines.iter().map(|l| l.len()).sum::<usize>() <= PASSAGE_CHARS + 200));
    }

    #[test]
    fn names() {
        let all: Vec<String> = ["Asha Verma", "Asha Rao", "Priya", "Priyanka", "Mohammed Ali", "Ravi"].iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(same_name("asha", &all), ["Asha Verma", "Asha Rao"]);
        assert_eq!(same_name("Asha Rao", &all), ["Asha Rao"]);
        assert_eq!(same_name("Priya", &all), ["Priya"], "not Priyanka");
        assert_eq!(same_name("Priya Nair", &all), ["Priya"]);
        assert_eq!(same_name("Mohamed", &all), ["Mohammed Ali"], "as speech recognition may spell it");
        assert!(same_name("Farhan", &all).is_empty());
        assert_eq!(who("Asha?"), ("Asha", Sure::Guessed));
        assert_eq!(who("Speaker 3").1, Sure::Unnamed);
        assert_eq!(who("Others").1, Sure::Unnamed);
        assert_eq!(who("Asha Verma"), ("Asha Verma", Sure::Named));
    }

    #[test]
    fn words_in_both_scripts_and_forms() {
        for (a, b) in [("budget", "बजट"), ("release", "रिलीज़"), ("release", "रिलीज"), ("session", "सेशन"), ("production", "प्रोडक्शन"), ("company", "कंपनी"), ("testing", "टेस्टिंग"), ("client", "क्लाइंट"), ("deadline", "डेडलाइन"), ("server", "सर्वर")] {
            assert!(alike(a, b) > 0.0, "{a} {} / {b} {}", consonants(a), consonants(b));
        }
        for (a, b) in [("release", "releasing"), ("plan", "planned"), ("policy", "policies"), ("deploy", "deployment"), ("deadline", "deadlines")] {
            assert!(alike(a, b) >= 0.8, "{a} / {b}: {}", alike(a, b));
        }
        for (a, b) in [("release", "relax"), ("test", "text"), ("price", "prize"), ("budget", "बजाज")] {
            assert_eq!(alike(a, b), 0.0, "{a} / {b}");
        }
        assert_eq!(tokens("क्या हुआ? Q3 का बजट।"), ["क्या", "हुआ", "q3", "का", "बजट"]);
        assert!(is_filler("के") && is_filler("the") && !is_filler("budget"));
    }
}
