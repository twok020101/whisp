//! whisp's own folders: what was said in calls, voiceprints, settings, logs. Another account on the
//! same computer has no business in them, so they open for you only (`rwx------`), whatever the
//! files inside allow. A folder you made yourself keeps the rights you gave it.

use std::io;
use std::path::{Path, PathBuf};

use crate::config::{self, Config};

/// Makes sure `dir` is there. If it wasn't, only you can open it.
pub fn create(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    if let Some(above) = dir.parent() {
        std::fs::create_dir_all(above)?;
    }
    #[cfg_attr(windows, expect(unused_mut, reason = "a folder in your profile is closed to others there"))]
    let mut new = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut new, 0o700);
    match new.create(dir) {
        // Another whisp was faster.
        Err(_) if dir.is_dir() => Ok(()),
        other => other,
    }
}

/// For a file that is needed for a moment, such as a screenshot on its way to the model. The
/// system's own folder for those is open to everyone on Linux.
pub fn passing() -> io::Result<PathBuf> {
    let dir = config::user_dir().join("tmp");
    create(&dir)?;
    Ok(dir)
}

/// Closes the folders whisp made before it closed them itself: called when it starts. The notes
/// folder only once and only where whisp puts it by itself, so rights you change later stay.
pub fn close_own(cfg: &Config) {
    let own = config::data_dir();
    if let Err(e) = create(&own) {
        log::warn!("whisp's folder {}: {e}", own.display());
    }
    close(&own);
    if let Some(settings) = config::config_path().parent() {
        close(settings);
    }
    let (notes, done) = (&cfg.meeting.notes_dir, own.join("notes-closed"));
    if *notes == config::default_notes_dir() && notes.is_dir() && !done.exists() {
        close(notes);
        let _ = std::fs::write(done, "1\n");
    }
}

/// Takes everyone else's rights off a folder. A link is left alone: what it leads to isn't whisp's.
fn close(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(now) = std::fs::symlink_metadata(dir) else { return };
        if !now.is_dir() || now.permissions().mode() & 0o077 == 0 {
            return;
        }
        if let Err(e) = std::fs::set_permissions(dir, PermissionsExt::from_mode(0o700)) {
            log::warn!("{} stays open to other accounts: {e}", dir.display());
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn rights(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_folder_whisp_makes_opens_for_you_only_and_yours_stays_as_it_is() {
        let root = std::env::temp_dir().join(format!("whisp-folders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let new = root.join("Notes").join("whisp");
        create(&new).unwrap();
        create(&new).unwrap();
        assert_eq!(rights(&new), 0o700);

        let yours = root.join("shared");
        std::fs::create_dir(&yours).unwrap();
        std::fs::set_permissions(&yours, PermissionsExt::from_mode(0o755)).unwrap();
        create(&yours).unwrap();
        assert_eq!(rights(&yours), 0o755, "it was there");

        let link = root.join("link");
        symlink(&yours, &link).unwrap();
        close(&link);
        assert_eq!(rights(&yours), 0o755, "only linked to");
        close(&yours);
        assert_eq!(rights(&yours), 0o700);
        close(&root.join("not there"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
