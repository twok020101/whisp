//! Places on disk, for the rules in `policy.rs`: where a path leads, which places hold keys, and
//! which decide what runs on this Mac.
//!
//! A Mac's disk takes `.AWS` for `.aws`, so everything here compares without regard to case.

use std::path::{Component, Path, PathBuf};

/// Places that hold credentials: never read, copied, or changed. In lower case.
const SECRET_PATHS: &[&str] = &[
    "/.aws", "/.ssh", "/.gnupg", "/.netrc", "/.docker/config.json", "/.kube/config", "/.config/gh/hosts", "/.npmrc", "/.pypirc", "/library/keychains", "login.keychain",
    "/.claude/.credentials", "/.claude.json", "/.codex/auth", "/.config/gcloud", "/.azure", "/library/cookies", "/cookies.sqlite", "login data", "/.password-store",
    "id_rsa", "id_ed25519", "id_ecdsa", "id_dsa", "/.git-credentials", "/.config/git/credentials", "/.config/op", "/.vault-token", "/.cargo/credentials", "/.m2/settings.xml", "/.gem/credentials",
    "/.terraform.d/credentials", "/.pgpass", "/.my.cnf", "/.config/rclone", "/.config/hub", "/.config/doctl", "/.databrickscfg", "/.snowsql", "/.boto", "/.s3cfg", "/.oci",
    "/key4.db", "/logins.json", "/default/cookies", "/network/cookies", "/library/containers/com.apple.safari/data/library/cookies", "/library/passwords",
];

/// `~/…`, `file://…` and a path relative to `cwd`, as an absolute one without `..`. `None` when it
/// can't be told where it leads.
pub fn place(text: &str, home: &Path, cwd: Option<&Path>) -> Option<PathBuf> {
    let from_url = text.get(..7).filter(|s| s.eq_ignore_ascii_case("file://")).map(|_| percent(text[7..].strip_prefix("localhost").unwrap_or(&text[7..])));
    let text = from_url.as_deref().unwrap_or(text);
    let path = match text.strip_prefix('~') {
        Some("") => home.to_owned(),
        Some(rest) => home.join(rest.strip_prefix('/')?.trim_start_matches('/')),
        None if text.starts_with('/') => PathBuf::from(text),
        None => cwd?.join(text),
    };
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    // The same folder by its other names.
    if let Ok(rest) = out.strip_prefix("/System/Volumes/Data") {
        out = Path::new("/").join(rest);
    }
    for tmp in ["/private/tmp", "/private/var/tmp", "/private/var/folders", "/var/tmp", "/var/folders"] {
        if let Ok(rest) = out.strip_prefix(tmp) {
            return Some(if rest.as_os_str().is_empty() { "/tmp".into() } else { Path::new("/tmp").join(rest) });
        }
    }
    if let Ok(rest) = out.strip_prefix("/private") {
        out = Path::new("/").join(rest);
    }
    Some(out)
}

pub(super) fn percent(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&b, after)) = rest.split_first() {
        let hex = (b == b'%').then(|| after.get(..2)).flatten().and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        bytes.push(hex.unwrap_or(b));
        rest = if hex.is_some() { &after[2..] } else { after };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn lower(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_lowercase())
}

/// In a temporary folder, or in one of the folders whisp may write in.
pub fn inside(p: &Path, roots: &[PathBuf], home: &Path) -> bool {
    let p = lower(p);
    p.starts_with("/tmp") || roots.iter().filter_map(|r| place(&r.to_string_lossy(), home, None)).any(|r| p.starts_with(lower(&r)))
}

/// Where files land that came from somewhere else.
pub fn loose(p: &Path, home: &Path) -> bool {
    let p = lower(p);
    p.starts_with("/tmp") || p.starts_with("/volumes") || p.starts_with(lower(&home.join("Downloads")))
}

/// Why changing this place changes what runs on this Mac or how; `None` for an ordinary place.
pub fn startup(p: &Path, home: &Path) -> Option<&'static str> {
    let p = lower(p);
    let text = p.to_string_lossy();
    if text.contains(".git/hooks") || text.ends_with(".git/config") || text.ends_with(".envrc") {
        return Some("which can start programs");
    }
    if !p.is_absolute() {
        const RUN_AT_START: &[&str] = &[".zshrc", ".zshenv", ".zprofile", ".zlogin", ".bashrc", ".bash_profile", ".profile", ".gitconfig"];
        return RUN_AT_START.iter().any(|n| text == *n).then_some("which runs in every new terminal");
    }
    if let Ok(rest) = p.strip_prefix(lower(home)) {
        let mut parts = rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned());
        let first = parts.next().unwrap_or_default();
        if first.starts_with('.') && !matches!(first.as_str(), ".cache" | ".trash") {
            return Some("a hidden settings file of your account");
        }
        let second = parts.next().unwrap_or_default();
        return (first == "library" && !matches!(second.as_str(), "cloudstorage" | "mobile documents" | "caches" | "logs" | "developer")).then_some("where apps keep their settings");
    }
    ["/applications", "/etc", "/usr", "/opt", "/library", "/system", "/bin", "/sbin", "/var"].iter().any(|d| p.starts_with(d)).then_some("which belongs to the system")
}

/// Does a path (in lower case) lead to credentials?
pub fn secret_touch(lower: &str) -> Option<String> {
    SECRET_PATHS.iter().find(|p| lower.contains(*p)).map(|p| off_limits(p))
}

fn off_limits(secret: &str) -> String {
    format!("credentials are off limits ({})", secret.trim_start_matches('/'))
}

/// whisp's own folders, in a path in lower case.
pub fn own_files(lower: &str) -> Option<String> {
    (lower.contains("/.config/whisp") || lower.contains("application support/whisp")).then(|| "whisp's own settings and memory are changed through whisp, not by the agent".into())
}

/// A path with `*`, `?` or `[…]` in it that could lead to credentials. A hidden name is only
/// found by a pattern that starts with a dot, and a `*` alone names nothing.
pub fn secret_glob(lower: &str) -> Option<String> {
    let parts: Vec<&str> = lower.split('/').filter(|p| !p.is_empty()).collect();
    SECRET_PATHS
        .iter()
        .find(|secret| {
            let names: Vec<&str> = secret.trim_start_matches('/').split('/').collect();
            parts.windows(names.len()).any(|w| w.iter().zip(&names).enumerate().all(|(i, (glob, name))| !glob.trim_matches('*').is_empty() && fits(glob, name, i + 1 == names.len())))
        })
        .map(|s| off_limits(s))
}

/// Files that often hold keys, though not only.
pub fn hidden_away(text: &str) -> bool {
    let name = text.rsplit(['/', '=', '@', ':']).next().unwrap_or("").to_lowercase();
    if name.ends_with(".example") || name.ends_with(".sample") || name.ends_with(".template") || name.ends_with(".dist") {
        return false;
    }
    let keys = ["credentials.json", "secrets.json", "secrets.yml", "secrets.yaml", "secrets.toml", "terraform.tfstate"];
    [".env", ".zsh_history", ".bash_history", ".psql_history", ".python_history", ".mysql_history", ".node_repl_history"].iter().any(|n| fits(&name, n, false))
        || name.starts_with(".env.")
        || keys.contains(&name.as_str())
        || [".pem", ".p12", ".pfx", ".kdbx", ".keystore", ".jks"].iter().any(|e| name.ends_with(e))
}

/// Could the shell pattern `glob` find `name` (or, with `more`, a name that starts with it)?
fn fits(glob: &str, name: &str, more: bool) -> bool {
    if name.starts_with('.') && !glob.starts_with(['.', '[', '(']) {
        return false;
    }
    // `*.pdf` is not after `id_rsa….pdf`.
    let more = more && !glob.starts_with('*');
    let glob = pattern(glob);
    let mut name: Vec<Bit> = name.chars().map(Bit::One).collect();
    if more {
        name.push(Bit::Many);
    }
    // meets[i][j]: some text fits both glob[i..] and name[j..].
    let mut meets = vec![vec![false; name.len() + 1]; glob.len() + 1];
    for i in (0..=glob.len()).rev() {
        for j in (0..=name.len()).rev() {
            meets[i][j] = match (glob.get(i), name.get(j)) {
                (None, None) => true,
                (Some(Bit::Many), b) => meets[i + 1][j] || (b.is_some() && meets[i][j + 1]),
                (a, Some(Bit::Many)) => meets[i][j + 1] || (a.is_some() && meets[i + 1][j]),
                (Some(Bit::One(a)), Some(Bit::One(b))) => a == b && meets[i + 1][j + 1],
                (Some(_), Some(_)) => meets[i + 1][j + 1],
                _ => false,
            };
        }
    }
    meets[0][0]
}

#[derive(Clone, Copy, PartialEq)]
enum Bit {
    One(char),
    Any,
    Many,
}

fn pattern(glob: &str) -> Vec<Bit> {
    let mut out = Vec::new();
    let mut chars = glob.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '*' => Bit::Many,
            '?' => Bit::Any,
            '[' if chars.as_str().contains(']') => {
                chars.by_ref().skip(1).find(|c| *c == ']');
                Bit::Any
            }
            // zsh's groups: whatever they hold.
            '(' if chars.as_str().contains(')') => {
                chars.by_ref().find(|c| *c == ')');
                Bit::Many
            }
            c => Bit::One(c),
        });
    }
    out
}

/// `a{b,c}` as `ab` and `ac`; a list too long to write out, or `{a..z}`, becomes `*`.
pub fn braces(text: &str) -> Vec<String> {
    let mut done = Vec::new();
    let mut open = vec![text.to_owned()];
    while let Some(t) = open.pop() {
        // The innermost pair first.
        let Some(end) = t.find('}') else {
            done.push(t);
            continue;
        };
        let Some(start) = t[..end].rfind('{') else {
            // A lone `}` is only itself.
            done.push(t.replace('}', "?"));
            continue;
        };
        let (before, inner, after) = (&t[..start], &t[start + 1..end], &t[end + 1..]);
        if inner.contains(',') && done.len() + open.len() < 64 {
            open.extend(inner.split(',').map(|part| format!("{before}{part}{after}")));
        } else {
            open.push(format!("{before}*{after}"));
        }
    }
    done.sort();
    done.dedup();
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Option<String> {
        place(text, Path::new("/Users/me"), Some(Path::new("/Users/me/Projects"))).map(|p| p.to_string_lossy().into_owned())
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn a_path_leads_where_the_mac_takes_it() {
        for (text, to) in [
            ("~", "/Users/me"),
            ("~//.aws/./x/..", "/Users/me/.aws"),
            ("a/../../b", "/Users/me/b"),
            ("/System/Volumes/Data/Users/me/.ssh", "/Users/me/.ssh"),
            ("/private/tmp/a", "/tmp/a"),
            ("/private/etc/hosts", "/etc/hosts"),
            ("/var/folders/ab/T/x", "/tmp/ab/T/x"),
            ("FILE:///Users/me/%2Eaws", "/Users/me/.aws"),
            ("/../../etc", "/etc"),
        ] {
            assert_eq!(at(text).as_deref(), Some(to), "{text}");
        }
        assert_eq!(at("~root/x"), None);
        assert_eq!(place("x", Path::new("/Users/me"), None), None);
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn places_that_matter_are_known() {
        let home = Path::new("/Users/me");
        for p in ["/Users/me/.zshrc", "/Users/me/Library/LaunchAgents/a.plist", "/users/ME/library/Preferences/x", "/etc/hosts", "/Applications/A.app", "/Users/me/Projects/a/.git/hooks/pre-commit", ".zshrc", "a/.git/config"] {
            assert!(startup(Path::new(p), home).is_some(), "{p}");
        }
        for p in ["/Users/me/Projects/a/.env.local", "/Users/me/Library/CloudStorage/OneDrive/x", "/Users/me/.cache/x", "/tmp/x", "/Users/me/Documents/a.txt", "notes.txt"] {
            assert!(startup(Path::new(p), home).is_none(), "{p}");
        }
        assert!(inside(Path::new("/users/me/projects/a"), &["~/Projects".into()], home) && !inside(Path::new("/Users/me/Projects2"), &["~/Projects".into()], home));
        assert!(loose(Path::new("/Users/me/downloads/a"), home) && !loose(Path::new("/Users/me/Documents"), home));
    }

    #[test]
    fn patterns_that_could_find_keys_are_told_from_the_rest() {
        for g in ["/users/me/.a*/credentials", "/users/me/.*", "/users/me/.??s/x", "/users/me/.[a-b]ws", "/users/me/library/key*", "/users/me/.config/gh/h*", "/users/me/.s*/id_*", "/users/me/.docker/c*", "/users/me/.netr?", "/x/*_rsa"] {
            assert!(secret_glob(g).is_some(), "{g}");
        }
        for g in ["/users/me/projects/*", "/users/me/*/readme.md", "/users/me/.config/fish/*", "/users/me/documents/*.pdf", "/users/me/.z*", "/users/me/projects/.gitig*", "/users/me/library/*"] {
            assert!(secret_glob(g).is_none(), "{g}");
        }
        assert_eq!(braces("~/.{aws,ssh}/x").len(), 2);
        assert_eq!(braces("~/{.a{ws,x},b}"), ["~/.aws", "~/.ax", "~/b"]);
        assert_eq!(braces("a{1..3}b"), ["a*b"]);
        assert!(braces("}{").len() == 1 && braces("{{{{,,,,}{,,,,}{,,,,}{,,,,}").len() < 400);
    }

    #[test]
    fn files_that_often_hold_keys() {
        for f in [".env", "app/.env.production", ".env*", ".e??", "@.env", "~/.zsh_history", "server.pem", "credentials.json"] {
            assert!(hidden_away(f), "{f}");
        }
        for f in [".env.example", "env", "*", "*.ts", ".envrc.md", "README.md", ".eslintrc"] {
            assert!(!hidden_away(f), "{f}");
        }
    }
}
