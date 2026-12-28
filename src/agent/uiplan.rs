//! Driving apps through Accessibility, as text and by name, never by pixel.
//!
//! The model does not look at screenshots and click coordinates. It reads a window as a short
//! text tree ("button "Connect"", "text field "Search"") and sends back a plan: a list of steps
//! such as press this, type that, wait for the thing that appears next. whisp runs the whole
//! plan in one go, waiting for each element to show up, so one request to the model can carry
//! a whole errand and nothing waits on a round trip between clicks.

use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};

use super::policy::{runs_commands, Policy, Verdict};

/// One element of an app's window, menu bar or status-bar item.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Node {
    /// Index into the snapshot it came from.
    pub id: usize,
    pub depth: usize,
    /// Accessibility role without the "AX": "Button", "TextField", "MenuItem"…
    pub role: String,
    /// Its title, or its description when it has no title (icon buttons).
    pub title: String,
    pub value: String,
    /// The app's own identifier for it, when it has one.
    pub ident: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// The app's windows.
    #[default]
    Window,
    /// Its menus (File, Edit…).
    Menubar,
    /// Its icon at the right of the menu bar (VPN clients, sync tools).
    Status,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Press,
    Focus,
    Set(String),
    /// A real mouse click at its centre, for elements that ignore Press.
    Click,
    /// The scroll wheel turned over it by this many lines (down is positive): more of a list
    /// comes into view without anything being selected or opened.
    Scroll(i32),
}

/// What whisp needs from the screen. The Mac implements it with Accessibility; tests fake it.
pub trait Screen: Send + Sync {
    /// The app in front.
    fn frontmost(&self) -> Result<String>;
    /// Brings an app to the front, starting it when it is not running.
    fn activate(&self, app: &str) -> Result<()>;
    /// The elements of an app, top to bottom. `perform` refers to the latest snapshot.
    fn snapshot(&self, app: &str, scope: Scope) -> Result<Vec<Node>>;
    fn perform(&self, app: &str, id: usize, act: &Act) -> Result<()>;
    /// A key combination ("cmd+n", "return") sent to the app in front.
    fn keys(&self, combo: &str) -> Result<()>;
    /// Text typed at the caret of the app in front.
    fn type_text(&self, text: &str) -> Result<()>;
    /// The keys the user has for one of the system's own shortcuts, by the system's number for
    /// it. `None` when it has no such shortcut.
    fn own_keys(&self, _id: i32) -> Option<OwnKeys> {
        None
    }
    /// Presses such keys. They go to the system, whatever app is in front.
    fn press_own(&self, _keys: OwnKeys) -> Result<()> {
        bail!("the system's own shortcuts need macOS")
    }
    /// Changes how bright each screen is (0 to 1) and says what it is now. Empty: no screen here
    /// lets itself be changed.
    fn change_brightness(&self, _change: &dyn Fn(f32) -> f32) -> Result<Vec<f32>> {
        Ok(Vec::new())
    }
}

/// The keys of a shortcut of the system itself: the key's code, the modifiers that belong to it,
/// and whether the user has it switched on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct OwnKeys {
    pub code: u16,
    pub flags: u64,
    pub on: bool,
}

/// How a step names its element. Every given field must fit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Find {
    pub role: String,
    /// The whole title (case does not matter).
    pub title: String,
    /// Words anywhere in its title, value or identifier.
    pub contains: String,
    pub id: String,
    /// Which match when several fit (0 is the first).
    pub index: usize,
}

impl Find {
    pub fn is_empty(&self) -> bool {
        self.role.is_empty() && self.title.is_empty() && self.contains.is_empty() && self.id.is_empty()
    }

    pub fn fits(&self, n: &Node) -> bool {
        let low = |s: &str| s.trim().to_lowercase();
        if !self.role.is_empty() && !role_fits(&self.role, &n.role) {
            return false;
        }
        if !self.title.is_empty() && low(&n.title) != low(&self.title) {
            return false;
        }
        if !self.id.is_empty() && low(&n.ident) != low(&self.id) {
            return false;
        }
        if !self.contains.is_empty() {
            let want = low(&self.contains);
            if ![&n.title, &n.value, &n.ident].iter().any(|f| f.to_lowercase().contains(&want)) {
                return false;
            }
        }
        true
    }

    pub fn first<'a>(&self, nodes: &'a [Node]) -> Option<&'a Node> {
        nodes.iter().filter(|n| self.fits(n)).nth(self.index)
    }

    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if !self.role.is_empty() {
            parts.push(self.role.clone());
        }
        if !self.title.is_empty() {
            parts.push(format!("\"{}\"", self.title));
        }
        if !self.contains.is_empty() {
            parts.push(format!("containing \"{}\"", self.contains));
        }
        if !self.id.is_empty() {
            parts.push(format!("#{}", self.id));
        }
        if self.index > 0 {
            parts.push(format!("(match {})", self.index + 1));
        }
        if parts.is_empty() {
            "anything".into()
        } else {
            parts.join(" ")
        }
    }
}

/// "button" fits "Button" and "PopUpButton"; "text" fits "TextField" and "TextArea".
fn role_fits(want: &str, have: &str) -> bool {
    let want = want.trim().trim_start_matches("AX").to_lowercase().replace([' ', '_', '-'], "");
    let have = have.to_lowercase();
    match want.as_str() {
        "text" | "input" | "field" | "textbox" => have.contains("textfield") || have.contains("textarea") || have.contains("combobox") || have.contains("searchfield"),
        "link" => have == "link",
        "tab" => have == "tab" || have == "radiobutton",
        _ => have.contains(&want),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Step {
    /// activate, press, click, focus, set, type, keys, wait, wait_gone, menu, read.
    #[serde(rename = "do")]
    pub action: String,
    #[serde(default)]
    pub find: Find,
    /// Text for set/type, the combination for keys, "File > New Note" for menu.
    #[serde(default)]
    pub value: String,
    #[serde(default, rename = "in")]
    pub scope: Scope,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

const DEFAULT_WAIT: Duration = Duration::from_millis(3_000);
const POLL: Duration = Duration::from_millis(60);

/// What came of a plan: a line per step, and whether it got to the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub done: bool,
    pub text: String,
}

/// Asked before a step the policy wants confirmed. Returns true to go ahead.
pub type Confirm<'a> = &'a dyn Fn(&str) -> bool;

/// Runs the steps in order against one app. Stops at the first that fails and says what was on
/// screen instead, so the model can correct the plan in one go.
pub fn run(screen: &dyn Screen, policy: &Policy, app: &str, steps: &[Step], confirm: Confirm, cancel: &AtomicBool) -> Report {
    let mut lines = Vec::new();
    // The control this plan last pressed, focused or typed into: where its keys go.
    let mut field: Option<Node> = None;
    // The terminal or editor the user just said yes to typing in: the Return that follows there
    // is the same question.
    let mut agreed: Option<String> = None;
    for (i, step) in steps.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            lines.push(format!("{}. stopped by the user", i + 1));
            return Report { done: false, text: lines.join("\n") };
        }
        match run_step(screen, policy, app, step, confirm, cancel, &mut field, &mut agreed) {
            Ok(said) => lines.push(format!("{}. {} — {said}", i + 1, step.action)),
            Err(e) => {
                lines.push(format!("{}. {} — FAILED: {e:#}", i + 1, step.action));
                if steps.len() > i + 1 {
                    lines.push(format!("(steps {}–{} were not run)", i + 2, steps.len()));
                }
                return Report { done: false, text: lines.join("\n") };
            }
        }
    }
    Report { done: true, text: lines.join("\n") }
}

fn wait_for(screen: &dyn Screen, app: &str, step: &Step, cancel: &AtomicBool, gone: bool) -> Result<Option<Node>> {
    let timeout = step.timeout_ms.map(Duration::from_millis).unwrap_or(DEFAULT_WAIT).min(Duration::from_secs(120));
    let started = Instant::now();
    let mut last: Vec<Node> = Vec::new();
    let mut last_err;
    loop {
        match screen.snapshot(app, step.scope) {
            Ok(nodes) => {
                let hit = step.find.first(&nodes).cloned();
                match (gone, hit) {
                    (false, Some(n)) => return Ok(Some(n)),
                    (true, None) => return Ok(None),
                    _ => {}
                }
                last = nodes;
                last_err = None;
            }
            // The app may still be starting: keep trying until the time is up.
            Err(e) => last_err = Some(e),
        }
        if cancel.load(Ordering::Relaxed) {
            bail!("stopped by the user");
        }
        if started.elapsed() >= timeout {
            if let Some(e) = last_err {
                return Err(e);
            }
            if gone {
                bail!("{} was still there after {} ms", step.find.describe(), timeout.as_millis());
            }
            bail!(
                "no {} in {app} after {} ms. What is there:\n{}",
                step.find.describe(),
                timeout.as_millis(),
                render(&last, &Find::default(), 60)
            );
        }
        std::thread::sleep(POLL);
    }
}

fn run_step(screen: &dyn Screen, policy: &Policy, app: &str, step: &Step, confirm: Confirm, cancel: &AtomicBool, field: &mut Option<Node>, agreed: &mut Option<String>) -> Result<String> {
    let action = step.action.trim().to_lowercase();
    let settle = |verdict: Verdict| -> Result<()> {
        match verdict {
            Verdict::Allow => Ok(()),
            Verdict::Deny(why) => bail!("not allowed: {why}"),
            Verdict::Ask(what) => {
                if confirm(&what) {
                    Ok(())
                } else {
                    bail!("the user said no to: {what}")
                }
            }
        }
    };
    let guard = |role: &str, label: &str| settle(policy.ui_step(app, &action, role, label));
    // Typed text and keys go to the app in front, whatever the plan calls it: the stricter
    // answer of the two counts.
    let front = || screen.frontmost().unwrap_or_else(|_| app.to_owned());
    let typed = |front: &str, judge: &dyn Fn(&str) -> Verdict| -> Verdict {
        let named = judge(app);
        if front.eq_ignore_ascii_case(app) { named } else { stricter(named, judge(front)) }
    };
    let said_yes = std::mem::take(agreed);
    match action.as_str() {
        "activate" | "open" => {
            screen.activate(app)?;
            Ok(format!("{app} is in front"))
        }
        "press" | "click" | "focus" | "set" => {
            if step.find.is_empty() {
                bail!("{action} needs a `find`");
            }
            let node = wait_for(screen, app, step, cancel, false)?.ok_or_else(|| anyhow!("not found"))?;
            let verdict = policy.ui_step(app, &action, &node.role, &label(&node));
            settle(if action == "set" { stricter(policy.ui_text(app, &step.value), verdict) } else { verdict })?;
            let act = match action.as_str() {
                "press" => Act::Press,
                "click" => Act::Click,
                "focus" => Act::Focus,
                _ => Act::Set(step.value.clone()),
            };
            screen.perform(app, node.id, &act)?;
            let said = format!("{} {}", node.role, quoted(&label(&node)));
            *field = Some(node);
            Ok(said)
        }
        "type" => {
            // With a `find`, the element is focused first; without, the text goes to the caret.
            let node = match step.find.is_empty() {
                true => None,
                false => Some(wait_for(screen, app, step, cancel, false)?.ok_or_else(|| anyhow!("not found"))?),
            };
            let front = front();
            let mut verdict = typed(&front, &|a| policy.ui_text(a, &step.value));
            if let Some(n) = &node {
                verdict = stricter(verdict, policy.ui_step(app, &action, &n.role, &label(n)));
            }
            let asked = matches!(verdict, Verdict::Ask(_));
            settle(verdict)?;
            if let Some(node) = node {
                screen.perform(app, node.id, &Act::Focus)?;
                *field = Some(node);
                std::thread::sleep(Duration::from_millis(40));
            }
            screen.type_text(&step.value)?;
            *agreed = (asked && runs_commands(&front)).then_some(front);
            Ok(format!("typed {} characters", step.value.chars().count()))
        }
        "keys" | "key" => {
            let in_search = field.as_ref().is_some_and(|n| {
                let name = format!("{} {} {}", n.role, label(n), n.ident).to_lowercase();
                ["search", "find", "filter", "address", "url"].iter().any(|w| name.contains(w))
            });
            let enter = matches!(step.value.trim().to_lowercase().as_str(), "return" | "enter");
            let front = front();
            if !(enter && said_yes.as_ref() == Some(&front)) {
                settle(typed(&front, &|a| policy.ui_keys(a, &step.value, in_search)))?;
            }
            screen.keys(&step.value)?;
            Ok(step.value.clone())
        }
        "wait" => {
            if step.find.is_empty() {
                let ms = step.timeout_ms.unwrap_or(300).min(10_000);
                std::thread::sleep(Duration::from_millis(ms));
                return Ok(format!("{ms} ms"));
            }
            let node = wait_for(screen, app, step, cancel, false)?.ok_or_else(|| anyhow!("not found"))?;
            Ok(format!("{} {} is there", node.role, quoted(&label(&node))))
        }
        "wait_gone" => {
            wait_for(screen, app, step, cancel, true)?;
            Ok(format!("{} is gone", step.find.describe()))
        }
        "menu" => {
            let path: Vec<&str> = step.value.split('>').map(str::trim).filter(|s| !s.is_empty()).collect();
            if path.is_empty() {
                bail!("menu needs a path like \"File > New Note\"");
            }
            let nodes = screen.snapshot(app, Scope::Menubar)?;
            let node = menu_item(&nodes, &path).ok_or_else(|| {
                anyhow!("no menu item {} in {app}. Menus: {}", step.value, nodes.iter().filter(|n| n.role == "MenuBarItem").map(|n| n.title.clone()).collect::<Vec<_>>().join(", "))
            })?;
            guard(&node.role, &node.title)?;
            screen.perform(app, node.id, &Act::Press)?;
            Ok(step.value.clone())
        }
        "read" => {
            let nodes = screen.snapshot(app, step.scope)?;
            Ok(format!("\n{}", render(&nodes, &step.find, 120)))
        }
        other => bail!("unknown step \"{other}\" (use activate, press, click, focus, set, type, keys, wait, wait_gone, menu, read)"),
    }
}

fn stricter(a: Verdict, b: Verdict) -> Verdict {
    match (&a, &b) {
        (Verdict::Deny(_), _) => a,
        (_, Verdict::Deny(_)) => b,
        (Verdict::Ask(_), _) => a,
        _ => b,
    }
}

/// Follows "File > New Note" down the menu tree: each name must sit below the one before.
pub(super) fn menu_item<'a>(nodes: &'a [Node], path: &[&str]) -> Option<&'a Node> {
    let mut from = 0;
    let mut depth = 0;
    let mut found = None;
    for (level, name) in path.iter().enumerate() {
        let want = name.trim_end_matches(['…', '.']).to_lowercase();
        let mut hit = None;
        for n in &nodes[from..] {
            // Leaving the menu we are inside ends the search.
            if level > 0 && n.depth <= depth {
                break;
            }
            let have = n.title.trim_end_matches(['…', '.']).to_lowercase();
            if have == want && (n.role.contains("Menu")) {
                hit = Some(n);
                break;
            }
        }
        let n = hit?;
        from = n.id + 1;
        depth = n.depth;
        found = Some(n);
    }
    found
}

fn label(n: &Node) -> String {
    if !n.title.is_empty() {
        n.title.clone()
    } else if !n.ident.is_empty() {
        n.ident.clone()
    } else {
        n.value.chars().take(40).collect()
    }
}

fn quoted(s: &str) -> String {
    if s.is_empty() {
        String::new()
    } else {
        format!("\"{s}\"")
    }
}

const NOISE: &[&str] = &["Group", "Unknown", "SplitGroup", "ScrollArea", "LayoutArea", "LayoutItem", "Splitter", "ScrollBar", "ValueIndicator", "Grow", "Matte", "Ruler", "GenericElement"];

/// A window as text for the model: one line per element that says something, at most `max`.
pub fn render(nodes: &[Node], only: &Find, max: usize) -> String {
    let mut out = Vec::new();
    let mut skipped = 0;
    for n in nodes {
        if !only.is_empty() && !only.fits(n) {
            continue;
        }
        let silent = n.title.is_empty() && n.value.is_empty();
        if silent && (n.ident.is_empty() || NOISE.contains(&n.role.as_str())) {
            continue;
        }
        if out.len() >= max {
            skipped += 1;
            continue;
        }
        let mut line = format!("{}{}", " ".repeat(n.depth.min(8)), n.role);
        if !n.title.is_empty() {
            line.push_str(&format!(" \"{}\"", clip(&n.title, 80)));
        }
        if !n.value.is_empty() && n.value != n.title {
            line.push_str(&format!(" = {}", clip(&n.value, 100)));
        }
        if !n.ident.is_empty() {
            line.push_str(&format!(" #{}", clip(&n.ident, 40)));
        }
        // Some apps wrap one control in dozens of copies of itself (Outlook's search field).
        if out.last().is_some_and(|last: &String| last.trim_start() == line.trim_start()) {
            continue;
        }
        out.push(line);
    }
    if skipped > 0 {
        out.push(format!("… and {skipped} more (for what the window says, use what:\"read\"; for one control, narrow with `find`)"));
    }
    if out.is_empty() {
        "(nothing readable: the app may expose no accessibility text here)".into()
    } else {
        out.join("\n")
    }
}

/// Controls whose short labels are chrome, not content. A long label on one of these is content
/// (web apps make a whole email row a button).
const CHROME: &[&str] = &[
    "Button",
    "MenuButton",
    "PopUpButton",
    "CheckBox",
    "RadioButton",
    "Tab",
    "TabGroup",
    "Toolbar",
    "Menu",
    "MenuItem",
    "MenuBarItem",
    "MenuBar",
    "Incrementor",
    "Slider",
];
/// Elements whose text is never content: positions, picture file names.
const MUTE: &[&str] = &[
    "Splitter",
    "ScrollBar",
    "ValueIndicator",
    "DisclosureTriangle",
    "Image",
];
const CHROME_LABEL: usize = 24;
const READ_LINE: usize = 400;

/// What a window says, for reading rather than pressing: emails in a list, a chat, a document.
/// Buttons and menus are left out, a sidebar (folders, channels) is folded into one line so it
/// cannot crowd out the content, and text an element repeats from its children is given once.
/// The list a window is mostly about (the inbox, the chat, the table of files): the element to
/// scroll for more of it, and the text of the rows in view. Sidebars do not count.
pub fn main_list(nodes: &[Node]) -> Option<(usize, Vec<String>)> {
    let mut best: Option<(usize, usize, Vec<String>)> = None;
    let mut outline: Option<usize> = None;
    for (i, n) in nodes.iter().enumerate() {
        if outline.is_some_and(|d| n.depth <= d) {
            outline = None;
        }
        if n.role == "Outline" {
            outline.get_or_insert(n.depth);
        }
        let weight = match n.role.as_str() {
            _ if outline.is_some() => continue,
            "Table" | "List" | "Grid" => 3,
            "WebArea" => 2,
            "ScrollArea" => 1,
            _ => continue,
        };
        let inside: Vec<&Node> = nodes[i + 1..].iter().take_while(|c| c.depth > n.depth).collect();
        let text = |c: &Node| if c.title.trim().is_empty() { c.value.trim().to_owned() } else { c.title.trim().to_owned() };
        let mut rows: Vec<String> = inside.iter().filter(|c| matches!(c.role.as_str(), "Cell" | "Row")).map(|c| text(c)).filter(|t| !t.is_empty()).collect();
        if rows.is_empty() {
            rows = inside.iter().filter(|c| c.role == "StaticText").map(|c| text(c)).filter(|t| !t.is_empty()).collect();
        }
        rows.dedup_by(|b, a| a.contains(b.as_str()));
        let score = rows.len() * weight;
        if !rows.is_empty() && best.as_ref().is_none_or(|b| score > b.0) {
            best = Some((score, n.id, rows));
        }
    }
    best.map(|(_, id, rows)| (id, rows))
}

pub fn read(nodes: &[Node], only: &Find, max_chars: usize) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut sidebar: Vec<String> = Vec::new();
    // Depth of the outline (sidebar tree) the walk is inside, if any.
    let mut outline: Option<usize> = None;
    let mut used = 0;
    let mut skipped = 0;
    let flush = |sidebar: &mut Vec<String>, out: &mut Vec<String>, used: &mut usize| {
        if !sidebar.is_empty() {
            let line = format!("Sidebar: {}", clip(&sidebar.join(" · "), 600));
            *used += line.len();
            out.push(line);
            sidebar.clear();
        }
    };
    for n in nodes {
        if outline.is_some_and(|d| n.depth <= d) {
            outline = None;
            flush(&mut sidebar, &mut out, &mut used);
        }
        if n.role == "Outline" && outline.is_none() {
            outline = Some(n.depth);
            continue;
        }
        if (!only.is_empty() && !only.fits(n)) || MUTE.contains(&n.role.as_str()) {
            continue;
        }
        let mut text = clip(&n.title, READ_LINE);
        if n.role == "TextArea" && n.value.chars().count() > READ_LINE {
            // A terminal, an editor, a long draft: its text is the content, line breaks and all.
            let body = n.value.trim();
            if used + body.len() <= max_chars {
                used += body.len() + 1;
                out.push(if text.is_empty() { body.to_owned() } else { format!("{text}:\n{body}") });
            } else {
                skipped += 1;
            }
            continue;
        }
        let value = clip(&n.value, READ_LINE);
        if !value.is_empty() && !text.contains(&value) {
            text = if text.is_empty() || value.contains(&text) {
                value
            } else {
                format!("{text}: {value}")
            };
        }
        if text.is_empty()
            || (CHROME.contains(&n.role.as_str()) && text.chars().count() <= CHROME_LABEL)
        {
            continue;
        }
        if n.role == "Window" {
            text = format!("Window \"{text}\"");
        }
        if outline.is_some() {
            sidebar.push(clip(&text, 60));
            continue;
        }
        // A row often says everything its cells say again, one by one.
        if out
            .last()
            .is_some_and(|last| text.chars().count() >= 4 && last.contains(&text))
        {
            continue;
        }
        if used + text.len() > max_chars {
            skipped += 1;
            continue;
        }
        used += text.len() + 1;
        out.push(text);
    }
    flush(&mut sidebar, &mut out, &mut used);
    if skipped > 0 {
        out.push(format!("… and {skipped} more lines (narrow with `find`)"));
    }
    if out.is_empty() {
        "(no text here: the app may not expose what it shows)".into()
    } else {
        out.join("\n")
    }
}

fn clip(s: &str, max: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        format!("{}…", flat.chars().take(max).collect::<String>())
    }
}

/// A key combination as (modifier flags, virtual key code).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn parse_keys(combo: &str) -> Result<(u64, u16)> {
    use crate::shortcut::mods;
    let mut flags = 0u64;
    let mut key = None;
    for part in combo.split('+').map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()) {
        match part.as_str() {
            "cmd" | "command" | "⌘" | "meta" | "super" => flags |= mods::COMMAND,
            "shift" | "⇧" => flags |= mods::SHIFT,
            "ctrl" | "control" | "⌃" => flags |= mods::CONTROL,
            "opt" | "option" | "alt" | "⌥" => flags |= mods::OPTION,
            "fn" | "globe" => flags |= FN,
            name => {
                let code = match name {
                    "enter" => Some(36),
                    "esc" => Some(53),
                    "backspace" => Some(51),
                    "forwarddelete" | "del" => Some(117),
                    "left" => Some(123),
                    "right" => Some(124),
                    "down" => Some(125),
                    "up" => Some(126),
                    "home" => Some(115),
                    "end" => Some(119),
                    "pageup" => Some(116),
                    "pagedown" => Some(121),
                    other => crate::shortcut::key_code(other),
                };
                if key.replace(code.ok_or_else(|| anyhow!("unknown key \"{name}\" in \"{combo}\""))?).is_some() {
                    bail!("\"{combo}\" names two keys; send them as two steps");
                }
            }
        }
    }
    let key = key.ok_or_else(|| anyhow!("\"{combo}\" has no key"))?;
    // A keyboard sends these keys with the fn flag set, and the system's own shortcuts
    // (Ctrl+Up for Mission Control) only answer to them that way.
    if (96..=126).contains(&key) {
        flags |= FN;
    }
    Ok((flags, key))
}

/// The fn (Globe) key among the modifier flags of a key event.
const FN: u64 = 0x80_0000;

/// A screen made of scripted snapshots, for tests here and in the tools.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct FakeScreen {
        /// What the app shows; `after` entries replace it once that many snapshots were taken.
        pub frames: Mutex<Vec<Vec<Node>>>,
        pub snapshots: Mutex<usize>,
        /// Snapshots each frame is shown for before the next one appears.
        pub frame_for: usize,
        pub log: Mutex<Vec<String>>,
        /// The app in front; Finder when empty.
        pub front: Mutex<String>,
        /// The system's own shortcuts, by number.
        pub own: Vec<(i32, OwnKeys)>,
        /// How bright each screen is.
        pub light: Mutex<Vec<f32>>,
    }

    pub fn node(depth: usize, role: &str, title: &str) -> Node {
        Node { id: 0, depth, role: role.into(), title: title.into(), ..Node::default() }
    }

    impl FakeScreen {
        pub fn new(frames: Vec<Vec<Node>>, frame_for: usize) -> Self {
            let frames = frames
                .into_iter()
                .map(|f| f.into_iter().enumerate().map(|(i, n)| Node { id: i, ..n }).collect())
                .collect();
            Self { frames: Mutex::new(frames), frame_for: frame_for.max(1), ..Self::default() }
        }

        pub fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }

        fn current(&self) -> Vec<Node> {
            let taken = *self.snapshots.lock().unwrap();
            let frames = self.frames.lock().unwrap();
            let i = (taken.saturating_sub(1) / self.frame_for).min(frames.len().saturating_sub(1));
            frames.get(i).cloned().unwrap_or_default()
        }
    }

    impl Screen for FakeScreen {
        fn frontmost(&self) -> Result<String> {
            let front = self.front.lock().unwrap().clone();
            Ok(if front.is_empty() { "Finder".into() } else { front })
        }
        fn activate(&self, app: &str) -> Result<()> {
            self.log.lock().unwrap().push(format!("activate {app}"));
            Ok(())
        }
        fn snapshot(&self, _app: &str, _scope: Scope) -> Result<Vec<Node>> {
            *self.snapshots.lock().unwrap() += 1;
            Ok(self.current())
        }
        fn perform(&self, app: &str, id: usize, act: &Act) -> Result<()> {
            let n = self.current().get(id).cloned().unwrap_or_default();
            self.log.lock().unwrap().push(format!("{act:?} {app}/{} \"{}\"", n.role, n.title));
            Ok(())
        }
        fn keys(&self, combo: &str) -> Result<()> {
            parse_keys(combo)?;
            self.log.lock().unwrap().push(format!("keys {combo}"));
            Ok(())
        }
        fn type_text(&self, text: &str) -> Result<()> {
            self.log.lock().unwrap().push(format!("type {text}"));
            Ok(())
        }
        fn own_keys(&self, id: i32) -> Option<OwnKeys> {
            self.own.iter().find(|(i, _)| *i == id).map(|(_, k)| *k)
        }
        fn press_own(&self, keys: OwnKeys) -> Result<()> {
            self.log.lock().unwrap().push(format!("own {} {:x}", keys.code, keys.flags));
            Ok(())
        }
        fn change_brightness(&self, change: &dyn Fn(f32) -> f32) -> Result<Vec<f32>> {
            let mut light = self.light.lock().unwrap();
            light.iter_mut().for_each(|l| *l = change(*l).clamp(0.0, 1.0));
            Ok(light.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{node, FakeScreen};
    use super::*;
    use crate::agent::policy::Mode;

    fn policy() -> Policy {
        Policy::new(Mode::Risky, Vec::new(), "/Users/me".into())
    }

    fn steps(json: &str) -> Vec<Step> {
        serde_json::from_str(json).unwrap()
    }

    fn yes(_: &str) -> bool {
        true
    }

    #[test]
    fn a_plan_waits_for_what_appears_next() {
        // GlobalProtect: the status item opens a panel; "Connect" shows up a moment later.
        let screen = FakeScreen::new(
            vec![
                vec![node(0, "MenuBarItem", "GlobalProtect")],
                vec![node(0, "MenuBarItem", "GlobalProtect"), node(1, "Button", "Connect")],
            ],
            3,
        );
        let plan = steps(
            r#"[{"do":"press","in":"status","find":{"title":"GlobalProtect"}},
                {"do":"press","find":{"role":"button","title":"connect"},"timeout_ms":2000}]"#,
        );
        let never = AtomicBool::new(false);
        let report = run(&screen, &policy(), "GlobalProtect", &plan, &yes, &never);
        assert!(report.done, "{}", report.text);
        assert_eq!(screen.log(), ["Press GlobalProtect/MenuBarItem \"GlobalProtect\"", "Press GlobalProtect/Button \"Connect\""]);
        assert!(*screen.snapshots.lock().unwrap() >= 4, "it polled until the button appeared");
    }

    #[test]
    fn a_missing_element_says_what_is_there_instead() {
        let screen = FakeScreen::new(vec![vec![node(0, "Window", "Notes"), node(1, "Button", "New Note"), node(1, "Group", "")]], 1);
        let plan = steps(r#"[{"do":"press","find":{"title":"Create"},"timeout_ms":150},{"do":"type","value":"hello"}]"#);
        let never = AtomicBool::new(false);
        let report = run(&screen, &policy(), "Notes", &plan, &yes, &never);
        assert!(!report.done);
        assert!(report.text.contains("FAILED: no \"Create\" in Notes after 150 ms"), "{}", report.text);
        assert!(report.text.contains("Button \"New Note\""), "the model sees what it could press: {}", report.text);
        assert!(report.text.contains("(steps 2–2 were not run)"));
        assert!(screen.log().is_empty());
    }

    #[test]
    fn return_asks_in_a_chat_box_but_not_in_a_search_box() {
        let screen = FakeScreen::new(vec![vec![node(0, "Window", "Teams"), node(1, "TextField", "Search"), node(1, "TextArea", "Type a message")]], 1);
        let asked = std::sync::Mutex::new(Vec::new());
        let no = |what: &str| {
            asked.lock().unwrap().push(what.to_owned());
            false
        };
        let never = AtomicBool::new(false);
        let search = steps(r#"[{"do":"type","find":{"title":"Search"},"value":"Asha"},{"do":"keys","value":"return"}]"#);
        assert!(run(&screen, &policy(), "Microsoft Teams", &search, &no, &never).done);
        assert!(asked.lock().unwrap().is_empty());
        let message = steps(r#"[{"do":"type","find":{"title":"Type a message"},"value":"On my way"},{"do":"keys","value":"return"}]"#);
        let report = run(&screen, &policy(), "Microsoft Teams", &message, &no, &never);
        assert!(!report.done, "{}", report.text);
        assert_eq!(*asked.lock().unwrap(), ["press return in Microsoft Teams (it may send)"]);
        assert_eq!(screen.log().iter().filter(|l| l.starts_with("keys")).count(), 1, "only the search's Return was pressed");
        // A menu command that sends is asked about too.
        let menus = FakeScreen::new(vec![vec![node(0, "MenuBar", ""), node(1, "MenuBarItem", "Message"), node(2, "Menu", "Message"), node(3, "MenuItem", "Send")]], 1);
        let send = steps(r#"[{"do":"menu","value":"Message > Send"}]"#);
        assert!(!run(&menus, &policy(), "Microsoft Outlook", &send, &no, &never).done);
        assert!(menus.log().is_empty());
    }

    #[test]
    fn a_command_typed_into_a_terminal_is_asked_about_once() {
        let asked = std::sync::Mutex::new(Vec::new());
        let answer = |what: &str| {
            asked.lock().unwrap().push(what.to_owned());
            true
        };
        let never = AtomicBool::new(false);
        let in_front = |app: &str| {
            let screen = FakeScreen::new(vec![vec![node(0, "TextArea", "shell")]], 1);
            *screen.front.lock().unwrap() = app.into();
            screen
        };
        let plan = steps(r#"[{"do":"type","value":"git pull"},{"do":"keys","value":"return"},{"do":"keys","value":"return"}]"#);
        let screen = in_front("Warp");
        assert!(run(&screen, &policy(), "Warp", &plan, &answer, &never).done);
        assert_eq!(*asked.lock().unwrap(), ["type `git pull` in Warp", "press return in Warp (it runs what is typed there)"], "once for the command, again for a Return of its own");
        assert_eq!(screen.log(), ["type git pull", "keys return", "keys return"]);

        // The plan says Notes, but the terminal is in front and gets the text.
        asked.lock().unwrap().clear();
        let screen = in_front("Terminal");
        let no = |what: &str| {
            asked.lock().unwrap().push(what.to_owned());
            false
        };
        assert!(!run(&screen, &policy(), "Notes", &plan, &no, &never).done);
        assert_eq!(*asked.lock().unwrap(), ["type `git pull` in Terminal"]);
        assert!(screen.log().is_empty());

        // What the shell tool never runs is not typed, whatever the answer.
        let screen = in_front("Terminal");
        for act in ["type", "set"] {
            let sudo = steps(&format!(r#"[{{"do":"{act}","find":{{"title":"shell"}},"value":"sudo ls"}}]"#));
            let report = run(&screen, &policy(), "Terminal", &sudo, &answer, &never);
            assert!(!report.done && report.text.contains("never-list"), "{}", report.text);
        }
        assert!(screen.log().is_empty());

        // Asking before every change still asks once per step, and a yes to typing in a chat is
        // no yes to sending.
        asked.lock().unwrap().clear();
        let all = Policy::new(Mode::All, Vec::new(), "/Users/me".into());
        let chat = steps(r#"[{"do":"type","find":{"title":"shell"},"value":"hi"},{"do":"keys","value":"return"}]"#);
        assert!(run(&in_front("Microsoft Teams"), &all, "Microsoft Teams", &chat, &answer, &never).done);
        assert_eq!(asked.lock().unwrap().len(), 2);
    }

    #[test]
    fn typing_keys_and_menus() {
        let screen = FakeScreen::new(
            vec![vec![
                node(0, "MenuBar", ""),
                node(1, "MenuBarItem", "File"),
                node(2, "Menu", "File"),
                node(3, "MenuItem", "New Note"),
                node(1, "MenuBarItem", "Edit"),
                node(2, "Menu", "Edit"),
                node(3, "MenuItem", "Paste"),
                node(0, "TextArea", "Note body"),
            ]],
            1,
        );
        let plan = steps(
            r#"[{"do":"activate"},{"do":"menu","value":"File > New Note"},
                {"do":"type","find":{"role":"text"},"value":"Meet Asha on Friday"},{"do":"keys","value":"cmd+s"}]"#,
        );
        let never = AtomicBool::new(false);
        let report = run(&screen, &policy(), "Notes", &plan, &yes, &never);
        assert!(report.done, "{}", report.text);
        assert_eq!(
            screen.log(),
            ["activate Notes", "Press Notes/MenuItem \"New Note\"", "Focus Notes/TextArea \"Note body\"", "type Meet Asha on Friday", "keys cmd+s"]
        );
        let wrong = steps(r#"[{"do":"menu","value":"Edit > New Note"}]"#);
        assert!(!run(&screen, &policy(), "Notes", &wrong, &yes, &never).done, "New Note is under File, not Edit");
    }

    #[test]
    fn a_send_button_is_asked_about_and_no_means_no() {
        let screen = FakeScreen::new(vec![vec![node(0, "Button", "Send")]], 1);
        let plan = steps(r#"[{"do":"press","find":{"title":"Send"}}]"#);
        let never = AtomicBool::new(false);
        let asked = std::sync::Mutex::new(Vec::new());
        let no = |q: &str| {
            asked.lock().unwrap().push(q.to_owned());
            false
        };
        let report = run(&screen, &policy(), "Mail", &plan, &no, &never);
        assert!(!report.done);
        assert_eq!(asked.lock().unwrap().len(), 1);
        assert!(report.text.contains("the user said no"));
        assert!(screen.log().is_empty(), "nothing was pressed");
        assert!(run(&screen, &policy(), "Mail", &plan, &yes, &never).done);
    }

    #[test]
    fn password_fields_are_never_typed_into() {
        let screen = FakeScreen::new(vec![vec![node(0, "SecureTextField", "Password")]], 1);
        let plan = steps(r#"[{"do":"type","find":{"title":"Password"},"value":"x"}]"#);
        let never = AtomicBool::new(false);
        let report = run(&screen, &policy(), "Safari", &plan, &yes, &never);
        assert!(!report.done && report.text.contains("not allowed"), "{}", report.text);
        assert!(screen.log().is_empty());
    }

    #[test]
    fn the_tree_reads_as_short_text() {
        let nodes = vec![
            Node { id: 0, depth: 0, role: "Window".into(), title: "GlobalProtect".into(), ..Node::default() },
            Node { id: 1, depth: 1, role: "Group".into(), ..Node::default() },
            Node { id: 2, depth: 2, role: "StaticText".into(), value: "Not Connected".into(), ..Node::default() },
            Node { id: 3, depth: 2, role: "Button".into(), title: "Connect".into(), ident: "connect-btn".into(), ..Node::default() },
        ];
        assert_eq!(render(&nodes, &Find::default(), 50), "Window \"GlobalProtect\"\n  StaticText = Not Connected\n  Button \"Connect\" #connect-btn");
        let only = Find { role: "button".into(), ..Find::default() };
        assert_eq!(render(&nodes, &only, 50), "  Button \"Connect\" #connect-btn");
        assert!(render(&nodes, &Find::default(), 1).contains("and 2 more"));
    }

    #[test]
    fn key_combinations_parse() {
        use crate::shortcut::mods;
        assert_eq!(parse_keys("cmd+n").unwrap(), (mods::COMMAND, 45));
        assert_eq!(parse_keys("Cmd + Shift + P").unwrap(), (mods::COMMAND | mods::SHIFT, 35));
        assert_eq!(parse_keys("return").unwrap(), (0, 36));
        assert_eq!(parse_keys("down").unwrap(), (FN, 125));
        assert_eq!(parse_keys("ctrl+up").unwrap(), (mods::CONTROL | FN, 126));
        assert_eq!(parse_keys("fn+e").unwrap(), (FN, 14));
        assert!(parse_keys("cmd").is_err());
        assert!(parse_keys("cmd+a+b").is_err());
        assert!(parse_keys("cmd+blorp").is_err());
    }

    #[test]
    fn stopping_ends_the_plan() {
        let screen = FakeScreen::new(vec![vec![node(0, "Button", "Go")]], 1);
        let plan = steps(r#"[{"do":"press","find":{"title":"Go"}}]"#);
        let stop = AtomicBool::new(true);
        let report = run(&screen, &policy(), "X", &plan, &yes, &stop);
        assert!(!report.done && report.text.contains("stopped by the user"));
    }

    #[test]
    fn a_terminal_reads_whole_with_its_lines() {
        let screen: String = (0..200).map(|i| format!("line {i} of the build output\n")).collect();
        let nodes = vec![node(0, "Window", "veronica"), Node { depth: 1, role: "TextArea".into(), value: screen.clone(), ..Node::default() }];
        let text = read(&nodes, &Find::default(), 24_000);
        assert!(text.contains("line 0 of the build output\nline 1 of") && text.ends_with("line 199 of the build output"), "{}", &text[..80]);
    }

    #[test]
    fn a_control_wrapped_in_copies_of_itself_is_listed_once() {
        let mut nodes = vec![node(0, "Window", "Inbox")];
        for depth in 1..40 {
            nodes.push(node(depth, "TextField", "Search"));
        }
        nodes.push(node(1, "Button", "New Mail"));
        assert_eq!(render(&nodes, &Find::default(), 10), "Window \"Inbox\"\n TextField \"Search\"\n Button \"New Mail\"");
    }

    #[test]
    fn reading_a_window_gives_its_content_not_its_chrome() {
        let mut nodes = vec![
            node(0, "Window", "Inbox • Outlook"),
            node(1, "Toolbar", ""),
            node(2, "Button", "New Mail"),
            node(1, "Outline", ""),
        ];
        for i in 0..300 {
            nodes.push(node(2, "Row", &format!("Folder {i}")));
        }
        nodes.push(node(1, "Table", "Message list"));
        for i in 0..3 {
            nodes.push(node(
                2,
                "Row",
                &format!("Asha Rao, Budget review {i}, Can we move it to Friday?"),
            ));
            nodes.push(node(3, "StaticText", "Asha Rao"));
            nodes.push(Node {
                depth: 3,
                role: "StaticText".into(),
                value: format!("Budget review {i}"),
                ..Node::default()
            });
        }
        nodes.push(node(
            2,
            "Button",
            "Sam Lee, Lunch on Thursday? Shall we try the new place near the office",
        ));
        // The pressing view runs out in the folder list…
        assert!(!render(&nodes, &Find::default(), 140).contains("Budget review"));
        assert!(render(&nodes, &Find::default(), 140).contains("what:\"read\""));
        // …the reading view folds it away and gets to the emails.
        let text = read(&nodes, &Find::default(), 20_000);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "Window \"Inbox • Outlook\"");
        assert!(
            lines[1].starts_with("Sidebar: Folder 0 · Folder 1") && lines[1].ends_with('…'),
            "{}",
            lines[1]
        );
        assert_eq!(lines[2], "Message list");
        assert_eq!(
            lines[3],
            "Asha Rao, Budget review 0, Can we move it to Friday?"
        );
        assert_eq!(
            lines[4], "Asha Rao, Budget review 1, Can we move it to Friday?",
            "cells a row already says are not repeated"
        );
        assert!(
            lines[6].starts_with("Sam Lee, Lunch"),
            "a long button is content: {text}"
        );
        assert!(!text.contains("New Mail"));
        assert_eq!(lines.len(), 7);
    }

    #[test]
    fn reading_keeps_repeats_across_rows_and_stops_at_its_budget() {
        let mut nodes = Vec::new();
        for i in 0..50 {
            nodes.push(node(1, "StaticText", "Asha Rao"));
            nodes.push(node(1, "StaticText", &format!("Subject number {i}")));
        }
        let text = read(&nodes, &Find::default(), 20_000);
        assert_eq!(text.matches("Asha Rao").count(), 50);
        let short = read(&nodes, &Find::default(), 200);
        assert!(short.contains("more lines"), "{short}");
        let only = read(
            &nodes,
            &Find {
                contains: "number 7".into(),
                ..Find::default()
            },
            20_000,
        );
        assert_eq!(only, "Subject number 7");
        assert!(
            read(&[node(0, "Button", "OK")], &Find::default(), 100).starts_with("(no text here")
        );
    }

    /// By hand: WHISP_LOOK_DUMP=<output of `whisp look App`> prints how `read` would give it.
    #[test]
    fn read_report() {
        let Ok(path) = std::env::var("WHISP_LOOK_DUMP") else {
            return;
        };
        let mut nodes = Vec::new();
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let depth = line.len() - line.trim_start().len();
            let rest = line.trim_start();
            let Some((role, tail)) = rest.split_once(' ') else {
                continue;
            };
            let (title, tail) = match tail.strip_prefix('"').and_then(|t| t.split_once('"')) {
                Some((t, after)) => (t.to_string(), after.trim_start()),
                None => (String::new(), tail),
            };
            let value = tail
                .strip_prefix("= ")
                .map(|v| v.split(" #").next().unwrap_or(v))
                .unwrap_or_default();
            nodes.push(Node {
                id: nodes.len(),
                depth,
                role: role.into(),
                title,
                value: value.into(),
                ident: String::new(),
            });
        }
        let text = read(&nodes, &Find::default(), 24_000);
        println!("{} lines, {} chars", text.lines().count(), text.len());
        for l in text.lines() {
            println!("{}", l.chars().take(48).collect::<String>());
        }
    }
}
