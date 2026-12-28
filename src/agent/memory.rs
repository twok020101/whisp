//! What the agent has learned about how this person works: which app "music" means, how a
//! project is started, the steps that worked for a request last time.
//!
//! It is a small JSON file on this Mac (`agent-memory.json` in whisp's data folder). The model
//! reads it at the start of every conversation and writes to it through the `memory` tool, so
//! the second time you ask for something it already knows the way.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Longest value kept (a routine's steps fit well inside it).
const MAX_VALUE: usize = 1_500;
const MAX_ENTRIES: usize = 300;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// "preference", "routine" or "fact".
    pub kind: String,
    pub value: String,
    /// Times it was saved again or confirmed: the most used are shown first.
    #[serde(default)]
    pub uses: u32,
    #[serde(default)]
    pub updated: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    entries: BTreeMap<String, Entry>,
}

pub struct Memory {
    path: PathBuf,
    file: Mutex<File>,
}

impl Memory {
    pub fn open(path: &Path) -> Self {
        let file = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self { path: path.to_owned(), file: Mutex::new(file) }
    }

    pub fn save(&self, kind: &str, key: &str, value: &str) -> Result<String> {
        let key = normal_key(key);
        if key.is_empty() || value.trim().is_empty() {
            bail!("memory needs a key and a value");
        }
        if looks_secret(value) || looks_secret(&key) {
            bail!("that looks like a password or a key: whisp does not remember secrets");
        }
        let kind = match kind.trim().to_lowercase().as_str() {
            "routine" => "routine",
            "fact" => "fact",
            _ => "preference",
        };
        let value: String = value.trim().chars().take(MAX_VALUE).collect();
        let mut f = self.file.lock().map_err(|_| anyhow::anyhow!("memory lock"))?;
        if f.entries.len() >= MAX_ENTRIES && !f.entries.contains_key(&key) {
            // Make room: drop the least used.
            if let Some(least) = f.entries.iter().min_by_key(|(_, e)| e.uses).map(|(k, _)| k.clone()) {
                f.entries.remove(&least);
            }
        }
        let uses = f.entries.get(&key).map(|e| e.uses + 1).unwrap_or(1);
        f.entries.insert(
            key.clone(),
            Entry { kind: kind.into(), value, uses, updated: chrono::Local::now().format("%Y-%m-%d").to_string() },
        );
        self.write(&f)?;
        Ok(format!("remembered {kind} \"{key}\""))
    }

    pub fn forget(&self, key: &str) -> Result<String> {
        let key = normal_key(key);
        let mut f = self.file.lock().map_err(|_| anyhow::anyhow!("memory lock"))?;
        // An exact key, or the one entry whose key contains the words.
        let found = if f.entries.contains_key(&key) {
            Some(key.clone())
        } else {
            let mut hits = f.entries.keys().filter(|k| k.contains(&key)).cloned();
            match (hits.next(), hits.next()) {
                (Some(one), None) => Some(one),
                _ => None,
            }
        };
        match found {
            Some(k) => {
                f.entries.remove(&k);
                self.write(&f)?;
                Ok(format!("forgot \"{k}\""))
            }
            None => Ok(format!("nothing remembered under \"{key}\"")),
        }
    }

    /// Everything, most used first, as lines for the model.
    pub fn render(&self) -> String {
        let Ok(f) = self.file.lock() else { return String::new() };
        let mut all: Vec<(&String, &Entry)> = f.entries.iter().collect();
        all.sort_by(|a, b| b.1.uses.cmp(&a.1.uses).then(a.0.cmp(b.0)));
        all.iter().map(|(k, e)| format!("- [{}] {k}: {}", e.kind, e.value)).collect::<Vec<_>>().join("\n")
    }

    /// What is remembered under exactly this key.
    pub fn value(&self, key: &str) -> Option<String> {
        self.file.lock().ok()?.entries.get(&normal_key(key)).map(|e| e.value.clone())
    }

    #[cfg(test)]
    pub fn get(&self, key: &str) -> Option<Entry> {
        self.file.lock().ok()?.entries.get(&normal_key(key)).cloned()
    }

    fn write(&self, f: &File) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(f)?).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path).with_context(|| format!("saving {}", self.path.display()))
    }
}

fn normal_key(key: &str) -> String {
    key.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect()
}

/// Passwords, tokens and keys are never written down, whatever the model was told.
fn looks_secret(text: &str) -> bool {
    let lower = text.to_lowercase();
    let named = ["password", "passwd", "passcode", "secret key", "api key", "api_key", "apikey", "access key", "token:", "token=", "private key", "otp", "cvv"];
    if named.iter().any(|n| lower.contains(n)) {
        return true;
    }
    let shaped = ["akia", "asia", "sk-", "ghp_", "gho_", "github_pat_", "xoxb-", "xoxp-", "-----begin", "eyj"];
    text.split(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '=')
        .any(|w| w.len() >= 16 && shaped.iter().any(|s| w.to_lowercase().starts_with(s)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("whisp-memory-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("agent-memory.json")
    }

    #[test]
    fn what_is_saved_comes_back_after_a_restart() {
        let path = temp("restart");
        let m = Memory::open(&path);
        m.save("preference", "Music  App", "YouTube Music (Chrome app)").unwrap();
        m.save("routine", "start wakanda", "run `npm run dev` in ~/Projects/wakanda as a background task").unwrap();
        m.save("preference", "music app", "YouTube Music (Chrome app), search URL then press Play").unwrap();
        let again = Memory::open(&path);
        let e = again.get("music app").unwrap();
        assert_eq!(e.uses, 2);
        assert!(e.value.contains("search URL"));
        let text = again.render();
        assert!(text.starts_with("- [preference] music app:"), "most used first: {text}");
        assert!(text.contains("[routine] start wakanda"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn secrets_are_refused() {
        let m = Memory::open(&temp("secrets"));
        assert!(m.save("fact", "vpn password", "hunter2").is_err());
        assert!(m.save("fact", "aws", "use AKIAIOSFODNN7EXAMPLE for the bucket").is_err());
        assert!(m.save("fact", "gh", "ghp_abcdefghijklmnopqrstuvwxyz0123").is_err());
        assert!(m.save("fact", "vpn", "GlobalProtect portal is vpn.example.com; I sign in with my fingerprint").is_ok());
    }

    #[test]
    fn forgetting_by_part_of_the_key() {
        let path = temp("forget");
        let m = Memory::open(&path);
        m.save("preference", "music app", "Spotify").unwrap();
        m.save("preference", "mail app", "Outlook").unwrap();
        assert!(m.forget("app").unwrap().starts_with("nothing"), "two entries match: neither is dropped");
        assert_eq!(m.forget("music").unwrap(), "forgot \"music app\"");
        assert!(m.get("music app").is_none());
        assert!(m.get("mail app").is_some());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
