//! Notices when someone in a call says your name, and puts a short catch-up on screen: what was
//! asked and what was said in the last minutes, so you can answer after stepping away.

use std::time::{Duration, Instant};

/// Names to listen for: your name, its first word, and the other ways it is heard.
pub fn names(my_name: &str, heard_as: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |n: &str| {
        let n = n.trim().to_lowercase();
        if n.chars().count() >= 3 && n != "me" && !out.contains(&n) {
            out.push(n);
        }
    };
    add(my_name);
    if let Some(first) = my_name.split_whitespace().next() {
        add(first);
    }
    for h in heard_as {
        add(h);
    }
    out
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && !is_mark(c))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Devanagari vowel signs and viramas are not alphanumeric but belong inside a word.
fn is_mark(c: char) -> bool {
    ('\u{0900}'..='\u{0903}').contains(&c) || ('\u{093A}'..='\u{094F}').contains(&c) || ('\u{0951}'..='\u{0957}').contains(&c) || ('\u{0962}'..='\u{0963}').contains(&c)
}

/// Edit distance, for names Whisper spells a little differently ("Kshitiz" for "Kshitij").
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

fn close(word: &str, name: &str) -> bool {
    let len = name.chars().count();
    let allowed = match len {
        0..=4 => 0,
        5..=7 => 1,
        _ => 2,
    };
    word == name || (allowed > 0 && distance(word, name) <= allowed)
}

/// The name heard in `text`, if any. Multi-word names must appear in order.
pub fn find(text: &str, names: &[String]) -> Option<String> {
    let ws = words(text);
    for name in names {
        let parts = words(name);
        if parts.is_empty() || parts.len() > ws.len() {
            continue;
        }
        let hit = ws.windows(parts.len()).any(|win| win.iter().zip(&parts).all(|(w, p)| close(w, p)));
        if hit {
            return Some(name.clone());
        }
    }
    None
}

/// Keeps alerts from repeating while people keep saying your name.
#[derive(Debug, Default)]
pub struct Throttle {
    last: Option<Instant>,
}

impl Throttle {
    pub const GAP: Duration = Duration::from_secs(60);

    pub fn ready(&mut self, now: Instant) -> bool {
        if self.last.is_some_and(|t| now.duration_since(t) < Self::GAP) {
            return false;
        }
        self.last = Some(now);
        true
    }
}

/// The catch-up shown when no model is available: the last lines as they were said.
pub fn plain_catch_up(recent: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = recent.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_include_the_first_name_and_spellings() {
        let n = names("Kshitij Kurandwad", &["Shitij".into(), "क्षितिज".into()]);
        assert_eq!(n, vec!["kshitij kurandwad", "kshitij", "shitij", "क्षितिज"]);
        assert!(names("Me", &[]).is_empty());
    }

    #[test]
    fn finds_the_name_even_when_misspelled() {
        let n = names("Kshitij", &["Shitij".into()]);
        assert_eq!(find("Kshitij, can you check the build?", &n).as_deref(), Some("kshitij"));
        assert_eq!(find("what do you think Kshitiz", &n).as_deref(), Some("kshitij"));
        assert_eq!(find("shitij bhai, update?", &n).as_deref(), Some("kshitij"));
        assert!(find("the kitchen is ready", &n).is_none());
    }

    #[test]
    fn finds_hindi_spelling() {
        let n = names("Kshitij", &["क्षितिज".into()]);
        assert!(find("क्षितिज, क्या आप देख सकते हो?", &n).is_some());
    }

    #[test]
    fn short_names_must_match_exactly() {
        let n = names("Ravi", &[]);
        assert!(find("ravi?", &n).is_some());
        assert!(find("rave on", &n).is_none());
    }

    #[test]
    fn throttle_waits_a_minute() {
        let mut t = Throttle::default();
        let now = Instant::now();
        assert!(t.ready(now));
        assert!(!t.ready(now + Duration::from_secs(10)));
        assert!(t.ready(now + Duration::from_secs(61)));
    }

    #[test]
    fn plain_catch_up_keeps_the_last_lines() {
        assert_eq!(plain_catch_up("a\nb\nc", 2), "b\nc");
    }
}
