//! When macOS refuses the agent a folder, that is somebody's decision: the user's, or their
//! company's. It counts for the place and not just for the way in that was tried: Finder may well
//! open what a command wasn't allowed to. So the agent is told to stop, and whisp asks before it
//! goes near the place again.

use serde_json::Value;

/// How macOS, and the sandbox around a program, say it. ("Permission denied" is left out: that is
/// usually a file of the system's, or a script that isn't marked as one.)
const REFUSED: &[&str] = &["operation not permitted", "have permission to view", "(-54)", "(-10004)"];

/// The folders macOS guards, as they are written and as they are said.
const FOLDERS: &[(&str, &str)] = &[
    ("desktop", "your Desktop"),
    ("documents", "your Documents folder"),
    ("downloads", "your Downloads folder"),
    ("mobile documents", "iCloud Drive"),
    ("cloudstorage", "your cloud folders"),
];

/// What the model is told beside the refusal.
pub const STOP: &str = "\n(macOS refused this. The user or their company decides that, so do not look for another way in. Tell the user what was refused, and that they can allow it under System Settings → Privacy & Security → Files and Folders.)";

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    /// In lower case, as it stands in a command.
    written: String,
    pub said: String,
}

/// The places a step was refused, by what it was to do and what came back.
pub fn places(input: &Value, output: &str) -> Vec<Place> {
    let output = output.replace('’', "'");
    let refused: Vec<&str> = output.lines().filter(|l| REFUSED.iter().any(|r| l.to_lowercase().contains(r))).collect();
    if refused.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<Place> = refused.iter().flat_map(|line| named(line)).collect();
    if found.is_empty() {
        found = named(&words(input));
    }
    found.dedup();
    found
}

/// The first of `places` that a step has to do with.
pub fn meets<'a>(places: &'a [Place], input: &Value) -> Option<&'a Place> {
    let text = words(input).to_lowercase();
    places.iter().find(|p| has_word(&text, &p.written))
}

/// The guarded folders a text names, or else the path in it.
fn named(text: &str) -> Vec<Place> {
    let lower = text.to_lowercase();
    let folders: Vec<Place> = FOLDERS.iter().filter(|(f, _)| has_word(&lower, f)).map(|(f, said)| Place { written: (*f).into(), said: (*said).into() }).collect();
    if !folders.is_empty() {
        return folders;
    }
    let path = lower.find('/').map(|at| lower[at..].split([':', '\'', '"', '\n', '“', '”']).next().unwrap_or("").trim().trim_end_matches('/'));
    path.filter(|p| p.matches('/').count() > 1).map(|p| Place { written: p.into(), said: p.rsplit('/').next().unwrap_or(p).into() }).into_iter().collect()
}

fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| !text[..at].ends_with(char::is_alphanumeric) && !text[at + word.len()..].starts_with(char::is_alphanumeric))
}

/// Every text in a tool's input.
fn words(input: &Value) -> String {
    match input {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(words).collect::<Vec<_>>().join("\n"),
        Value::Object(o) => o.values().map(words).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn said(input: Value, output: &str) -> Vec<String> {
        places(&input, output).into_iter().map(|p| p.said).collect()
    }

    #[test]
    fn a_refusal_names_its_place() {
        let ls = json!({"command": "ls ~/Desktop"});
        assert_eq!(said(ls.clone(), "[exit code 1]\nls: /Users/asha/Desktop: Operation not permitted"), ["your Desktop"]);
        assert_eq!(said(json!({"path": "~/Documents/plan.pdf"}), "reading it: Operation not permitted (os error 1)"), ["your Documents folder"]);
        assert_eq!(said(json!({"target": "~/Downloads/a.pdf"}), "The file “a.pdf” couldn’t be opened because you don’t have permission to view it."), ["your Downloads folder"]);
        assert_eq!(said(json!({"command": "python3 x.py"}), "PermissionError: [Errno 1] Operation not permitted: '/Volumes/Team/Pay'"), ["pay"]);
        for other in ["total 8\nplan.md", "sh: ./do.sh: Permission denied", "ls: /Users/asha/Desktop/x: No such file or directory"] {
            assert!(places(&ls, other).is_empty(), "{other}");
        }
        assert!(places(&json!({"command": "kill 12"}), "kill: (12) - Operation not permitted").is_empty(), "not a place");
    }

    #[test]
    fn it_counts_for_every_way_in() {
        let no = places(&json!({"command": "ls ~/Desktop"}), "ls: /Users/asha/Desktop: Operation not permitted");
        for way in [
            json!({"script": "tell application \"Finder\" to get name of every item of desktop"}),
            json!({"target": "~/Desktop"}),
            json!({"app": "Finder", "steps": [{"do": "click", "find": "Desktop"}]}),
        ] {
            assert!(meets(&no, &way).is_some(), "{way}");
        }
        assert!(meets(&no, &json!({"command": "ls ~/Documents"})).is_none());
        assert!(meets(&no, &json!({"command": "ls ~/desktops"})).is_none());
    }
}
