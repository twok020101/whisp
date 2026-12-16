//! Your personal dictionary: words and names Whisper should expect (`[dictation] words`), and
//! replacements for things it keeps getting wrong (`[dictation.replacements]`, heard → written).
//! Used by dictation, meetings and `whisp transcribe`. Edited in the UI's Dictionary tab.

use std::collections::BTreeMap;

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
    let mut words = cfg.dictation.words.clone();
    let name = cfg.meeting.my_name.trim();
    if !name.is_empty() && name != "Me" {
        words.push(name.to_owned());
    }
    vocabulary(&words, &cfg.dictation.replacements)
}

/// Your replacements, plus each way Whisper has misheard your name (`[meeting] name_heard_as`)
/// written as your name, so dictation fixes it too.
pub fn dictation_replacements(cfg: &crate::config::Config) -> BTreeMap<String, String> {
    let mut dict = cfg.dictation.replacements.clone();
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
    fn misheard_names_are_fixed_in_dictation() {
        let mut cfg = crate::config::Config::default();
        cfg.meeting.my_name = "Kshitij".into();
        cfg.meeting.name_heard_as = vec!["Shitij".into(), "kshitij".into()];
        let dict = dictation_replacements(&cfg);
        assert_eq!(apply("Hello, this is Shitij speaking", &dict), "Hello, this is Kshitij speaking");
        assert_eq!(dict.len(), 1, "the name itself is not a replacement");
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
