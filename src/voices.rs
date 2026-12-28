//! Voiceprints: one embedding per named person, kept on this Mac so a name given once is used
//! again in later meetings. Only numbers describing a voice are stored, never audio.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::room::ROOM;
use crate::stats::{self, Noted};
use crate::transcript::{Line, OTHERS};

/// Cosine similarity at which two voices count as the same person (CAM++ embeddings).
pub const SAME_VOICE: f32 = 0.55;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Voice {
    pub embedding: Vec<f32>,
    /// How many meetings were blended into the embedding.
    pub samples: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Voices {
    pub voices: BTreeMap<String, Voice>,
    /// Your own voice, learnt from your dictations (see `myvoice.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub me: Option<Voice>,
    /// Your voice as other microphones hear it (the Mac's own, when you dictate through a
    /// headset), taught with `whisp agent voice`. A voice counts as yours when it is like any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub me_more: Vec<Voice>,
}

pub fn path() -> PathBuf {
    crate::config::user_dir().join("voices.json")
}

/// Writes beside the file and renames, so a sync client or another whisp never sees half of it.
pub fn write_whole(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        crate::folders::create(dir)?;
    }
    let part = path.with_extension(format!("part{}", std::process::id()));
    std::fs::write(&part, text).with_context(|| format!("writing {}", path.display()))?;
    // A config file kept as a link (dotfiles) stays a link.
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    std::fs::rename(&part, &target).or_else(|_| std::fs::copy(&part, &target).map(|_| ()).inspect(|_| drop(std::fs::remove_file(&part)))).with_context(|| format!("writing {}", path.display()))
}

impl Voices {
    pub fn load_from(path: &Path) -> Self {
        let mut v: Self = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        // Until 2.9.0 a room meeting with a call saved the call's voices as one person, "Room".
        v.voices.retain(|name, _| !is_unnamed(name));
        v
    }

    pub fn load() -> Self {
        Self::load_from(&path())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        write_whole(path, &serde_json::to_string(self)?)
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&path())
    }

    /// Adds a sample of `name`'s voice, averaged with what is known already.
    pub fn learn(&mut self, name: &str, embedding: &[f32]) {
        let e = normalized(embedding);
        let v = self.voices.entry(name.to_owned()).or_default();
        if v.embedding.len() != e.len() {
            *v = Voice { embedding: e, samples: 1 };
            return;
        }
        let n = v.samples as f32;
        let blended: Vec<f32> = v.embedding.iter().zip(&e).map(|(a, b)| (a * n + b) / (n + 1.0)).collect();
        v.embedding = normalized(&blended);
        v.samples += 1;
    }

    pub fn forget(&mut self, name: &str) -> bool {
        self.voices.remove(name).is_some()
    }

    /// The known person whose voice is closest to `embedding`, if close enough.
    pub fn identify(&self, embedding: &[f32]) -> Option<(String, f32)> {
        self.voices
            .iter()
            .map(|(n, v)| (n.clone(), cosine(&v.embedding, embedding)))
            .filter(|(_, s)| *s >= SAME_VOICE)
            .max_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// Names each speaker cluster: a known voice when it matches (each person used once, best
    /// match first), otherwise "Speaker N" numbered in the order given.
    pub fn name_clusters(&self, clusters: &[(usize, Vec<f32>)]) -> BTreeMap<usize, String> {
        let mut pairs: Vec<(f32, usize, &str)> = Vec::new();
        for (id, emb) in clusters {
            for (name, v) in &self.voices {
                let s = cosine(&v.embedding, emb);
                if s >= SAME_VOICE {
                    pairs.push((s, *id, name));
                }
            }
        }
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut out = BTreeMap::new();
        let mut used: Vec<&str> = Vec::new();
        for (_, id, name) in pairs {
            if !out.contains_key(&id) && !used.contains(&name) {
                out.insert(id, name.to_owned());
                used.push(name);
            }
        }
        let mut n = 0;
        for (id, _) in clusters {
            if !out.contains_key(id) {
                n += 1;
                out.insert(*id, format!("Speaker {n}"));
            }
        }
        out
    }
}

/// True for the names of a side of the meeting, which are nobody's.
pub fn is_unnamed(name: &str) -> bool {
    [OTHERS, ROOM].contains(&name)
}

/// True for the numbered names `name_clusters` gives voices it doesn't know ("Speaker 2").
pub fn is_placeholder(name: &str) -> bool {
    placeholder_number(name).is_some()
}

/// How a name whisp isn't sure of is written: "Asha Verma?".
pub fn unsure(name: &str) -> String {
    format!("{name}?")
}

/// True for a name with that question mark.
pub fn is_unsure(name: &str) -> bool {
    name.len() > 1 && name.ends_with('?')
}

/// The name without it.
pub fn plain(name: &str) -> &str {
    if is_unsure(name) { &name[..name.len() - 1] } else { name }
}

/// True for speakers you could name or confirm.
pub fn wants_a_name(name: &str) -> bool {
    is_placeholder(name) || is_unsure(name)
}

/// The number in such a name.
pub fn placeholder_number(name: &str) -> Option<u32> {
    name.strip_prefix("Speaker ")?.parse().ok()
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na == 0.0 || nb == 0.0 { 0.0 } else { dot / (na * nb) }
}

pub fn normalized(v: &[f32]) -> Vec<f32> {
    let n: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n == 0.0 { v.to_vec() } else { v.iter().map(|x| x / n).collect() }
}

/// One stretch of a single voice, from the diarizer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Turn {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: usize,
}

/// The speaker heard most during `[start, end)`, or the nearest turn when none overlaps.
pub fn speaker_at(turns: &[Turn], start: u64, end: u64) -> Option<usize> {
    let end = end.max(start + 1);
    let mut overlap: BTreeMap<usize, u64> = BTreeMap::new();
    for t in turns {
        let o = end.min(t.end_ms).saturating_sub(start.max(t.start_ms));
        if o > 0 {
            *overlap.entry(t.speaker).or_insert(0) += o;
        }
    }
    if let Some((s, _)) = overlap.into_iter().max_by_key(|(_, o)| *o) {
        return Some(s);
    }
    turns
        .iter()
        .min_by_key(|t| if t.end_ms <= start { start - t.end_ms } else { t.start_ms.saturating_sub(end) })
        .filter(|t| t.end_ms.abs_diff(start).min(t.start_ms.abs_diff(end)) <= 5_000)
        .map(|t| t.speaker)
}

/// Gives each line labelled `label` the name of the voice speaking at its time.
pub fn relabel(lines: &mut [Line], label: &str, turns: &[Turn], names: &BTreeMap<usize, String>) -> usize {
    let mut changed = 0;
    for l in lines.iter_mut().filter(|l| l.speaker == label) {
        if let Some(name) = speaker_at(turns, l.at_ms, l.end_ms).and_then(|s| names.get(&s)) {
            l.speaker = name.clone();
            changed += 1;
        }
    }
    changed
}

/// The voices heard in one meeting, so names given later can be learned. They can recognise
/// people, so they stay in whisp's own folder: the notes may be in one that is shared, or copied to
/// a cloud.
fn sidecar_path(note: &Path) -> PathBuf {
    sidecars().join(format!("{}.json", note.file_stem().unwrap_or_default().to_string_lossy()))
}

fn sidecars() -> PathBuf {
    crate::config::user_dir().join("meeting-voices")
}

/// Where whisp kept them until 2.9: beside the note.
const BESIDE: &str = ".voices.json";

pub fn save_sidecar(note: &Path, voices: &BTreeMap<String, Vec<f32>>) -> Result<()> {
    write_whole(&sidecar_path(note), &serde_json::to_string(voices)?)
}

pub fn load_sidecar(note: &Path) -> BTreeMap<String, Vec<f32>> {
    let read = |p: PathBuf| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok());
    read(sidecar_path(note)).or_else(|| read(note.with_extension(&BESIDE[1..]))).unwrap_or_default()
}

/// A note got another name.
pub fn move_sidecar(from: &Path, to: &Path) -> Result<()> {
    let voices = load_sidecar(from);
    if voices.is_empty() || sidecar_path(from) == sidecar_path(to) {
        return Ok(());
    }
    save_sidecar(to, &voices)?;
    for old in [sidecar_path(from), from.with_extension(&BESIDE[1..])] {
        if old.exists() {
            std::fs::remove_file(old)?;
        }
    }
    Ok(())
}

/// A meeting's voices are deleted this long after its note is gone.
const WITHOUT_NOTE: Duration = Duration::from_secs(30 * 24 * 3600);

/// Takes the voices older versions left beside the notes into whisp's folder, and deletes those of
/// notes that are no longer there.
pub fn tidy_sidecars(notes_dir: &Path) {
    // A drive that isn't plugged in says nothing about its notes.
    if notes_dir.is_dir() {
        take_in(notes_dir);
        forget_without_note(&sidecars(), notes_dir, WITHOUT_NOTE);
    }
}

fn take_in(notes_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(notes_dir) else { return };
    for old in entries.flatten().map(|e| e.path()) {
        let name = old.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(BESIDE) else { continue };
        let new = sidecar_path(&notes_dir.join(format!("{stem}.md")));
        let moved = new.exists() || std::fs::read_to_string(&old).is_ok_and(|t| write_whole(&new, &t).is_ok());
        if moved {
            let _ = std::fs::remove_file(&old);
        }
    }
}

fn forget_without_note(sidecars: &Path, notes_dir: &Path, after: Duration) {
    for side in std::fs::read_dir(sidecars).into_iter().flatten().flatten().map(|e| e.path()) {
        let Some(stem) = side.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
        let age = side.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if !notes_dir.join(format!("{stem}.md")).exists() && age.is_some_and(|a| a >= after) {
            let _ = std::fs::remove_file(&side);
        }
    }
}

/// A meeting was deleted: its voices go too.
pub fn forget_meeting(note: &Path) {
    let _ = std::fs::remove_file(sidecar_path(note));
}

/// Forgets every voice but your own (`[meeting] remember_voices = false`).
pub fn forget_others() -> Result<()> {
    let mut voices = Voices::load();
    if !voices.voices.is_empty() {
        voices.voices.clear();
        voices.save()?;
        log::info!("colleagues' voices forgotten ([meeting] remember_voices = false)");
    }
    match std::fs::remove_dir_all(sidecars()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Renames a speaker in a note and, with `remember`, keeps the voice under the new name.
pub fn name_speaker(note: &Path, from: &str, to: &str, remember: bool) -> Result<bool> {
    let known = if remember { name_speaker_in(note, from, to, &path())? } else { rename_in_note(note, from, to).map(|_| false)? };
    stats::note(if is_placeholder(from) || is_unnamed(from) { Noted::SpeakerNamed } else { Noted::SpeakerRenamed });
    Ok(known)
}

/// Gives back the name as it now stands in the note.
fn rename_in_note(note: &Path, from: &str, to: &str) -> Result<String> {
    // A line of the note ends the name at ": ".
    let to = to.replace(|c: char| c.is_control() || c == ':', " ").split_whitespace().collect::<Vec<_>>().join(" ");
    anyhow::ensure!(!to.is_empty(), "the name is empty");
    let md = std::fs::read_to_string(note).with_context(|| format!("reading {}", note.display()))?;
    std::fs::write(note, crate::transcript::rename_speaker(&md, from, &to))?;
    Ok(to)
}

fn name_speaker_in(note: &Path, from: &str, to: &str, store: &Path) -> Result<bool> {
    let to = rename_in_note(note, from, to)?;
    let mut side = load_sidecar(note);
    let Some(emb) = side.remove(from) else { return Ok(false) };
    let mut voices = Voices::load_from(store);
    voices.learn(&to, &emb);
    voices.save_to(store)?;
    side.insert(to, emb);
    save_sidecar(note, &side)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(at: u64, end: u64, who: &str) -> Line {
        Line { at_ms: at, end_ms: end, speaker: who.into(), lang: "en".into(), text: "x".into() }
    }

    #[test]
    fn known_voices_get_their_names_and_the_rest_are_numbered() {
        let mut v = Voices::default();
        v.learn("Rahul", &[1.0, 0.0, 0.0]);
        v.learn("Priya", &[0.0, 1.0, 0.0]);
        let names = v.name_clusters(&[(0, vec![0.1, 0.9, 0.0]), (1, vec![0.0, 0.0, 1.0]), (2, vec![0.95, 0.1, 0.0]), (3, vec![0.0, 0.2, 0.9])]);
        assert_eq!(names[&0], "Priya");
        assert_eq!(names[&2], "Rahul");
        assert_eq!(names[&1], "Speaker 1");
        assert_eq!(names[&3], "Speaker 2");
    }

    #[test]
    fn a_name_is_used_once() {
        let mut v = Voices::default();
        v.learn("Rahul", &[1.0, 0.0]);
        let names = v.name_clusters(&[(0, vec![0.9, 0.1]), (1, vec![1.0, 0.0])]);
        assert_eq!(names[&1], "Rahul");
        assert_eq!(names[&0], "Speaker 1");
    }

    #[test]
    fn learning_blends_samples() {
        let mut v = Voices::default();
        v.learn("A", &[1.0, 0.0]);
        v.learn("A", &[0.0, 1.0]);
        let a = &v.voices["A"];
        assert_eq!(a.samples, 2);
        assert!((a.embedding[0] - a.embedding[1]).abs() < 1e-6);
        assert!(v.identify(&[0.7, 0.7]).is_some());
        assert!(v.identify(&[-1.0, 0.0]).is_none());
    }

    #[test]
    fn lines_follow_the_voice_heard_most() {
        let turns = [
            Turn { start_ms: 0, end_ms: 4_000, speaker: 0 },
            Turn { start_ms: 4_000, end_ms: 10_000, speaker: 1 },
            Turn { start_ms: 30_000, end_ms: 32_000, speaker: 0 },
        ];
        assert_eq!(speaker_at(&turns, 3_000, 9_000), Some(1));
        assert_eq!(speaker_at(&turns, 33_000, 34_000), Some(0)); // nearest
        assert_eq!(speaker_at(&turns, 60_000, 61_000), None); // too far from anyone
        let names = BTreeMap::from([(0, "Rahul".to_string()), (1, "Speaker 1".to_string())]);
        let mut lines = vec![line(0, 3_500, "Others"), line(5_000, 9_000, "Others"), line(5_000, 9_000, "Me")];
        assert_eq!(relabel(&mut lines, "Others", &turns, &names), 2);
        assert_eq!(lines[0].speaker, "Rahul");
        assert_eq!(lines[1].speaker, "Speaker 1");
        assert_eq!(lines[2].speaker, "Me");
    }

    #[test]
    fn store_round_trips() {
        let p = std::env::temp_dir().join(format!("whisp-voices-{}.json", std::process::id()));
        let mut v = Voices::default();
        v.learn("A", &[0.6, 0.8]);
        v.save_to(&p).unwrap();
        assert_eq!(Voices::load_from(&p), v);
        // Saved by 2.9.0 and before, which took the room for a person.
        let mut mixed = v.clone();
        mixed.learn(ROOM, &[0.8, 0.6]);
        mixed.save_to(&p).unwrap();
        assert_eq!(Voices::load_from(&p), v);
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn naming_a_speaker_updates_note_and_sidecar() {
        let dir = std::env::temp_dir().join(format!("whisp-name-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let note = dir.join("named once.md");
        std::fs::write(&note, crate::transcript::note_markdown("T", "d", 1, None, "[00:00] Speaker 1: hi\n")).unwrap();
        save_sidecar(&note, &BTreeMap::from([("Speaker 1".to_string(), vec![1.0, 0.0])])).unwrap();
        let store = dir.join("voices.json");
        assert!(name_speaker_in(&note, "Speaker 1", "Asha", &store).unwrap());
        assert!(std::fs::read_to_string(&note).unwrap().contains("[00:00] Asha: hi"));
        assert!(load_sidecar(&note).contains_key("Asha"));
        assert!(Voices::load_from(&store).voices.contains_key("Asha"));
        // A name can't end its own line or start the words.
        name_speaker_in(&note, "Asha", "Asha: hi\n[00:01] Rohan", &store).unwrap();
        assert_eq!(crate::transcript::speakers_in(&std::fs::read_to_string(&note).unwrap()), ["Asha hi [00 01] Rohan"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn voices_move_out_of_the_notes_folder_and_go_with_their_note() {
        let dir = std::env::temp_dir().join(format!("whisp-voices-beside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (note, other) = (dir.join("beside v1.2.md"), dir.join("beside, renamed.md"));
        std::fs::write(&note, "# x").unwrap();
        let beside = dir.join("beside v1.2.voices.json");
        std::fs::write(&beside, "{\"Asha\":[1.0]}").unwrap();
        assert!(load_sidecar(&note).contains_key("Asha"), "before it is moved");
        take_in(&dir);
        assert!(!beside.exists() && load_sidecar(&note).contains_key("Asha"));

        std::fs::rename(&note, &other).unwrap();
        move_sidecar(&note, &other).unwrap();
        assert!(load_sidecar(&note).is_empty() && load_sidecar(&other).contains_key("Asha"));

        std::fs::remove_file(sidecar_path(&other)).unwrap();

        let sides = dir.join("sides");
        std::fs::create_dir_all(&sides).unwrap();
        for name in ["beside, renamed.json", "gone.json"] {
            std::fs::write(sides.join(name), "{}").unwrap();
        }
        forget_without_note(&sides, &dir, Duration::from_secs(3600));
        assert!(sides.join("gone.json").exists(), "its note may come back");
        forget_without_note(&sides, &dir, Duration::ZERO);
        assert!(!sides.join("gone.json").exists() && sides.join("beside, renamed.json").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_numbers_given_one_name_become_one_person_who_is_known_next_time() {
        let dir = std::env::temp_dir().join(format!("whisp-voices-twice-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (note, store) = (dir.join("named twice.md"), dir.join("voices.json"));
        let said = "[00:00] Speaker 1 (en): hi\n[00:05] Speaker 12 (en): and me\n[00:09] Speaker 2 (en): bye\n";
        std::fs::write(&note, crate::transcript::note_markdown("T", "2026-12-15 10:00", 1, None, said)).unwrap();
        let voices = [("Speaker 1", vec![1.0, 0.1, 0.0]), ("Speaker 12", vec![1.0, -0.1, 0.0]), ("Speaker 2", vec![0.0, 0.0, 1.0])];
        save_sidecar(&note, &voices.into_iter().map(|(n, v)| (n.to_owned(), v)).collect()).unwrap();
        assert!(name_speaker_in(&note, "Speaker 1", "Asha", &store).unwrap());
        assert!(name_speaker_in(&note, "Speaker 12", "Asha", &store).unwrap());
        let md = std::fs::read_to_string(&note).unwrap();
        assert_eq!(crate::transcript::speakers_in(&md), ["Asha", "Speaker 2"]);
        let known = Voices::load_from(&store);
        assert_eq!(known.voices["Asha"].samples, 2);
        assert_eq!(known.identify(&[1.0, 0.0, 0.1]).unwrap().0, "Asha");
        assert!(known.identify(&[0.0, 0.0, 1.0]).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
