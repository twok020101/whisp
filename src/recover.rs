//! Recordings that never got their ending: whisp was killed, crashed or restarted for an update
//! before the note was written, and all that is left is the `<name>.live.txt` with the lines
//! heard so far.
//!
//! A recording holds a lock on its live file, which the system lets go of when the process
//! ends, however it ends. So a live file nobody holds is not a meeting going on, and the next
//! whisp to start turns it into an ordinary note.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::llm::Notes;
use crate::{notes, os, title};
use crate::transcript::{note_markdown, replace_notes};

pub const LIVE: &str = ".live.txt";

/// The call's and the microphone's audio, kept while a recording runs to tell the voices apart.
pub const AUDIO: [&str; 2] = [".app.pcm", ".mic.pcm"];

pub fn audio_dir() -> PathBuf {
    crate::config::data_dir().join("tmp")
}

/// Deletes the temporary audio of every recording whose note is saved. A recording going on, or
/// one that could not be saved, still has its live file, and keeps its audio.
pub fn delete_audio(audio: &Path, notes_dir: &Path) {
    for path in std::fs::read_dir(audio).into_iter().flatten().flatten().map(|e| e.path()) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Some(base) = AUDIO.iter().find_map(|end| name.strip_suffix(end)) else { continue };
        if notes_dir.join(format!("{base}.md")).exists() && !notes_dir.join(format!("{base}{LIVE}")).exists() {
            if let Err(e) = std::fs::remove_file(&path) {
                log::warn!("temporary audio not deleted: {e}");
            }
        }
    }
}

/// Removes everything a recording that is not to be kept has written.
pub fn discard(live: &Path, audio: &Path, base: &str) {
    let files = AUDIO.iter().map(|end| audio.join(format!("{base}{end}"))).chain([live.to_owned()]);
    for path in files.filter(|p| p.exists()) {
        if let Err(e) = std::fs::remove_file(&path) {
            log::warn!("{} not deleted: {e}", path.display());
        }
    }
}

/// Where locks don't work (some network folders), a live file untouched for this long is over.
const QUIET: Duration = Duration::from_secs(30 * 60);

/// Creates a recording's live transcript, held until the file is dropped.
pub fn create_live(path: &Path) -> Result<File> {
    let f = File::create(path).with_context(|| format!("creating {}", path.display()))?;
    if let Err(e) = os::lock(&f) {
        log::debug!("live transcript not locked: {e}");
    }
    Ok(f)
}

/// Whether a live transcript is still being written by a running whisp.
pub fn being_recorded(live: &Path) -> bool {
    let Ok(f) = File::open(live) else { return false };
    match os::try_lock(&f, true) {
        Ok(()) => false,
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(_)) => {
            f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_none_or(|quiet| quiet < QUIET)
        }
    }
}

/// `base`, or `base (2)`… when a meeting of that name is already in `dir`.
pub fn free_name(dir: &Path, base: &str) -> String {
    let taken = |name: &str| dir.join(format!("{name}.md")).exists() || dir.join(format!("{name}{LIVE}")).exists();
    if !taken(base) {
        return base.to_owned();
    }
    (2..).map(|n| format!("{base} ({n})")).find(|name| !taken(name)).expect("some number is free")
}

/// Turns every live file in `dir` that nobody is recording into a note. The transcript is saved
/// first, for all of them; then `write_notes` (transcript, title, date) adds the model's notes
/// and, where the recording only had a placeholder, its title.
/// `changed` is called whenever the folder's meetings changed. Returns the notes saved.
pub fn finish_interrupted(dir: &Path, audio: &Path, write_notes: impl Fn(&str, &str, &str) -> Result<Notes>, changed: impl Fn()) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut saved = Vec::new();
    for path in entries.flatten().map(|e| e.path()) {
        if !path.to_string_lossy().ends_with(LIVE) {
            continue;
        }
        match save(dir, &path) {
            Ok(Some(s)) => saved.push(s),
            Ok(None) => {}
            Err(e) => log::warn!("a recording that was cut off is not saved as a note yet: {e:#}"),
        }
    }
    delete_audio(audio, dir);
    if saved.is_empty() {
        return Vec::new();
    }
    log::info!("saved {} recording(s) that were cut off before their notes were written", saved.len());
    changed();
    for s in saved.iter_mut().filter(|s| !s.transcript.is_empty()) {
        match write_notes(&s.transcript, &s.title, &s.date) {
            Ok(n) => {
                // Only over the note as it was saved above: it may have been edited since.
                let untouched = std::fs::read_to_string(&s.note).is_ok_and(|now| now == s.markdown);
                let Some(md) = replace_notes(&s.markdown, &n.text).filter(|_| untouched) else { continue };
                if let Err(e) = std::fs::write(&s.note, md) {
                    log::warn!("notes of a recording that was cut off not saved: {e}");
                } else if let Some(t) = title::better(&s.title, n.title.as_deref()) {
                    match title::set(&s.note, &t) {
                        Ok(now) => s.note = now,
                        Err(e) => log::warn!("a recording that was cut off keeps its name: {e:#}"),
                    }
                }
                changed();
            }
            Err(e) => log::warn!("notes unavailable for a recording that was cut off: {e:#}"),
        }
    }
    saved.into_iter().map(|s| s.note).collect()
}

struct Saved {
    note: PathBuf,
    title: String,
    /// "2026-12-17 10:30", or nothing when the file name has no date.
    date: String,
    transcript: String,
    markdown: String,
}

/// Saves one live file as a note and removes it. `None` when there is nothing to do: it is being
/// recorded, or its note is already there.
fn save(dir: &Path, live: &Path) -> Result<Option<Saved>> {
    let mut f = File::open(live)?;
    if being_recorded(live) || matches!(os::try_lock(&f, false), Err(TryLockError::WouldBlock)) || !live.exists() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes)?;
    // Cut off in the middle of a letter, the rest still counts.
    let lines = notes::live_lines(&String::from_utf8_lossy(&bytes));
    let name = live.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let base = name.strip_suffix(LIVE).unwrap_or(&name);
    let note = dir.join(format!("{base}.md"));
    if let Ok(md) = std::fs::read_to_string(&note) {
        // Stopped between writing the note and removing this file.
        if lines.iter().all(|l| md.contains(said(l))) {
            std::fs::remove_file(live)?;
            return Ok(None);
        }
    }
    let note = if note.exists() { dir.join(format!("{}.md", free_name(dir, base))) } else { note };
    let (date, title) = notes::split_stem(base);
    let title = title.unwrap_or(base).to_owned();
    let date = date.unwrap_or_default();
    let minutes = lines.iter().filter_map(|l| notes::line_seconds(l)).max().unwrap_or(0) / 60;
    let transcript: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let markdown = note_markdown(&title, &date, minutes, None, &transcript);
    let mut out = OpenOptions::new().write(true).create_new(true).open(&note).with_context(|| format!("creating {}", note.display()))?;
    out.write_all(markdown.as_bytes()).and_then(|()| out.sync_all()).with_context(|| format!("writing {}", note.display()))?;
    std::fs::remove_file(live)?;
    Ok(Some(Saved { note, title, date, transcript, markdown }))
}

/// A transcript line's words, without its time and speaker (which the finished note may change).
fn said(line: &str) -> &str {
    line.split_once("] ").and_then(|(_, rest)| rest.split_once(": ")).map_or(line, |(_, words)| words).trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINES: &str = "[00:05] Alex (en): Morning all\n--- Asha said your name ---\nCatch-up\n---\n[12:40] Asha Verma (en): We ship on Friday\n";

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("whisp-recover-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_recording_not_kept_leaves_nothing_and_touches_no_other() {
        let dir = std::env::temp_dir().join(format!("whisp-discard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["a.live.txt", "a.app.pcm", "a.mic.pcm", "a (2).live.txt", "a (2).mic.pcm"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        discard(&dir.join("a.live.txt"), &dir, "a");
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(left, ["a (2).live.txt", "a (2).mic.pcm"]);
    }

    #[test]
    fn audio_goes_once_the_note_is_saved() {
        let (d, a) = (dir("audio"), dir("audio-tmp"));
        let track = |base: &str, i: usize| a.join(format!("{base}{}", AUDIO[i]));
        for base in ["cut off", "going on", "saved", "unknown"] {
            std::fs::write(track(base, 0), "x").unwrap();
            std::fs::write(track(base, 1), "x").unwrap();
        }
        std::fs::write(a.join("other.txt"), "x").unwrap();
        std::fs::write(d.join("cut off.live.txt"), LINES).unwrap();
        let _going = create_live(&d.join("going on.live.txt")).unwrap();
        std::fs::write(d.join("saved.md"), "# saved").unwrap();
        delete_audio(&a, &d);
        assert!(track("cut off", 0).exists(), "not before its note is saved");
        finish_interrupted(&d, &a, no_notes, || {});
        for i in [0, 1] {
            assert!(!track("cut off", i).exists() && !track("saved", i).exists());
            assert!(track("going on", i).exists());
            assert!(track("unknown", i).exists(), "no note to be sure of");
        }
        assert!(a.join("other.txt").exists());
    }

    fn no_notes(_: &str, _: &str, _: &str) -> Result<Notes> {
        anyhow::bail!("offline")
    }

    #[test]
    fn a_recording_cut_off_becomes_a_note() {
        let d = dir("orphan");
        let live = d.join("2026-12-17 1500 Teams call 1500.live.txt");
        std::fs::write(&live, LINES).unwrap();
        // Before whisp gets to it, it is a meeting that can be read, not one going on.
        let m = notes::find(&d, "latest").unwrap();
        assert!(!m.live);
        assert_eq!(notes::read(&m).unwrap().transcript.len(), 2);

        let calls = std::cell::Cell::new(0);
        let saved = finish_interrupted(
            &d,
            &d,
            |t, title, date| {
                assert!(t.contains("We ship on Friday") && !t.contains("Catch-up"));
                assert_eq!((title, date), ("Teams call 1500", "2026-12-17 15:00"));
                // The transcript is safe before the model is asked.
                assert!(!live.exists() && d.join("2026-12-17 1500 Teams call 1500.md").exists());
                Ok(Notes { title: Some("Ship date".into()), text: "## Summary\n\n- Friday".into() })
            },
            || calls.set(calls.get() + 1),
        );
        assert_eq!((saved.len(), calls.get()), (1, 2));
        let all = notes::list(&d);
        assert_eq!(all.len(), 1);
        let m = &all[0];
        assert_eq!((m.title.as_str(), &saved[0]), ("Ship date", &m.path));
        assert_eq!((m.id.as_str(), m.date.as_str(), m.minutes), ("2026-12-17 1500 Ship date", "2026-12-17 15:00", Some(12)));
        assert!(m.has_notes && !m.live);
        assert_eq!(m.speakers, ["Alex", "Asha Verma"]);
        let c = notes::read(m).unwrap();
        assert_eq!(c.notes, "## Summary\n\n- Friday");
        assert_eq!(c.transcript.len(), 2);
        assert!(finish_interrupted(&d, &d, no_notes, || {}).is_empty(), "once is enough");
    }

    #[test]
    fn a_recording_going_on_is_left_alone() {
        let d = dir("going");
        let live = d.join("2026-12-17 1500 Standup.live.txt");
        let mut f = create_live(&live).unwrap();
        f.write_all(LINES.as_bytes()).unwrap();
        assert!(notes::list(&d)[0].live);
        assert!(finish_interrupted(&d, &d, no_notes, || {}).is_empty());
        assert!(live.exists());
        drop(f);
        assert!(!notes::list(&d)[0].live);
        // Without the model, the transcript is kept.
        assert_eq!(finish_interrupted(&d, &d, no_notes, || {}).len(), 1);
        assert_eq!(notes::read(&notes::list(&d)[0]).unwrap().transcript.len(), 2);
    }

    #[test]
    fn a_note_already_there_is_never_written_over() {
        let d = dir("both");
        let (note, live) = (d.join("2026-12-17 1500 Meeting.md"), d.join("2026-12-17 1500 Meeting.live.txt"));
        // The same meeting, its speakers renamed since: only the leftover goes.
        let md = note_markdown("Meeting", "2026-12-17 15:00", 12, Some("- mine"), &LINES.replace("Alex", "Kshitij"));
        std::fs::write(&note, &md).unwrap();
        std::fs::write(&live, LINES).unwrap();
        assert_eq!(notes::list(&d).len(), 1, "one meeting, not two with one id");
        assert!(finish_interrupted(&d, &d, no_notes, || {}).is_empty());
        assert!(!live.exists());
        assert_eq!(std::fs::read_to_string(&note).unwrap(), md);
        // Another meeting of the same minute: kept beside it.
        std::fs::write(&live, "[00:01] Alex: Something else\n").unwrap();
        assert_eq!(finish_interrupted(&d, &d, no_notes, || {}), [d.join("2026-12-17 1500 Meeting (2).md")]);
        assert_eq!(std::fs::read_to_string(&note).unwrap(), md);
        assert_eq!(free_name(&d, "2026-12-17 1500 Meeting"), "2026-12-17 1500 Meeting (3)");
    }
}
