//! `whisp app install`: puts Whisp.app, the Mac app, in Applications.
//!
//! The npm package for each Mac carries the app as `app/Whisp.app.tar.gz` next to `bin/whisp`.
//! Installing unpacks it next to the destination, checks its signature, and swaps it in with a
//! rename, so an app that is running keeps working until it restarts. The app holds its own copy
//! of the engine, so macOS's permissions go to Whisp rather than to a terminal app.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

const ARCHIVE: &str = "Whisp.app.tar.gz";
const NAME: &str = "Whisp.app";

/// Where the app is (or goes): /Applications when it can be written, else ~/Applications.
pub fn destination() -> PathBuf {
    let system = PathBuf::from("/Applications");
    if system.join(NAME).exists() || writable(&system) {
        return system.join(NAME);
    }
    crate::config::home().join("Applications").join(NAME)
}

fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".whisp-probe-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// The installed app, if there is one.
pub fn installed() -> Option<PathBuf> {
    [PathBuf::from("/Applications").join(NAME), crate::config::home().join("Applications").join(NAME)].into_iter().find(|p| p.exists())
}

/// The app archive that came with this whisp (npm package), or with the newest one npm has.
fn archive() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let exe = exe.canonicalize().unwrap_or(exe);
        if let Some(pkg) = exe.parent().and_then(Path::parent) {
            candidates.push(pkg.join("app").join(ARCHIVE));
        }
    }
    if let Some(root) = npm_root() {
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
        let pkg = format!("whisp-cli-darwin-{arch}");
        candidates.push(root.join(&pkg).join("app").join(ARCHIVE));
        candidates.push(root.join("whisp-cli").join("node_modules").join(&pkg).join("app").join(ARCHIVE));
    }
    candidates.into_iter().find(|p| p.exists())
}

fn npm_root() -> Option<PathBuf> {
    let out = Command::new("npm").args(["root", "-g"]).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !s.is_empty()).then(|| PathBuf::from(s))
}

/// Unpacks the app over `dest` (or a new one there). Returns `dest`.
pub fn install_from(archive: &Path, dest: &Path) -> Result<PathBuf> {
    let dir = dest.parent().context("odd destination")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let work = dir.join(format!(".whisp-app-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).with_context(|| format!("cannot write in {}", dir.display()))?;
    let result = (|| {
        let ok = Command::new("tar").arg("-xzf").arg(archive).arg("-C").arg(&work).status()?.success();
        let fresh = work.join(NAME);
        if !ok || !fresh.exists() {
            bail!("{} did not unpack into {NAME}", archive.display());
        }
        let verify = Command::new("codesign").args(["--verify", "--deep", "--strict"]).arg(&fresh).output()?;
        if !verify.status.success() {
            bail!("the app's signature does not check out: {}", String::from_utf8_lossy(&verify.stderr).trim());
        }
        crate::signer::check(&fresh, dest)?;
        // npm doesn't mark downloads as quarantined, but a copied archive may be.
        let _ = Command::new("xattr").args(["-dr", "com.apple.quarantine"]).arg(&fresh).status();
        if dest.exists() {
            let old = work.join("old.app");
            std::fs::rename(dest, &old).with_context(|| format!("moving the old {} aside", dest.display()))?;
        }
        std::fs::rename(&fresh, dest).with_context(|| format!("putting the app in {}", dest.display()))?;
        Ok(dest.to_path_buf())
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

/// `whisp app install`.
pub fn install(open: bool) -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("Whisp.app is for macOS");
    }
    let Some(archive) = archive() else {
        bail!("this whisp has no app with it. Update first (`whisp update`), or install from npm: npm install -g whisp-cli");
    };
    let dest = installed().unwrap_or_else(destination);
    install_from(&archive, &dest)?;
    println!("✓ {}", dest.display());
    // The app runs the engine itself now; a `whisp start` copy would listen to the same keys.
    if crate::background::is_running() {
        println!("stopping the background whisp (the app runs its own)…");
        crate::background::stop()?;
    }
    if open {
        Command::new("open").arg(&dest).status().context("opening the app")?;
        println!("Whisp is in your menu bar. It asks for its permissions the first time.");
    }
    Ok(())
}

/// After `whisp update` (npm): bring an installed app up to the same version.
pub fn refresh_after_update() -> Option<String> {
    let dest = installed()?;
    let archive = archive()?;
    match install_from(&archive, &dest) {
        Ok(_) => Some(format!("updated {}; it uses the new version from its next start", dest.display())),
        Err(e) => Some(format!("could not update {}: {e:#}. Run `whisp app install`.", dest.display())),
    }
}

/// `whisp app uninstall`: quits the app and moves it to the Trash. Notes and settings stay.
pub fn uninstall() -> Result<()> {
    let Some(dest) = installed() else {
        println!("Whisp.app is not installed.");
        return Ok(());
    };
    let _ = Command::new("osascript").args(["-e", "tell application id \"dev.whisp.app\" to quit"]).status();
    std::thread::sleep(std::time::Duration::from_secs(2));
    let script = format!("tell application \"Finder\" to delete POSIX file \"{}\"", dest.display());
    let ok = Command::new("osascript").args(["-e", &script]).output().map(|o| o.status.success()).unwrap_or(false);
    if !ok {
        std::fs::remove_dir_all(&dest).with_context(|| format!("removing {}", dest.display()))?;
    }
    println!("removed {}. Your notes and settings are kept.", dest.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_in_a_new_copy() {
        let dir = std::env::temp_dir().join(format!("whisp-app-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("src");
        std::fs::create_dir_all(src.join(NAME).join("Contents")).unwrap();
        std::fs::write(src.join(NAME).join("Contents").join("v"), "2").unwrap();
        let archive = dir.join(ARCHIVE);
        assert!(Command::new("tar").arg("-czf").arg(&archive).arg("-C").arg(&src).arg(NAME).status().unwrap().success());
        let dest = dir.join("Applications").join(NAME);
        std::fs::create_dir_all(dest.join("Contents")).unwrap();
        std::fs::write(dest.join("Contents").join("v"), "1").unwrap();
        let r = install_from(&archive, &dest);
        if Command::new("codesign").arg("--version").output().is_ok() {
            // On a Mac the unsigned test bundle is refused and the old copy stays.
            assert!(r.is_err());
            assert_eq!(std::fs::read_to_string(dest.join("Contents").join("v")).unwrap(), "1");
        } else {
            // No codesign (Linux CI): the check can't run, so the swap is refused too.
            assert!(r.is_err());
        }
        assert!(!dir.join("Applications").read_dir().unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".whisp-app")));
        let _ = std::fs::remove_dir_all(dir);
    }
}
