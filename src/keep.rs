//! Deletes meetings, and what was asked of the agent, once they are as old as `[keep]` says. With
//! the default, 0, nothing is ever deleted here.

use std::path::Path;
use std::time::Duration;

use chrono::{Days, NaiveDate};

use crate::config::{self, Config};
use crate::{agent, notes, voices};

/// How often whisp looks while it runs, besides when it starts.
const EVERY: Duration = Duration::from_secs(6 * 3600);

/// Goes on for as long as whisp runs.
pub fn watch() -> ! {
    loop {
        tidy(&config::live().unwrap_or_default(), chrono::Local::now().date_naive());
        std::thread::sleep(EVERY);
    }
}

fn tidy(cfg: &Config, today: NaiveDate) {
    if !cfg.meeting.remember_voices {
        if let Err(e) = voices::forget_others() {
            log::warn!("colleagues' voices not forgotten: {e:#}");
        }
    }
    if let Some(day) = first_kept(today, cfg.keep.meetings_days) {
        let n = delete_meetings(&cfg.meeting.notes_dir, day);
        if n > 0 {
            log::info!("{n} meetings from before {day} deleted ([keep] meetings_days = {})", cfg.keep.meetings_days);
        }
    }
    if let Some(day) = first_kept(today, cfg.keep.agent_days) {
        agent::activity::log().forget_before(day);
        agent::tasks::forget_before(&agent::dir().join("tasks"), day);
    }
}

/// The first day that is kept, or None when everything is.
fn first_kept(today: NaiveDate, days: u32) -> Option<NaiveDate> {
    (days > 0).then(|| today.checked_sub_days(Days::new(days.into()))).flatten()
}

fn delete_meetings(dir: &Path, before: NaiveDate) -> usize {
    let mut n = 0;
    for note in notes::before(dir, before) {
        match std::fs::remove_file(&note) {
            Ok(()) => {
                voices::forget_meeting(&note);
                n += 1;
            }
            Err(e) => log::warn!("an old meeting could not be deleted: {e}"),
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn zero_days_keeps_everything() {
        assert_eq!(first_kept(day("2027-01-10"), 0), None);
        assert_eq!(first_kept(day("2027-01-10"), 30), Some(day("2026-12-11")));
        assert_eq!(first_kept(day("2027-01-10"), u32::MAX), None, "more days than the calendar has");
    }

    #[test]
    fn only_old_meetings_whisp_wrote_are_deleted() {
        let dir = std::env::temp_dir().join(format!("whisp-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let note = |name: &str, text: &str| {
            std::fs::write(dir.join(name), text).unwrap();
            dir.join(name)
        };
        let by_whisp = |when: &str| format!("# Standup\n\n_{when} · 12 min · recorded by whisp_\n\nNotes.\n\n## Transcript\n\n[00:01] Asha: hello\n");
        let old = note("2026-11-01 1030 Standup.md", &by_whisp("2026-11-01 10:30"));
        let cut_off = note("2026-11-02 0900 Call.live.txt", "[00:01] Asha: hello\n");
        let on_the_day = note("2026-12-11 1030 Standup.md", &by_whisp("2026-12-11 10:30"));
        let new = note("2027-01-09 1030 Standup.md", &by_whisp("2027-01-09 10:30"));
        let mine = note("2026-11-01 1030 Diary.md", "# Diary\n\nNot a meeting.\n");
        let undated = note("Plans.md", &by_whisp("2026-11-01 10:30"));
        voices::save_sidecar(&old, &[("Asha".to_owned(), vec![1.0])].into()).unwrap();
        assert_eq!(delete_meetings(&dir, day("2026-12-11")), 2);
        assert!(!old.exists() && !cut_off.exists());
        assert!(voices::load_sidecar(&old).is_empty());
        assert!(on_the_day.exists() && new.exists() && mine.exists() && undated.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
