//! Your personal dictionary: words and names Whisper should expect (`[dictation] words`), and
//! replacements for things it keeps getting wrong (`[dictation.replacements]`, heard → written).
//! Used by dictation, meetings and `whisp transcribe`. Edited in the UI's Dictionary tab.

use std::collections::BTreeMap;

use serde::Deserialize;

/// A team's shared dictionary (`[dictation] team_file`), read with the config.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Team {
    pub words: Vec<String>,
    pub replacements: BTreeMap<String, String>,
}

impl Team {
    /// Empty when no file is set. A file that is missing or does not read is reported in the log
    /// and left out: dictation must not stop because a shared folder is offline.
    pub fn load(file: &str) -> Self {
        let file = file.trim();
        if file.is_empty() {
            return Self::default();
        }
        let path = match file.strip_prefix("~/") {
            Some(rest) => crate::config::home().join(rest),
            None => file.into(),
        };
        let read = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| toml::from_str(&t).map_err(|e| e.to_string()));
        read.unwrap_or_else(|e| {
            log::warn!("team dictionary {} not used: {e}", path.display());
            Self::default()
        })
    }
}

/// Your words, then the team's. Yours come first: the last hints are given up when there are
/// too many for Whisper (`stt::hints_that_fit`).
pub fn words(cfg: &crate::config::Dictation) -> Vec<String> {
    cfg.words.iter().chain(&cfg.team.words).cloned().collect()
}

/// Your replacements and the team's; yours win for the same phrase, case ignored.
pub fn replacements(cfg: &crate::config::Dictation) -> BTreeMap<String, String> {
    let mut out = cfg.replacements.clone();
    for (heard, written) in &cfg.team.replacements {
        if !out.keys().any(|k| k.trim().to_lowercase() == heard.trim().to_lowercase()) {
            out.insert(heard.clone(), written.clone());
        }
    }
    out
}

/// What Whisper and the cleanup model should expect: your words plus every replacement's result,
/// without duplicates (case ignored), in the order given.
pub fn vocabulary(words: &[String], replacements: &BTreeMap<String, String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in words.iter().chain(replacements.values()) {
        let w = w.trim();
        if !w.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(w)) {
            out.push(w.to_owned());
        }
    }
    out
}

/// The words Whisper is told to expect when you dictate or talk to the agent: your list, the
/// written forms of your replacements, and your own name, which you say often and which Whisper
/// rarely knows ("Kshitij" came out as "the Secretary"). Meetings leave the name out on purpose.
pub fn dictation_vocabulary(cfg: &crate::config::Config) -> Vec<String> {
    let mut words = words(&cfg.dictation);
    let name = cfg.meeting.my_name.trim();
    if !name.is_empty() && name != "Me" {
        words.push(name.to_owned());
    }
    vocabulary(&words, &replacements(&cfg.dictation))
}

/// `dictation_vocabulary` with the names of the apps, tools and projects on this Mac
/// (`mac_words`), which Whisper is often too old to know.
pub fn spoken_vocabulary(cfg: &crate::config::Config) -> Vec<String> {
    mac_words_first(dictation_vocabulary(cfg), &crate::mac_words::get(cfg))
}

/// How many names from this Mac come before your own words.
const FIRST_ON_MAC: usize = 10;

/// The likeliest names on this Mac, your words, then the rest of the names. Whisper follows the
/// first names of a long list most: with a few words ahead of it, "Claude" came out as "cloud".
pub fn mac_words_first(own: Vec<String>, on_mac: &[String]) -> Vec<String> {
    let (first, rest) = on_mac.split_at(on_mac.len().min(FIRST_ON_MAC));
    let mut words = Vec::new();
    add(&mut words, first.iter().cloned().chain(own).chain(rest.iter().cloned()), usize::MAX);
    words
}

/// Writes a name on this Mac the way it is spelled when Whisper got its sound but not its
/// letters: "Claud" → "Claude", "Ghosty" → "Ghostty". Only for names of five letters or more
/// that sound the same, so "cloud" stays "cloud".
pub fn spell_names(text: &str, names: &[String]) -> String {
    let names: Vec<(String, &str)> = names
        .iter()
        .filter(|n| n.chars().count() >= 5 && n.chars().all(char::is_alphabetic))
        .map(|n| (sound(n, true), n.as_str()))
        .collect();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(char::is_alphanumeric) {
        let end = rest[start..].find(|c: char| !c.is_alphanumeric()).map_or(rest.len(), |n| start + n);
        let word = &rest[start..end];
        // A silent e is only added to a word written as a name: "breath" is not the app Breathe.
        let as_name = word.starts_with(char::is_uppercase);
        let known = names.iter().any(|(_, n)| n.eq_ignore_ascii_case(word));
        let same = |(s, n): &&(String, &str)| *s == sound(word, true) && (as_name || sound(n, false) == sound(word, false));
        out.push_str(&rest[..start]);
        match names.iter().find(same) {
            Some((_, name)) if !known && word.chars().count() >= 5 => out.push_str(name),
            _ => out.push_str(word),
        }
        rest = &rest[end..];
    }
    out + rest
}

/// How a name sounds, near enough: double letters once, a last "y", "ie" or "ey" as "i", and
/// with `silent_e` no last "e".
fn sound(word: &str, silent_e: bool) -> String {
    let mut s: Vec<char> = word.to_lowercase().chars().collect();
    s.dedup();
    let mut s: String = s.into_iter().collect();
    for end in ["ie", "ey", "y"] {
        if let Some(stem) = s.strip_suffix(end) {
            return format!("{stem}i");
        }
    }
    if silent_e && s.ends_with('e') {
        s.pop();
    }
    s
}

/// Adds the hints not there yet (case ignored), up to `max` in all.
pub fn add(words: &mut Vec<String>, more: impl IntoIterator<Item = String>, max: usize) {
    for w in more {
        if words.len() >= max {
            break;
        }
        if !words.iter().any(|o| o.eq_ignore_ascii_case(&w)) {
            words.push(w);
        }
    }
}

/// Your replacements, plus each way Whisper has misheard your name (`[meeting] name_heard_as`)
/// written as your name, so dictation fixes it too.
pub fn dictation_replacements(cfg: &crate::config::Config) -> BTreeMap<String, String> {
    let mut dict = replacements(&cfg.dictation);
    let name = cfg.meeting.my_name.trim();
    if !name.is_empty() && name != "Me" {
        for heard in &cfg.meeting.name_heard_as {
            let heard = heard.trim();
            if !heard.is_empty() && !heard.eq_ignore_ascii_case(name) {
                dict.entry(heard.to_owned()).or_insert_with(|| name.to_owned());
            }
        }
    }
    dict
}

/// Replaces each heard phrase with its written form, case ignored, whole words only
/// ("cube control" → "kubectl", but "cat" never changes "category"). Longer phrases go first,
/// so "pie torch lightning" wins over "pie torch".
pub fn apply(text: &str, replacements: &BTreeMap<String, String>) -> String {
    let mut rules: Vec<(Vec<char>, &str)> = replacements
        .iter()
        .map(|(heard, written)| (fold(heard.trim()), written.as_str()))
        .filter(|(heard, _)| !heard.is_empty())
        .collect();
    if rules.is_empty() {
        return text.to_owned();
    }
    rules.sort_by_key(|r| std::cmp::Reverse(r.0.len()));
    let chars: Vec<char> = text.chars().collect();
    let folded: Vec<char> = chars.iter().map(|c| fold_char(*c)).collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    'outer: while i < chars.len() {
        let at_start = i == 0 || !is_word(chars[i - 1]);
        if at_start {
            for (heard, written) in &rules {
                let end = i + heard.len();
                if end <= chars.len()
                    && folded[i..end] == heard[..]
                    && (end == chars.len() || !is_word(chars[end]) || !is_word(chars[end - 1]))
                {
                    out.push_str(written);
                    i = end;
                    continue 'outer;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '\''
}

/// Lower case, one char for one char, so positions in the folded text match the original.
fn fold_char(c: char) -> char {
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

fn fold(s: &str) -> Vec<char> {
    s.chars().map(fold_char).collect()
}

/// Reads "heard = written" (also "heard -> written" or "heard → written") as typed in the UI.
pub fn parse_replacement(text: &str) -> Option<(String, String)> {
    let (heard, written) = ["→", "->", "=>", "="].iter().find_map(|sep| text.split_once(sep))?;
    let (heard, written) = (heard.trim(), written.trim());
    (!heard.is_empty() && !written.is_empty()).then(|| (heard.to_owned(), written.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_team_dictionary_adds_to_yours() {
        let file = std::env::temp_dir().join(format!("whisp-team-{}.toml", std::process::id()));
        std::fs::write(&file, "words = [\"Kubernetes\", \"Wakanda\"]\n[replacements]\n\"Cube control\" = \"kubectl\"\n\"sequel\" = \"SQL\"\n").unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.dictation.words = vec!["Bengaluru".into(), "kubernetes".into()];
        cfg.dictation.replacements = BTreeMap::from([("cube control".into(), "kubecontrol".into())]);
        cfg.dictation.team = Team::load(&file.to_string_lossy());
        assert_eq!(dictation_vocabulary(&cfg), ["Bengaluru", "kubernetes", "Wakanda", "kubecontrol", "SQL"]);
        assert_eq!(apply("use cube control and sequel", &dictation_replacements(&cfg)), "use kubecontrol and SQL");
        assert_eq!(Team::load("/nowhere/team.toml"), Team::default());
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn misheard_names_are_fixed_in_dictation() {
        let mut cfg = crate::config::Config::default();
        cfg.meeting.my_name = "Kshitij".into();
        cfg.meeting.name_heard_as = vec!["Shitij".into(), "kshitij".into()];
        let dict = dictation_replacements(&cfg);
        assert_eq!(apply("Hello, this is Shitij speaking", &dict), "Hello, this is Kshitij speaking");
        assert_eq!(dict.len(), 1, "the name itself is not a replacement");
    }

    #[test]
    fn names_on_this_mac_get_their_spelling() {
        let names = ["Claude", "Claude Code", "Ghostty", "Breathe", "Warp"].map(String::from);
        let s = |t: &str| spell_names(t, &names);
        assert_eq!(s("Hey Wisp, what's going on in my Claud?"), "Hey Wisp, what's going on in my Claude?");
        assert_eq!(s("Claud's answer"), "Claude's answer");
        assert_eq!(s("Open Ghosty."), "Open Ghostty.");
        assert_eq!(s("open ghostie, please"), "open Ghostty, please");
        for same in ["How much do cloud servers cost?", "claude and Claude Code", "take a breath", "it was ghostly", "Warpe", "क्या हाल है", ""] {
            assert_eq!(s(same), same);
        }
        assert_eq!(spell_names("Claud", &[]), "Claud");
    }

    #[test]
    fn the_likeliest_names_on_the_mac_lead() {
        let mac: Vec<String> = (0..12).map(|i| format!("App{i}")).collect();
        let words = mac_words_first(vec!["Asha".into(), "app3".into()], &mac);
        assert_eq!(words[..10], mac[..10]);
        assert_eq!(words[10..], ["Asha", "App10", "App11"]);
        assert_eq!(mac_words_first(vec!["Asha".into()], &[]), ["Asha"]);
    }

    #[test]
    fn dictation_hints_carry_your_name() {
        let mut cfg = crate::config::Config::default();
        cfg.dictation.words = vec!["Bedrock".into()];
        cfg.meeting.my_name = "Kshitij".into();
        assert_eq!(dictation_vocabulary(&cfg), vec!["Bedrock".to_owned(), "Kshitij".to_owned()]);
        cfg.meeting.my_name = "Me".into();
        assert_eq!(dictation_vocabulary(&cfg), vec!["Bedrock".to_owned()]);
    }

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn replaces_whole_words_case_ignored() {
        let r = map(&[("cube control", "kubectl"), ("cat", "Kat")]);
        assert_eq!(apply("Run Cube Control apply, then cube control get.", &r), "Run kubectl apply, then kubectl get.");
        assert_eq!(apply("a category of cat", &r), "a category of Kat");
        assert_eq!(apply("cats", &r), "cats", "not inside a longer word");
    }

    #[test]
    fn longest_phrase_wins() {
        let r = map(&[("pie torch", "PyTorch"), ("pie torch lightning", "PyTorch Lightning")]);
        assert_eq!(apply("use pie torch lightning or pie torch", &r), "use PyTorch Lightning or PyTorch");
    }

    #[test]
    fn works_with_other_scripts_and_punctuation() {
        let r = map(&[("क्षितिज", "Kshitij"), ("k8s", "Kubernetes"), ("c.i.", "CI")]);
        assert_eq!(apply("नमस्ते क्षितिज!", &r), "नमस्ते Kshitij!");
        assert_eq!(apply("on k8s, via c.i. now", &r), "on Kubernetes, via CI now");
        assert_eq!(apply("nothing here", &BTreeMap::new()), "nothing here");
    }

    #[test]
    fn vocabulary_has_words_and_results_once() {
        let v = vocabulary(&["Bedrock".into(), " kubectl ".into(), "".into()], &map(&[("cube control", "Kubectl"), ("x", "Teams")]));
        assert_eq!(v, vec!["Bedrock", "kubectl", "Teams"]);
    }

    #[test]
    fn typed_replacements_parse() {
        assert_eq!(parse_replacement("cube control = kubectl"), Some(("cube control".into(), "kubectl".into())));
        assert_eq!(parse_replacement("ex shitij -> Kshitij"), Some(("ex shitij".into(), "Kshitij".into())));
        assert_eq!(parse_replacement("a → b"), Some(("a".into(), "b".into())));
        assert_eq!(parse_replacement("no separator"), None);
        assert_eq!(parse_replacement(" = x"), None);
    }
}
