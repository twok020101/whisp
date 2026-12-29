//! Settings a company decides for everyone who uses whisp there (docs/companies.md): a file in the
//! format of config.toml that only an administrator of the computer can write, or a configuration
//! profile on a managed Mac. What it names wins over the user's own file and can't be changed in
//! whisp; everything else stays the user's choice.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use toml::{Table, Value};

use crate::config::Config;

/// The company's settings on this computer. Usually none.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Managed {
    settings: Table,
    /// The files they came from.
    pub from: Vec<PathBuf>,
}

/// Where the file is.
pub fn path() -> &'static Path {
    Path::new(if cfg!(target_os = "macos") {
        "/Library/Application Support/whisp/managed.toml"
    } else if cfg!(windows) {
        // Not ProgramData, where everyone may add files.
        "C:\\Program Files\\whisp\\managed.toml"
    } else {
        "/etc/whisp/managed.toml"
    })
}

/// The settings that take one of a few words.
const WORDS: &[(&str, &[&str])] = &[
    ("agent.confirm", &["risky", "all", "changes", "always", "never", "off", "none"]),
    ("agent.brain", &["auto", "bedrock", "claude-code"]),
    ("llm.provider", &["auto", "bedrock", "claude-code", "openai", "none", "off"]),
    ("update.auto", &["install", "notify", "off"]),
    ("usage.share", &["yes", "no"]),
];

/// Where macOS puts the settings of a configuration profile for whisp.
fn profile() -> Option<&'static Path> {
    cfg!(target_os = "macos").then(|| Path::new("/Library/Managed Preferences/dev.whisp.app.plist"))
}

impl Managed {
    /// Reads what is there now. A file that doesn't read is an error, not an empty one: whisp
    /// must not go on without rules somebody thinks are in force.
    fn read(file: &Path, profile: Option<&Path>) -> Result<Self> {
        let mut all = Self::default();
        match std::fs::read_to_string(file) {
            Ok(text) => all.add(Self::parse(&text, file)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| broken(file)),
        }
        let Some(profile) = profile else { return Ok(all) };
        if profile.try_exists().with_context(|| broken(profile))? {
            let out = std::process::Command::new("/usr/bin/plutil").args(["-convert", "json", "-o", "-"]).arg(profile).output().with_context(|| broken(profile))?;
            all.add(Self::from_json(&out.stdout, profile)?);
        }
        Ok(all)
    }

    /// Settings in the format of config.toml, refused as a whole when one can't be used.
    pub fn parse(text: &str, from: &Path) -> Result<Self> {
        let settings = toml::from_str(text).with_context(|| broken(from))?;
        Self::checked(settings, from)
    }

    fn from_json(json: &[u8], from: &Path) -> Result<Self> {
        let json: serde_json::Value = serde_json::from_slice(json).with_context(|| broken(from))?;
        Self::checked(Table::try_from(json).with_context(|| broken(from))?, from)
    }

    fn checked(settings: Table, from: &Path) -> Result<Self> {
        if let Some((section, _)) = settings.iter().find(|(_, v)| !v.is_table()) {
            bail!("{}: \"{section}\" is not inside a section such as [agent]", broken(from));
        }
        let new = Self { settings, from: vec![from.to_owned()] };
        new.merged(Config::default()).with_context(|| broken(from))?;
        Ok(new)
    }

    /// Adds another file's settings, which win.
    fn add(&mut self, other: Self) {
        merge(&mut self.settings, other.settings);
        self.from.extend(other.from);
    }

    /// The names of the settings, as `agent.enabled`.
    pub fn names(&self) -> Vec<String> {
        self.settings.iter().flat_map(|(s, keys)| keys.as_table().into_iter().flatten().map(move |(k, _)| format!("{s}.{k}"))).collect()
    }

    pub fn has(&self, section: &str, key: &str) -> bool {
        self.settings.get(section).and_then(|s| s.get(key)).is_some()
    }

    /// Names this version of whisp doesn't have: a slip of the pen, or a setting of a newer one.
    pub fn unknown(&self) -> Vec<String> {
        let ours = Table::try_from(Config::default()).unwrap_or_default();
        let known = |name: &String| {
            let (section, key) = name.split_once('.').unwrap_or_default();
            section == "prices" || ours.get(section).and_then(|s| s.get(key)).is_some()
        };
        self.names().into_iter().filter(|n| !known(n)).collect()
    }

    /// Settings whose word whisp doesn't know. It would go on with the default, which may be the
    /// very thing the company wanted to rule out.
    fn unknown_words(&self) -> Vec<String> {
        WORDS.iter().filter_map(|(name, words)| {
            let (section, key) = name.split_once('.')?;
            let set = self.settings.get(section)?.get(key)?.as_str()?.trim().to_lowercase();
            (!words.contains(&set.as_str())).then(|| format!("whisp {} doesn't know {name} = \"{set}\"", env!("CARGO_PKG_VERSION")))
        }).collect()
    }

    /// `cfg` with the company's settings in place of its own.
    pub fn apply(&self, cfg: Config) -> Result<Config> {
        if self.settings.is_empty() {
            return Ok(cfg);
        }
        self.merged(cfg)
    }

    fn merged(&self, mut cfg: Config) -> Result<Config> {
        let team = std::mem::take(&mut cfg.dictation.team); // read from its file, not a setting
        let mut all = Table::try_from(&cfg)?;
        merge(&mut all, self.settings.clone());
        let mut cfg: Config = all.try_into()?;
        cfg.dictation.team = team;
        Ok(cfg)
    }

    /// `name = value` for each setting, one to a line.
    fn lines(&self) -> Vec<String> {
        self.settings.iter().flat_map(|(s, keys)| keys.as_table().into_iter().flatten().map(move |(k, v)| format!("{s}.{k} = {v}"))).collect()
    }
}

/// Puts each setting of `new` in the place of the same one in `all`. A setting is replaced as a
/// whole, also when it is a list or a table of its own.
fn merge(all: &mut Table, new: Table) {
    for (section, keys) in new {
        let Value::Table(keys) = keys else { continue };
        if let Value::Table(have) = all.entry(section).or_insert_with(|| Value::Table(Table::new())) {
            have.extend(keys);
        }
    }
}

fn broken(from: &Path) -> String {
    format!("your company's settings for whisp can't be used ({})", from.display())
}

#[cfg(not(test))]
static NOW: std::sync::RwLock<Option<Arc<Managed>>> = std::sync::RwLock::new(None);

/// The company's settings as last read.
#[cfg(not(test))]
pub fn now() -> Arc<Managed> {
    NOW.read().ok().and_then(|m| m.clone()).unwrap_or_default()
}

/// Reads them again (each time the user's own file is read).
#[cfg(not(test))]
pub fn refresh() -> Result<Arc<Managed>> {
    let new = Arc::new(Managed::read(path(), profile())?);
    if *new != *now() {
        log::info!("your company set {}", new.names().join(", "));
        for problem in problems(&new) {
            log::warn!("{problem}");
        }
    }
    if let Ok(mut m) = NOW.write() {
        *m = Some(new.clone());
    }
    Ok(new)
}

// A test sets its own, for its own thread: what the company of the person running the tests
// decided is not whisp's to test.
#[cfg(test)]
thread_local! { static NOW: std::cell::RefCell<Arc<Managed>> = Default::default(); }

#[cfg(test)]
pub fn now() -> Arc<Managed> {
    NOW.with_borrow(Arc::clone)
}

#[cfg(test)]
pub fn refresh() -> Result<Arc<Managed>> {
    Ok(now())
}

/// What an administrator should look at.
fn problems(m: &Managed) -> Vec<String> {
    let open = m.from.iter().filter(|p| others_can_write(p)).map(|p| format!("{} can be changed by people who are not administrators", p.display()));
    open.chain(slips(m)).collect()
}

/// What in the settings themselves does nothing.
fn slips(m: &Managed) -> Vec<String> {
    let names = m.unknown().into_iter().map(|n| format!("whisp {} has no setting \"{n}\"", env!("CARGO_PKG_VERSION")));
    names.chain(m.unknown_words()).collect()
}

/// Whether someone other than the administrator could change or replace the file.
#[cfg(unix)]
fn others_can_write(file: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let open = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.uid() != 0 || m.mode() & 0o022 != 0);
    open(file) || file.parent().is_some_and(open)
}

#[cfg(not(unix))]
fn others_can_write(_: &Path) -> bool {
    false
}

/// A change to a setting the company decided.
#[derive(Debug)]
pub struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "your company decides this one ({}), so it can't be changed here", self.0)
    }
}

impl std::error::Error for Refused {}

/// An error when the company decided this setting.
pub fn may_change(section: &str, key: &str) -> Result<()> {
    if now().has(section, key) {
        return Err(Refused(format!("{section}.{key}")).into());
    }
    Ok(())
}

/// An error when the company switched the agent off.
pub fn agent_allowed(cfg: &Config) -> Result<()> {
    if cfg.agent.enabled { Ok(()) } else { may_change("agent", "enabled") }
}

/// `whisp managed [file]`: what the company set on this computer, or what a file would set.
pub fn command(file: Option<&Path>) -> Result<()> {
    let m = match file {
        Some(f) => Arc::new(Managed::parse(&std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))?, f)?),
        None => now(),
    };
    if m.names().is_empty() {
        println!("No company settings on this computer. whisp looks for them in:");
        for p in std::iter::once(path()).chain(profile()) {
            println!("  {}", p.display());
        }
        return Ok(());
    }
    println!("{}", if file.is_some() { "This file sets, for everyone on the computer:" } else { "Set by your company:" });
    for line in m.lines() {
        println!("  {line}");
    }
    // A file that isn't in its place yet may well belong to the person writing it.
    let wrong = if file.is_some() { slips(&m) } else { problems(&m) };
    for p in &wrong {
        println!("✗ {p}");
    }
    if file.is_some() && !wrong.is_empty() {
        bail!("not everything in this file would work");
    }
    Ok(())
}

/// Lines for `whisp doctor`.
pub fn doctor() -> Vec<String> {
    let m = now();
    if m.names().is_empty() {
        return Vec::new();
    }
    let from: Vec<String> = m.from.iter().map(|p| p.display().to_string()).collect();
    let mut out = vec![format!("✓ your company's settings ({}): {}", from.join(", "), m.names().join(", "))];
    out.extend(problems(&m).into_iter().map(|p| format!("✗ {p}")));
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::config;

    /// Puts a company's settings in force for this test.
    pub fn in_force(text: &str) {
        let m = Managed::parse(text, Path::new("managed.toml")).unwrap();
        NOW.set(Arc::new(m));
    }

    fn settings(name: &str, text: &str) -> PathBuf {
        let file = std::env::temp_dir().join(format!("whisp-managed-{name}-{}.toml", std::process::id()));
        std::fs::write(&file, text).unwrap();
        file
    }

    #[test]
    fn what_the_company_set_wins_and_the_rest_stays_yours() {
        in_force("[agent]\nenabled = false\nconfirm = \"all\"\n[dictation]\nwords = [\"Acme\"]\n");
        let mine = settings("wins", "[agent]\nenabled = true\nconfirm = \"never\"\nspeak = false\n[dictation]\nwords = [\"mine\"]\n[dictation.replacements]\n\"cube control\" = \"kubectl\"\n");
        let cfg = Config::load(Some(&mine)).unwrap();
        assert!(!cfg.agent.enabled);
        assert_eq!(cfg.agent.confirm, "all");
        assert_eq!(cfg.dictation.words, ["Acme"], "a list is replaced, not added to");
        assert!(!cfg.agent.speak);
        assert_eq!(cfg.dictation.replacements["cube control"], "kubectl");
        assert_eq!(cfg.dictation.background_db, Config::default().dictation.background_db);
        let _ = std::fs::remove_file(mine);
    }

    #[test]
    fn it_holds_without_a_file_of_your_own() {
        in_force("[logs]\nwords = false\n[update]\nauto = \"off\"\n");
        let cfg = Config::load(Some(Path::new("/nowhere/whisp/config.toml"))).unwrap();
        assert_eq!(cfg.update.auto, "off");
    }

    #[test]
    fn a_setting_of_the_company_is_not_changed_here() {
        in_force("[agent]\nconfirm = \"all\"\n");
        let mine = settings("refused", "[agent]\nconfirm = \"never\"\n");
        let e = config::save_setting(Some(&mine), "agent", "confirm", "never").unwrap_err();
        assert!(e.is::<Refused>() && e.to_string().contains("agent.confirm"), "{e}");
        assert!(config::remove_setting(Some(&mine), "agent", "confirm").is_err());
        config::save_setting(Some(&mine), "agent", "voice", "Rishi").unwrap();
        // Nor by a change that is only in force until whisp stops.
        let mut cfg = Config::load(Some(&mine)).unwrap();
        cfg.agent.confirm = "never".into();
        assert_eq!(now().apply(cfg).unwrap().agent.confirm, "all");
        let _ = std::fs::remove_file(mine);
    }

    #[test]
    fn an_agent_the_company_switched_off_does_not_start() {
        let off = Config::default();
        assert!(agent_allowed(&off).is_ok(), "off by your own choice: `whisp ask` still works");
        in_force("[agent]\nenabled = false\n");
        assert!(agent_allowed(&off).is_err());
    }

    #[test]
    fn settings_that_do_not_read_are_an_error() {
        let read = |text: &str| Managed::parse(text, Path::new("/etc/whisp/managed.toml"));
        for bad in ["[agent", "[agent]\nenabled = \"no\"\n", "enabled = false\n"] {
            let e = format!("{:#}", read(bad).unwrap_err());
            assert!(e.contains("/etc/whisp/managed.toml"), "{e}");
        }
        assert_eq!(read("").unwrap().names(), Vec::<String>::new());
    }

    #[test]
    fn names_whisp_does_not_have_are_pointed_out() {
        let m = Managed::parse("[agent]\nenable = false\nenabled = false\n[pries]\nx = 1\n[prices.\"claude-x\"]\ninput = 1.0\noutput = 2.0\n", Path::new("m")).unwrap();
        assert_eq!(m.unknown(), ["agent.enable", "pries.x"]);
        let m = Managed::parse("[agent]\nconfirm = \"ask\"\nbrain = \"bedrock\"\n", Path::new("m")).unwrap();
        assert!(slips(&m).len() == 1 && slips(&m)[0].contains("agent.confirm = \"ask\""), "{:?}", slips(&m));
    }

    #[test]
    fn the_example_for_companies_holds_only_settings_whisp_has() {
        let page = include_str!("../docs/companies.md");
        let strict = page.split("```toml\n").nth(1).unwrap().split("```").next().unwrap();
        // Also the lines that are there to be switched on.
        let all: String = strict.lines().map(|l| if l.contains(" = ") { l.trim_start_matches("# ") } else { l }).map(|l| format!("{l}\n")).collect();
        let m = Managed::parse(&all, Path::new("m")).unwrap();
        assert!(m.names().iter().any(|n| n == "agent.early_start") && m.names().iter().any(|n| n == "usage.share"), "{all}");
        assert!(m.unknown().is_empty() && slips(&m).is_empty(), "{:?} {:?}", m.unknown(), slips(&m));
    }

    #[test]
    fn the_file_is_read_when_it_is_there() {
        let file = settings("there", "[agent]\nenabled = false\n");
        let m = Managed::read(&file, None).unwrap();
        assert_eq!((m.names(), &m.from), (vec!["agent.enabled".to_owned()], &vec![file.clone()]));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(Managed::read(&file, Some(&file)).unwrap(), Managed::default());
        assert!(Managed::read(file.parent().unwrap(), None).is_err(), "there, but it can't be read");
        // Of two, the later one wins, setting by setting.
        let mut both = Managed::parse("[agent]\nconfirm = \"all\"\nspeak = false\n", Path::new("a")).unwrap();
        both.add(Managed::parse("[agent]\nconfirm = \"risky\"\n", Path::new("b")).unwrap());
        let cfg = both.apply(Config::default()).unwrap();
        assert!(cfg.agent.confirm == "risky" && !cfg.agent.speak);
    }

    #[test]
    fn a_profile_says_the_same_as_the_file() {
        let file = Managed::parse("[agent]\nenabled = false\nfollow_up_seconds = 4\n[meeting]\napps = [\"us.zoom\"]\n", Path::new("m")).unwrap();
        let profile = Managed::from_json(br#"{"agent":{"enabled":false,"follow_up_seconds":4},"meeting":{"apps":["us.zoom"]}}"#, Path::new("m")).unwrap();
        assert_eq!(profile, file);
        assert_eq!(profile.apply(Config::default()).unwrap().agent.follow_up_seconds, 4.0);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_you_could_change_yourself_is_pointed_out() {
        let mine = settings("mine", "[agent]\nenabled = false\n");
        assert!(others_can_write(&mine));
        assert!(!others_can_write(Path::new("/etc/passwd")));
        let _ = std::fs::remove_file(mine);
    }
}
