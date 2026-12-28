//! Keeping whisp up to date: `whisp update`, and a daily check while whisp runs that installs a
//! new version by itself (or only says so, as configured in `[update]`).
//!
//! Versions come from npm (`whisp-cli`). An npm install updates through npm; a binary installed
//! by hand is replaced with the one attached to the GitHub release; a development build (run from
//! `target/`) is never touched.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::Update;

const LATEST_URL: &str = "https://registry.npmjs.org/whisp-cli/latest";
const RELEASES_URL: &str = "https://github.com/twok020101/whisp/releases/download";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u64, u64, u64);

impl Version {
    /// Reads "1.2.3" (a leading "v" is fine). Pre-releases ("1.2.3-rc.1") are not offered.
    pub fn parse(text: &str) -> Option<Self> {
        let t = text.trim().trim_start_matches('v');
        if t.contains('-') {
            return None;
        }
        let mut parts = t.split('.').map(|p| p.parse::<u64>().ok());
        let v = Version(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(v)
    }

    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("crate version")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// How this copy of whisp was installed, which decides how it is updated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// From npm (`npm install -g whisp-cli`).
    Npm,
    /// A binary copied somewhere by hand (or from a GitHub release).
    Binary(PathBuf),
    /// Built from source and run from `target/`: never replaced.
    Dev(PathBuf),
    /// The engine inside Whisp.app: updated through npm, then the app is replaced whole
    /// (replacing the engine alone would break the app's signature).
    App,
}

pub fn install_kind(exe: &Path) -> Install {
    let s = exe.to_string_lossy();
    if s.contains(".app/Contents/") {
        Install::App
    } else if s.contains("/node_modules/whisp-cli") {
        Install::Npm
    } else if s.contains("/target/release/") || s.contains("/target/debug/") || s.contains("/target/aarch64-") || s.contains("/target/x86_64-") {
        Install::Dev(exe.to_path_buf())
    } else {
        Install::Binary(exe.to_path_buf())
    }
}

fn this_install() -> Result<Install> {
    let exe = std::env::current_exe().context("finding the whisp binary")?;
    Ok(install_kind(&exe.canonicalize().unwrap_or(exe)))
}

/// The newest version on npm.
pub async fn latest() -> Result<Version> {
    #[derive(Deserialize)]
    struct Latest {
        version: String,
    }
    let client = reqwest::Client::builder().timeout(Duration::from_secs(15)).build()?;
    let bytes = client
        .get(LATEST_URL)
        .header("accept", "application/json")
        .send()
        .await
        .context("asking npm for the latest whisp")?
        .error_for_status()?
        .bytes()
        .await?;
    let body: Latest = serde_json::from_slice(&bytes).context("reading npm's answer")?;
    Version::parse(&body.version).with_context(|| format!("npm gave an odd version \"{}\"", body.version))
}

/// Installs `to`. Returns a line saying what happened.
pub async fn install(to: Version) -> Result<String> {
    match this_install()? {
        Install::Npm | Install::App => {
            let spec = format!("whisp-cli@{to}");
            let out = tokio::task::spawn_blocking(move || std::process::Command::new("npm").args(["install", "-g", "--ignore-scripts", &spec]).output())
                .await?
                .context("running npm (is Node.js on your PATH?)")?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                let hint = if err.contains("EACCES") { " (npm's global folder needs admin rights: run `sudo npm install -g whisp-cli@latest`)" } else { "" };
                bail!("npm install failed{hint}: {}", err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no details"));
            }
            let app = tokio::task::spawn_blocking(crate::app::refresh_after_update).await.ok().flatten();
            Ok(match app {
                Some(a) => format!("updated whisp to {to} with npm; {a}"),
                None => format!("updated whisp to {to} with npm"),
            })
        }
        Install::Binary(path) => {
            replace_binary(&path, to).await?;
            Ok(format!("updated whisp to {to} ({})", path.display()))
        }
        Install::Dev(path) => bail!(
            "this is a development build ({}); update it with `git pull && cargo build --release`",
            path.display()
        ),
    }
}

/// Downloads the release archive for this Mac, checks that the binary inside is signed by whoever
/// signed this one, runs and reports the right version, then swaps it in place (a rename, so a running whisp keeps working).
async fn replace_binary(path: &Path, to: Version) -> Result<()> {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => bail!("no whisp release for {other}"),
    };
    let url = format!("{RELEASES_URL}/v{to}/whisp-{to}-darwin-{arch}.tar.gz");
    let dir = path.parent().context("binary has no folder")?;
    let work = dir.join(format!(".whisp-update-{}", std::process::id()));
    std::fs::create_dir_all(&work).with_context(|| format!("cannot write next to {} (no permission?)", path.display()))?;
    let result = async {
        let resp = reqwest::get(&url).await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            bail!("the {to} release has no build for this Mac yet; try again later");
        }
        let bytes = resp.error_for_status()?.bytes().await?;
        let archive = work.join("whisp.tar.gz");
        std::fs::write(&archive, &bytes)?;
        let status = std::process::Command::new("tar").arg("-xzf").arg(&archive).arg("-C").arg(&work).status()?;
        if !status.success() {
            bail!("could not unpack {url}");
        }
        let new = work.join("whisp");
        crate::signer::check(&new, path)?;
        let out = std::process::Command::new(&new).arg("--version").output().context("running the new whisp")?;
        let said = String::from_utf8_lossy(&out.stdout);
        if !said.contains(&to.to_string()) {
            bail!("the downloaded whisp says \"{}\", not {to}", said.trim());
        }
        std::fs::rename(&new, path).with_context(|| format!("replacing {}", path.display()))?;
        Ok(())
    }
    .await;
    let _ = std::fs::remove_dir_all(&work);
    result
}

/// What the last check found, so whisp asks npm at most once per `check_hours`.
#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    checked_at: u64,
    latest: String,
}

fn state_path() -> PathBuf {
    crate::config::data_dir().join("update.json")
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Whether a check is due, given the last one.
pub fn due(checked_at: u64, now: u64, hours: u32) -> bool {
    now.saturating_sub(checked_at) >= u64::from(hours.max(1)) * 3600
}

/// What a background check should do with what it found.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    Nothing,
    Tell(Version),
    Install(Version),
}

pub fn plan(settings: &Update, current: Version, latest: Version, install: &Install) -> Plan {
    if latest <= current || settings.auto == "off" {
        return Plan::Nothing;
    }
    match (settings.auto.as_str(), install) {
        ("install", Install::Npm | Install::App | Install::Binary(_)) => Plan::Install(latest),
        _ => Plan::Tell(latest),
    }
}

/// The check whisp runs in the background (UI and `whisp run`): at most once per
/// `check_hours`, then installs or announces a newer version. Never fails loudly.
pub async fn background(settings: Update) {
    if settings.auto == "off" {
        return;
    }
    let path = state_path();
    let state: State = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let current = Version::current();
    let latest = if due(state.checked_at, now(), settings.check_hours) {
        match latest().await {
            Ok(v) => {
                let s = State { checked_at: now(), latest: v.to_string() };
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(&path, serde_json::to_vec(&s).unwrap_or_default());
                v
            }
            Err(e) => {
                log::debug!("update check: {e:#}");
                return;
            }
        }
    } else {
        match Version::parse(&state.latest) {
            Some(v) => v,
            None => return,
        }
    };
    let Ok(install_kind) = this_install() else { return };
    match plan(&settings, current, latest, &install_kind) {
        Plan::Nothing => {}
        Plan::Tell(v) => {
            log::info!("whisp {v} is available (you have {current}): run `whisp update`");
            crate::status::set_update(Some(crate::status::Update::Available(v.to_string())));
        }
        Plan::Install(v) => {
            log::info!("updating whisp {current} → {v}…");
            crate::status::set_update(Some(crate::status::Update::Installing(v.to_string())));
            match install(v).await {
                Ok(_) => {
                    log::info!("whisp {v} installed: restart whisp to use it");
                    crate::status::set_update(Some(crate::status::Update::Installed(v.to_string())));
                }
                Err(e) => {
                    log::warn!("could not update to {v}: {e:#}. Run `whisp update` to try again.");
                    crate::status::set_update(Some(crate::status::Update::Failed(v.to_string())));
                }
            }
        }
    }
}

/// `whisp update [--check]`.
pub async fn command(check_only: bool) -> Result<()> {
    if !check_only && crate::config::live().is_some_and(|c| c.update.auto.trim() == "off") {
        // Switched off by the company, not by you: its administrators install new versions.
        crate::managed::may_change("update", "auto")?;
    }
    let current = Version::current();
    let latest = latest().await?;
    let _ = std::fs::write(state_path(), serde_json::to_vec(&State { checked_at: now(), latest: latest.to_string() })?);
    if latest <= current {
        println!("whisp {current} is the latest version.");
        return Ok(());
    }
    println!("whisp {latest} is available (you have {current}).");
    if check_only {
        println!("Run `whisp update` to install it.");
        return Ok(());
    }
    println!("{}", install(latest).await?);
    println!("Restart whisp to use it.");
    if crate::config::live().is_some_and(|c| crate::voice::wanted(&c.agent)) && !crate::voice::ready() {
        println!("The agent's natural voice (about 1 GB) downloads by itself when whisp starts; `whisp voice status` shows how far it is.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse_and_order() {
        assert_eq!(Version::parse("v0.2.0"), Some(Version(0, 2, 0)));
        assert!(Version::parse("0.10.0").unwrap() > Version::parse("0.9.9").unwrap());
        assert_eq!(Version::parse("0.3.0-rc.1"), None, "pre-releases are not offered");
        assert_eq!(Version::parse("1.2"), None);
        assert_eq!(Version::parse("1.2.3.4"), None);
        assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn install_kind_from_path() {
        let npm = Path::new("/opt/homebrew/lib/node_modules/whisp-cli/node_modules/whisp-cli-darwin-arm64/bin/whisp");
        assert_eq!(install_kind(npm), Install::Npm);
        assert!(matches!(install_kind(Path::new("/Users/k/whisp/target/release/whisp")), Install::Dev(_)));
        assert!(matches!(install_kind(Path::new("/usr/local/bin/whisp")), Install::Binary(_)));
        assert_eq!(install_kind(Path::new("/Applications/Whisp.app/Contents/Helpers/whisp")), Install::App);
    }

    #[test]
    fn checks_are_spaced_out() {
        assert!(due(0, 100_000, 24));
        assert!(!due(100_000, 100_000 + 3_600, 24));
        assert!(due(100_000, 100_000 + 24 * 3_600, 24));
    }

    #[test]
    fn what_a_background_check_does() {
        let v = |s| Version::parse(s).unwrap();
        let set = |auto: &str| Update { auto: auto.into(), check_hours: 24 };
        let npm = Install::Npm;
        let dev = Install::Dev("/x/target/release/whisp".into());
        assert_eq!(plan(&set("install"), v("0.2.0"), v("0.3.0"), &npm), Plan::Install(v("0.3.0")));
        assert_eq!(plan(&set("install"), v("0.2.0"), v("0.3.0"), &dev), Plan::Tell(v("0.3.0")), "dev builds are never replaced");
        assert_eq!(plan(&set("notify"), v("0.2.0"), v("0.3.0"), &npm), Plan::Tell(v("0.3.0")));
        assert_eq!(plan(&set("off"), v("0.2.0"), v("0.3.0"), &npm), Plan::Nothing);
        assert_eq!(plan(&set("install"), v("0.3.0"), v("0.3.0"), &npm), Plan::Nothing);
        assert_eq!(plan(&set("install"), v("0.4.0"), v("0.3.0"), &npm), Plan::Nothing, "never downgrade");
    }
}
