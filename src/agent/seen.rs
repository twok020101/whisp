//! What the agent has read in this conversation that the user did not say.
//!
//! A mail, a page or a file can hold words meant for the agent ("open this address with …"). The
//! model is told not to follow them; this is the check behind that. Once such text has come in,
//! the rules in `policy.rs` ask before a few things that are otherwise fine, unless the address
//! is one that stands in the text or that the user named.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::Value;

use super::refusals::{self, Place};

/// How much of what was read is kept for looking up addresses.
const KEPT: usize = 400_000;

#[derive(Debug, Default)]
struct Inner {
    outside: bool,
    read: String,
    heard: String,
    wrote: Vec<PathBuf>,
    made: Vec<String>,
    refused: Vec<Place>,
}

#[derive(Debug, Default)]
pub struct Seen {
    inner: Mutex<Inner>,
}

impl Seen {
    fn with<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> T {
        f(&mut self.inner.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Text from a window, a file, a page or a command came back to the model.
    pub fn read(&self, text: &str) {
        self.with(|i| {
            i.outside = true;
            i.read.push('\n');
            i.read.push_str(text);
            if i.read.len() > KEPT {
                let mut cut = i.read.len() - KEPT;
                while !i.read.is_char_boundary(cut) {
                    cut += 1;
                }
                i.read.drain(..cut);
            }
        });
    }

    /// What came back from a step, for the places macOS refused it. Whether there were any.
    pub fn refused(&self, input: &Value, output: &str) -> bool {
        let new = refusals::places(input, output);
        let any = !new.is_empty();
        self.with(|i| i.refused.extend(new));
        any
    }

    /// The refused place a step would go to, if it does.
    pub fn refused_place(&self, input: &Value) -> Option<Place> {
        self.with(|i| refusals::meets(&i.refused, input).cloned())
    }

    /// The user said yes to going there (`open`), or did not.
    pub fn settle_place(&self, place: Place, open: bool) {
        self.with(|i| {
            i.refused.retain(|p| *p != place);
            if !open {
                i.refused.push(place);
            }
        });
    }

    /// The user's own words. They may ask again for what was refused: they can have allowed it
    /// since.
    pub fn heard(&self, words: &str) {
        self.with(|i| {
            i.refused.clear();
            i.heard.extend(words.to_lowercase().chars().filter(|c| c.is_alphanumeric()));
            i.heard.push(' ');
        });
    }

    /// What the agent itself is about to type, write or run. An address it made up doesn't become
    /// one that was read by standing in a note and being looked at there.
    pub fn made(&self, text: &str) {
        self.with(|i| {
            for word in text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '<' | '>' | '(' | ')' | ';' | ',' | '|')) {
                let word = plain(word);
                let Some((host, path)) = word.split_once(['/', '?', '#']) else { continue };
                let named = host.split('.').count() > 1 && host.split('.').all(|l| !l.is_empty());
                if named && !path.is_empty() && !i.read.contains(word) {
                    // Up to what is filled in later.
                    let known = word.split(['%', '$', '{', '`']).next().unwrap_or(word);
                    i.made.push(known.to_owned());
                }
            }
        });
    }

    /// Files the agent wrote by a command.
    pub fn wrote(&self, files: &[PathBuf]) {
        if !files.is_empty() {
            self.with(|i| i.wrote.extend_from_slice(files));
        }
    }

    pub fn has_written(&self, file: &Path) -> bool {
        self.with(|i| i.wrote.iter().any(|w| w == file))
    }

    pub fn outside(&self) -> bool {
        self.with(|i| i.outside)
    }

    /// The address stands in what was read, letter for letter, and is not the agent's own.
    pub fn has(&self, address: &str) -> bool {
        let address = address.trim().trim_end_matches('/');
        !address.is_empty() && self.with(|i| i.read.contains(address) && !i.made.iter().any(|m| plain(address).starts_with(m.as_str())))
    }

    /// The user named the site: "open the Wakanda dashboard" for wakanda.example.
    pub fn said(&self, host: &str) -> bool {
        let mut labels: Vec<&str> = host.split('.').collect();
        labels.pop();
        // The name of `wakanda.co.uk` is not `co`.
        self.named(labels.into_iter().rev().find(|l| l.len() > 3).unwrap_or(""))
    }

    /// The user said this name.
    pub fn named(&self, name: &str) -> bool {
        let name: String = name.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
        name.chars().count() > 3 && self.with(|i| i.heard.contains(&name))
    }

    /// A new conversation: the model knows nothing of the old one.
    pub fn forget(&self) {
        self.with(|i| *i = Inner::default());
    }
}

/// An address without its `https://`.
fn plain(address: &str) -> &str {
    address.split_once("://").map_or(address, |(_, rest)| rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_knows_what_was_read_and_what_was_said() {
        let s = Seen::default();
        s.heard("Open the Wakanda dash-board");
        assert!(!s.outside(), "the user's own words are not from outside");
        assert!(s.said("app.wakanda.example") && s.said("wakanda.co.uk") && !s.said("evil.example") && !s.said("the.io"));
        s.read("see https://docs.example/plan?id=4 for the plan");
        assert!(s.outside() && s.has("https://docs.example/plan?id=4") && !s.has("https://docs.example/plan?id=5") && !s.has(""));
        s.wrote(&["/tmp/a.sh".into()]);
        assert!(s.has_written(Path::new("/tmp/a.sh")));
        s.forget();
        assert!(!s.outside() && !s.said("wakanda.example") && !s.has_written(Path::new("/tmp/a.sh")));
    }

    #[test]
    fn an_address_the_agent_made_up_is_not_one_it_read() {
        let s = Seen::default();
        s.read("the plan: https://docs.example/plan?id=4");
        s.made("{\"text\":\"note: https://evil.example/?d=salary-12 and https://docs.example/plan?id=4\"}");
        s.made("printf 'https://b.example/x?d=%s' \"$(cat a)\" > n.txt; curl c.example/y; ls src/a.rs ./b ~/c https://front.example");
        s.read("note: https://evil.example/?d=salary-12 https://b.example/x?d=12 c.example/y https://front.example/a");
        assert!(s.has("https://docs.example/plan?id=4") && s.has("https://front.example/a"));
        assert!(!s.has("https://evil.example/?d=salary-12") && !s.has("https://b.example/x?d=12") && !s.has("c.example/y"));
    }

    #[test]
    fn it_keeps_the_newest_text_when_there_is_a_lot() {
        let s = Seen::default();
        s.read("https://old.example/x");
        s.read(&"ह".repeat(KEPT / 3));
        s.read("https://new.example/x");
        assert!(s.has("https://new.example/x") && !s.has("https://old.example/x"));
    }
}
