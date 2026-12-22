//! `whisp probe-teams` and `whisp probe-app`: dump what a call app's window exposes to
//! Accessibility, so we can find where live captions, the participant list and the "speaking"
//! highlight live. Everything is written to a local file; nothing is sent anywhere.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use accessibility_sys::{
    AXUIElementCopyAttributeValue, AXUIElementCreateApplication, AXUIElementGetTypeID,
    AXUIElementRef, AXUIElementSetAttributeValue, AXUIElementSetMessagingTimeout,
};
use anyhow::{bail, Context, Result};
use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFGetTypeID, CFRelease, CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::string::{CFString, CFStringRef};
use serde_json::json;

const MAX_NODES: usize = 25_000;
const MAX_DEPTH: usize = 60;
const TEXT_ATTRS: &[&str] = &[
    "AXRole",
    "AXSubrole",
    "AXRoleDescription",
    "AXTitle",
    "AXDescription",
    "AXValue",
    "AXHelp",
    "AXIdentifier",
    "AXDOMIdentifier",
];
/// Words worth flagging in the summary: where speaker names are likely to show up.
const HINTS: &[&str] = &["caption", "speaking", "is talking", "muted", "unmuted", "participant", "people", "roster", "transcript"];

pub(super) struct Element(pub(super) AXUIElementRef);

impl Drop for Element {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0 as CFTypeRef) };
    }
}

pub(super) fn copy_attr(el: AXUIElementRef, name: &str) -> Option<CFType> {
    let key = CFString::new(name);
    let mut value: CFTypeRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(el, key.as_concrete_TypeRef(), &mut value) };
    if err != 0 || value.is_null() {
        return None;
    }
    Some(unsafe { CFType::wrap_under_create_rule(value) })
}

pub(super) fn as_text(value: &CFType) -> Option<String> {
    if value.instance_of::<CFString>() {
        let s = unsafe { CFString::wrap_under_get_rule(value.as_CFTypeRef() as CFStringRef) };
        return Some(s.to_string());
    }
    if value.instance_of::<CFBoolean>() {
        let b = unsafe { CFBoolean::wrap_under_get_rule(value.as_CFTypeRef() as _) };
        return Some(bool::from(b).to_string());
    }
    None
}

pub(super) fn children(el: AXUIElementRef) -> Vec<Element> {
    elements(el, "AXChildren")
}

/// The elements an attribute holds (children, windows).
pub(super) fn elements(el: AXUIElementRef, attr: &str) -> Vec<Element> {
    let Some(value) = copy_attr(el, attr) else { return Vec::new() };
    if !value.instance_of::<CFArray>() {
        return Vec::new();
    }
    let array: CFArray<*const c_void> =
        unsafe { CFArray::wrap_under_get_rule(value.as_CFTypeRef() as CFArrayRef) };
    let ax_type = unsafe { AXUIElementGetTypeID() };
    array
        .iter()
        .filter_map(|item| {
            let ptr = *item;
            if ptr.is_null() || unsafe { CFGetTypeID(ptr) } != ax_type {
                return None;
            }
            unsafe { core_foundation::base::CFRetain(ptr) };
            Some(Element(ptr as AXUIElementRef))
        })
        .collect()
}

pub(super) fn teams_pids() -> Vec<i32> {
    pids_named(&["MSTeams", "Microsoft Teams"])
}

/// Running processes whose executable has one of these names.
pub(super) fn pids_named(names: &[&str]) -> Vec<i32> {
    let out = std::process::Command::new("ps").args(["-axo", "pid=,comm="]).output();
    let Ok(out) = out else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let l = l.trim();
            let (pid, comm) = l.split_once(' ')?;
            let name = comm.rsplit('/').next().unwrap_or(comm);
            names.contains(&name).then(|| pid.trim().parse().ok()).flatten()
        })
        .collect()
}

/// The processes of the app bundle called `name` (`zoom.us`, `Slack`), its helpers left out.
fn app_pids(name: &str) -> Vec<i32> {
    let out = std::process::Command::new("ps").args(["-axo", "pid=,comm="]).output();
    let Ok(out) = out else { return Vec::new() };
    crate::mask::app_pids(&String::from_utf8_lossy(&out.stdout), name)
}

/// Asks a Chromium/WebKit-based app to build its accessibility tree, which it otherwise does
/// only when VoiceOver is running.
pub(super) fn enable_tree(app: AXUIElementRef) {
    for attr in ["AXManualAccessibility", "AXEnhancedUserInterface"] {
        let key = CFString::new(attr);
        unsafe {
            AXUIElementSetAttributeValue(app, key.as_concrete_TypeRef(), CFBoolean::true_value().as_CFTypeRef());
        }
    }
}

struct Walk<'a> {
    out: &'a mut std::fs::File,
    nodes: usize,
    roles: BTreeMap<String, usize>,
    hits: Vec<String>,
    /// Names and words are replaced by their shape.
    mask: bool,
}

impl Walk<'_> {
    fn visit(&mut self, el: AXUIElementRef, depth: usize, path: &str, snapshot: usize) -> Result<()> {
        if self.nodes >= MAX_NODES || depth > MAX_DEPTH {
            return Ok(());
        }
        self.nodes += 1;
        let mut record = serde_json::Map::new();
        record.insert("snapshot".into(), json!(snapshot));
        record.insert("depth".into(), json!(depth));
        record.insert("path".into(), json!(path));
        for attr in TEXT_ATTRS {
            if let Some(text) = copy_attr(el, attr).as_ref().and_then(as_text) {
                if !text.is_empty() {
                    let mut short: String = text.chars().take(300).collect();
                    if self.mask {
                        short = match *attr {
                            "AXRole" | "AXSubrole" | "AXRoleDescription" => short,
                            "AXIdentifier" | "AXDOMIdentifier" => crate::mask::id(&short),
                            _ => crate::mask::text(&short),
                        };
                    }
                    let lower = short.to_lowercase();
                    if HINTS.iter().any(|h| lower.contains(h)) {
                        self.hits.push(format!("{path} {attr}={short}"));
                    }
                    record.insert(attr.trim_start_matches("AX").to_string(), json!(short));
                }
            }
        }
        let role = record.get("Role").and_then(|r| r.as_str()).unwrap_or("?").to_string();
        *self.roles.entry(role).or_default() += 1;
        writeln!(self.out, "{}", serde_json::Value::Object(record))?;
        for (i, child) in children(el).into_iter().enumerate() {
            self.visit(child.0, depth + 1, &format!("{path}/{i}"), snapshot)?;
        }
        Ok(())
    }
}

/// Dumps the Teams window tree to a JSONL file, once, or every 3 seconds for `seconds`.
pub fn probe_teams(out_dir: &Path, seconds: u64) -> Result<PathBuf> {
    probe(out_dir, seconds, "teams", "Microsoft Teams", teams_pids, false)
}

/// The same for any app, by the name of its bundle. With `mask`, no name or sentence is written.
pub fn probe_app(out_dir: &Path, seconds: u64, name: &str, mask: bool) -> Result<PathBuf> {
    let file: String = name.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    probe(out_dir, seconds, &file, name, || app_pids(name), mask)
}

fn probe(out_dir: &Path, seconds: u64, file: &str, app: &str, find: impl Fn() -> Vec<i32>, mask: bool) -> Result<PathBuf> {
    if !super::accessibility_trusted(true) {
        bail!(
            "Accessibility permission is needed to read the {app} window. Allow your terminal app \
             under System Settings → Privacy & Security → Accessibility, then run this again."
        );
    }
    let pids = find();
    if pids.is_empty() {
        bail!("{app} is not running");
    }
    std::fs::create_dir_all(out_dir)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let path = out_dir.join(format!("probe-{file}-{stamp}.jsonl"));
    let mut file = std::fs::File::create(&path).with_context(|| format!("creating {}", path.display()))?;

    let apps: Vec<Element> = pids.iter().map(|pid| Element(unsafe { AXUIElementCreateApplication(*pid) })).collect();
    for app in &apps {
        unsafe { AXUIElementSetMessagingTimeout(app.0, 2.0) };
        enable_tree(app.0);
    }
    // Chromium builds the tree asynchronously after the request.
    std::thread::sleep(Duration::from_millis(1500));

    let started = Instant::now();
    let mut snapshot = 0;
    loop {
        let mut walk = Walk { out: &mut file, nodes: 0, roles: BTreeMap::new(), hits: Vec::new(), mask };
        for (i, app) in apps.iter().enumerate() {
            walk.visit(app.0, 0, &format!("pid{}", pids[i]), snapshot)?;
        }
        println!("snapshot {snapshot}: {} elements", walk.nodes);
        if snapshot == 0 {
            let top: Vec<String> = walk.roles.iter().map(|(r, n)| format!("{r} {n}")).collect();
            println!("  roles: {}", top.join(", "));
        }
        for hit in walk.hits.iter().take(40) {
            println!("  ▸ {hit}");
        }
        snapshot += 1;
        if started.elapsed().as_secs() >= seconds {
            break;
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    Ok(path)
}
