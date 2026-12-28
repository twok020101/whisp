//! The Mac itself: how bright the screen is, and the shortcuts that work in every app
//! (screenshots, Mission Control, Spotlight, window halves, lock, sleep…).
//!
//! One table says what each is called, how it is asked for and how it is done. The keys are
//! never written down here where macOS can say them: people change them and switch them off, and
//! then the usual keys do something else. Three of these end what is running, so they ask first
//! each time; none deletes anything.

use anyhow::{anyhow, bail, Result};

use super::super::tools::Toolbox;
use super::super::uiplan::{self, Act, Scope};

/// One way to have something done.
enum Way<'a> {
    /// The keys the user has for it, by the number macOS keeps them under.
    Own(i32),
    /// Keys that are the same in every app, for the app in front.
    Keys(&'a str),
    /// A command in the menus of the app in front, by any of these paths.
    Menu(&'static [&'static [&'static str]]),
    /// A key of its own on the keyboard, with modifier flags.
    Special(u8, u64),
    Program(&'static str, &'static [&'static str]),
}
use Way::{Keys, Menu, Own, Program, Special};

pub struct Action {
    pub name: &'static str,
    /// Tried in this order, until the Mac has one of them.
    ways: &'static [Way<'static>],
    /// What the question says, for what is asked about every time.
    asks: Option<&'static str>,
    /// Whole requests that mean this and nothing else.
    pub says: &'static [&'static str],
}

const fn action(name: &'static str, ways: &'static [Way<'static>], says: &'static [&'static str]) -> Action {
    Action { name, ways, asks: None, says }
}

const OPEN: &str = "/usr/bin/open";
const OSASCRIPT: &str = "/usr/bin/osascript";
const PMSET: &str = "/usr/bin/pmset";
const COMMAND: u64 = crate::shortcut::mods::COMMAND;
/// Keys that exist on the keyboard only (IOKit's `NX_KEYTYPE_…`).
const BRIGHTER: u8 = 2;
const DARKER: u8 = 3;
const KEYS_BRIGHTER: u8 = 21;
const KEYS_DARKER: u8 = 22;

pub const ACTIONS: &[Action] = &[
    // Pictures of the screen. macOS takes them, and puts them where the user has them put.
    action("screenshot", &[Own(28)], &["screenshot", "take a screenshot", "take screenshot", "take a screen shot", "capture the screen", "screenshot lo", "screenshot le lo", "screenshot लो", "स्क्रीनशॉट लो"]),
    action("screenshot_to_clipboard", &[Own(29)], &["copy a screenshot", "copy the screen to the clipboard", "take a screenshot to the clipboard", "screenshot to clipboard", "screenshot to the clipboard"]),
    action("screenshot_area", &[Own(30)], &["screenshot an area", "take a screenshot of an area", "take a screenshot of a part of the screen", "capture an area", "screenshot a selection", "partial screenshot", "take a partial screenshot"]),
    action("screenshot_area_to_clipboard", &[Own(31)], &["copy an area of the screen", "screenshot an area to the clipboard"]),
    action("screenshot_tools", &[Own(184), Program(OPEN, &["-a", "Screenshot"])], &["screenshot tools", "open the screenshot tools", "screenshot options", "record the screen", "record my screen", "start a screen recording", "start screen recording", "screen recording"]),
    // Windows and desktops.
    action("mission_control", &[Own(32), Program(OPEN, &["-a", "Mission Control"])], &["mission control", "open mission control", "show mission control", "show all windows", "show me all windows", "show all my windows", "show all open windows"]),
    action("app_windows", &[Own(33)], &["show the windows of this app", "show all windows of this app", "app expose", "app exposé", "show this app's windows"]),
    action("show_desktop", &[Own(36)], &["show desktop", "show the desktop", "show my desktop", "show me the desktop", "go to the desktop", "desktop dikhao", "desktop दिखाओ"]),
    action("desktop_left", &[Own(79)], &["previous desktop", "go to the previous desktop", "previous space", "desktop to the left", "go one desktop left", "move left a space"]),
    action("desktop_right", &[Own(81)], &["next desktop", "go to the next desktop", "next space", "desktop to the right", "go one desktop right", "move right a space"]),
    action("previous_app", &[Own(1)], &["previous app", "last app", "switch apps", "go to the previous app", "go back to the previous app", "go back to the last app", "switch to the previous app", "switch to the last app", "switch back to the last app"]),
    action("next_window", &[Own(27)], &["next window", "switch windows", "go to the next window", "switch to the next window", "next window of this app", "other window", "switch to the other window"]),
    action("minimize_window", &[Keys("cmd+m")], &["minimize", "minimise", "minimize window", "minimise window", "minimize this window", "minimise this window", "minimize the window", "minimise the window", "minimize this", "minimise this"]),
    action("hide_app", &[Keys("cmd+h")], &["hide this app", "hide the app", "hide this window", "hide the window"]),
    action("hide_other_apps", &[Keys("cmd+option+h")], &["hide other apps", "hide all other apps", "hide the other apps", "hide others", "hide other windows", "hide everything else"]),
    action("full_screen", &[Keys("ctrl+cmd+f")], &["full screen this window", "make this window full screen", "make the window full screen", "window full screen", "enter full screen", "exit full screen", "leave full screen", "toggle full screen"]),
    // The halves have keys too, but the same ones as moving between desktops: only a real
    // keyboard tells the two apart. The menu says which one is meant.
    action("window_left", &[Menu(&[&["Window", "Move & Resize", "Left"]])], &["window left", "left half", "move this window left", "move this window to the left", "move the window to the left", "put this window on the left", "put the window on the left", "snap left", "snap this window left", "tile left", "left half of the screen"]),
    action("window_right", &[Menu(&[&["Window", "Move & Resize", "Right"]])], &["window right", "right half", "move this window right", "move this window to the right", "move the window to the right", "put this window on the right", "put the window on the right", "snap right", "snap this window right", "tile right", "right half of the screen"]),
    action("window_top", &[Menu(&[&["Window", "Move & Resize", "Top"]])], &["top half", "move this window to the top", "move the window to the top", "put this window on top half", "tile top"]),
    action("window_bottom", &[Menu(&[&["Window", "Move & Resize", "Bottom"]])], &["bottom half", "move this window to the bottom", "move the window to the bottom", "put this window on bottom half", "tile bottom"]),
    action("windows_side_by_side", &[Menu(&[&["Window", "Move & Resize", "Left & Right"]])], &["side by side", "put the windows side by side", "put these windows side by side", "windows side by side", "arrange the windows side by side", "split the screen", "split screen"]),
    action("window_fill", &[Own(237), Menu(&[&["Window", "Fill"]])], &["maximize", "maximise", "maximize window", "maximise window", "maximize this window", "maximise this window", "maximize the window", "maximise the window", "fill the screen", "make this window bigger", "window bada karo"]),
    action("window_center", &[Own(238), Menu(&[&["Window", "Center"], &["Window", "Centre"]])], &["center this window", "centre this window", "center the window", "centre the window", "center window", "centre window"]),
    action("window_restore", &[Own(239), Menu(&[&["Window", "Move & Resize", "Return to Previous Size"]])], &["return the window to its previous size", "restore this window", "restore the window", "restore the window size", "put the window back"]),
    action("force_quit_window", &[Keys("cmd+option+escape")], &["open force quit", "show force quit", "show the force quit window", "open the force quit window", "force quit apps"]),
    // Things the system shows.
    action("spotlight", &[Own(64), Program(OPEN, &["-a", "Spotlight"])], &["spotlight", "open spotlight", "show spotlight", "spotlight search"]),
    action("finder_search", &[Own(65)], &["finder search", "open finder search", "open a finder search window"]),
    action("apps", &[Program(OPEN, &["-a", "Apps"]), Program(OPEN, &["-a", "Launchpad"])], &["show all apps", "show my apps", "show me all apps", "show all my apps", "launchpad", "open launchpad", "show launchpad"]),
    action("control_center", &[Own(211)], &["control center", "control centre", "open control center", "open control centre", "show control center", "show control centre"]),
    action("notification_center", &[Own(212)], &["notification center", "notification centre", "open notification center", "open notification centre", "show notification center", "show notification centre", "show notifications", "show my notifications", "show me my notifications", "open notifications"]),
    action("dock", &[Own(52)], &["hide the dock", "show the dock", "hide dock", "show dock", "toggle the dock"]),
    action("quick_note", &[Own(190)], &["quick note", "new quick note", "open a quick note", "make a quick note", "start a quick note"]),
    action("emoji", &[Own(50), Keys("ctrl+cmd+space")], &["emoji", "emojis", "open emojis", "show emojis", "emoji picker", "open the emoji picker", "open emoji picker", "show the emoji picker", "emoji keyboard", "open the emoji keyboard"]),
    action("input_source", &[Own(61), Own(60)], &["next input source", "switch input source", "change the input source", "switch keyboard language", "switch the keyboard language", "change the keyboard language", "change keyboard language"]),
    action("siri", &[Program(OPEN, &["-a", "Siri"])], &["open siri", "start siri"]),
    action("display_settings", &[Program(OPEN, &["x-apple.systempreferences:com.apple.Displays-Settings.extension"])], &["display settings", "open display settings", "open the display settings", "open displays settings"]),
    action("sound_settings", &[Program(OPEN, &["x-apple.systempreferences:com.apple.Sound-Settings.extension"])], &["sound settings", "open sound settings", "open the sound settings"]),
    action("keyboard_settings", &[Program(OPEN, &["x-apple.systempreferences:com.apple.Keyboard-Settings.extension"])], &["keyboard settings", "open keyboard settings", "open the keyboard settings"]),
    action("mirror_displays", &[Special(DARKER, COMMAND)], &["mirror displays", "mirror the displays", "mirror my displays", "mirror the screens", "mirror my screen", "stop mirroring", "stop mirroring the displays", "toggle display mirroring"]),
    action("keyboard_light_up", &[Special(KEYS_BRIGHTER, 0)], &["keyboard brightness up", "keyboard light up", "increase keyboard brightness", "increase the keyboard brightness", "make the keyboard brighter", "turn up the keyboard light", "turn up the keyboard brightness"]),
    action("keyboard_light_down", &[Special(KEYS_DARKER, 0)], &["keyboard brightness down", "keyboard light down", "decrease keyboard brightness", "decrease the keyboard brightness", "reduce the keyboard brightness", "dim the keyboard", "turn down the keyboard light", "turn down the keyboard brightness"]),
    // Seeing and hearing.
    action("zoom_screen", &[Own(15)], &["screen zoom", "toggle screen zoom", "turn on screen zoom", "turn off screen zoom"]),
    action("zoom_screen_in", &[Own(17)], &["zoom the screen in", "zoom in the screen", "zoom in on the screen"]),
    action("zoom_screen_out", &[Own(19)], &["zoom the screen out", "zoom out the screen"]),
    action("invert_colors", &[Own(21)], &["invert colors", "invert colours", "invert the colors", "invert the colours", "invert the screen"]),
    action("contrast_up", &[Own(25)], &["increase contrast", "increase the contrast", "more contrast"]),
    action("contrast_down", &[Own(26)], &["decrease contrast", "decrease the contrast", "reduce the contrast", "less contrast"]),
    action("voiceover", &[Own(59)], &["turn on voiceover", "turn off voiceover", "toggle voiceover", "start voiceover", "stop voiceover"]),
    action("accessibility_shortcuts", &[Own(162)], &["accessibility shortcuts", "show accessibility shortcuts", "show the accessibility shortcuts", "accessibility options"]),
    action("focus_menu_bar", &[Own(7)], &["focus the menu bar", "move to the menu bar", "go to the menu bar"]),
    action("focus_dock", &[Own(8)], &["focus the dock", "move to the dock", "go to the dock"]),
    action("focus_status_menus", &[Own(57)], &["focus the status menus", "go to the status menus"]),
    // Leaving the Mac. Locking and a dark screen lose nothing; the rest asks.
    action("lock_screen", &[Keys("ctrl+cmd+q")], &["lock the screen", "lock my screen", "lock screen", "lock the mac", "lock my mac", "lock the computer", "lock my computer", "lock the laptop", "lock my laptop", "screen lock karo", "laptop lock karo", "mac lock karo", "screen lock kar do", "laptop lock kar do", "screen lock करो", "laptop lock करो"]),
    action("display_off", &[Program(PMSET, &["displaysleepnow"])], &["turn off the display", "turn off the screen", "turn the display off", "turn the screen off", "turn off my screen", "screen off", "display off", "put the display to sleep", "put the screen to sleep", "screen band karo", "screen बंद करो"]),
    action("screen_saver", &[Program(OPEN, &["-a", "ScreenSaverEngine"])], &["start the screen saver", "start screen saver", "start the screensaver", "start screensaver", "screen saver", "screensaver"]),
    Action { asks: Some("put the Mac to sleep"), ..action("sleep", &[Program(PMSET, &["sleepnow"])], &["put the mac to sleep", "put my mac to sleep", "put the computer to sleep", "put my computer to sleep", "put the laptop to sleep", "put my laptop to sleep", "sleep the mac"]) },
    Action { asks: Some("log you out of the Mac"), ..action("log_out", &[Program(OSASCRIPT, &["-e", "tell application \"System Events\" to log out"])], &["log out of the mac", "log out of my mac", "log me out of the mac", "log me out of my mac"]) },
    Action { asks: Some("restart the Mac"), ..action("restart", &[Program(OSASCRIPT, &["-e", "tell application \"System Events\" to restart"])], &["restart the mac", "restart my mac", "restart the computer", "restart my computer", "restart the laptop", "restart my laptop", "reboot the mac", "reboot my mac", "reboot the computer", "reboot my computer", "laptop restart karo", "mac restart karo"]) },
    Action { asks: Some("shut the Mac down"), ..action("shut_down", &[Program(OSASCRIPT, &["-e", "tell application \"System Events\" to shut down"])], &["shut down the mac", "shut down my mac", "shut the mac down", "shut my mac down", "shut down the computer", "shut down my computer", "shut down the laptop", "shut down my laptop", "turn off the mac", "turn off my mac", "turn off the computer", "turn off my computer", "turn off the laptop", "turn off my laptop", "laptop band karo", "mac band karo", "laptop shut down karo"]) },
];

/// "Desktop 3" has a number of its own for each desktop: 118 for the first.
const FIRST_DESKTOP: i32 = 118;
pub const DESKTOPS: std::ops::RangeInclusive<i32> = 1..=9;
/// One step brighter or darker: two presses of the key.
const STEP: f32 = 0.125;
/// At nothing at all the light goes out, and the way back can't be seen.
const DIMMEST: f32 = 0.05;

fn spoken(name: &str) -> String {
    name.replace('_', " ")
}

impl Toolbox {
    pub(super) fn brightness(&self, to: &str) -> Result<String> {
        let to = to.trim().trim_end_matches('%').trim().to_lowercase();
        let level = match to.as_str() {
            "up" | "down" => None,
            "max" | "full" => Some(1.0),
            "min" => Some(DIMMEST),
            n => match n.parse::<u8>() {
                Ok(n) if n <= 100 => Some((f32::from(n) / 100.0).max(DIMMEST)),
                _ => bail!("brightness goes to up, down, or a number from 0 to 100, not \"{n}\""),
            },
        };
        self.may("change the screen's brightness")?;
        // A screen that is already darker than that stays as it is for "down".
        let step = |light: f32| if to == "up" { light + STEP } else { (light - STEP).max(DIMMEST.min(light)) };
        let now = self.screen.change_brightness(&|light| level.unwrap_or_else(|| step(light)))?;
        if let Some(light) = now.first() {
            return Ok(format!("brightness: {}%", (light * 100.0).round()));
        }
        if level.is_some() {
            bail!("no screen here takes a brightness from the Mac: this one is probably set with its own buttons. Tell the user.");
        }
        // The keys reach some screens that can't be asked how bright they are.
        for _ in 0..2 {
            self.special_key(if to == "up" { BRIGHTER } else { DARKER }, 0)?;
        }
        Ok(format!("pressed the brightness key ({to}); this screen may only listen to its own buttons"))
    }

    /// One of the system's own actions, by its name in the table.
    pub(super) fn system(&self, name: &str) -> Result<String> {
        let name = name.trim().to_lowercase().replace([' ', '-'], "_");
        if let Some(n) = name.strip_prefix("desktop_").and_then(|n| n.parse::<i32>().ok()).filter(|n| DESKTOPS.contains(n)) {
            self.may(&format!("go to desktop {n}"))?;
            if self.press_own(FIRST_DESKTOP + n - 1)? {
                return Ok(format!("desktop {n}"));
            }
            bail!("the Mac has no shortcut switched on for desktop {n}: it may not exist, or the shortcut is off in System Settings → Keyboard → Keyboard Shortcuts → Mission Control. Tell the user.");
        }
        let action = ACTIONS.iter().find(|a| a.name == name).ok_or_else(|| {
            anyhow!("\"{name}\" is not one of them: {}", ACTIONS.iter().map(|a| a.name).collect::<Vec<_>>().join(", "))
        })?;
        match action.asks {
            Some(what) => self.allow(self.policy.errand(what, true))?,
            None => self.may(&spoken(action.name))?,
        }
        let mut last = None;
        for way in action.ways {
            match self.go(way) {
                Ok(true) => return Ok(format!("done: {}", spoken(action.name))),
                Ok(false) => {}
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| {
            anyhow!("the Mac's shortcut for \"{}\" is switched off, or this macOS doesn't have it (System Settings → Keyboard → Keyboard Shortcuts). Tell the user; don't switch it on yourself.", spoken(action.name))
        }))
    }

    /// Keys the user named themselves. What they do is judged as for any other key press.
    pub(super) fn press_keys(&self, combo: &str) -> Result<String> {
        uiplan::parse_keys(combo)?;
        self.go(&Keys(combo))?;
        Ok(format!("pressed {combo}"))
    }

    /// `Ok(false)`: the Mac doesn't have this way.
    fn go(&self, way: &Way<'_>) -> Result<bool> {
        match way {
            Own(id) => return self.press_own(*id),
            Keys(combo) => {
                let front = self.screen.frontmost()?;
                self.allow(self.policy.ui_keys(&front, combo, false))?;
                self.screen.keys(combo)?;
            }
            Menu(paths) => {
                let front = self.screen.frontmost()?;
                let nodes = self.screen.snapshot(&front, Scope::Menubar)?;
                let Some(item) = paths.iter().find_map(|path| uiplan::menu_item(&nodes, path)) else {
                    bail!("{front} has no menu command {}", paths[0].join(" > "));
                };
                self.allow(self.policy.ui_step(&front, "menu", &item.role, &item.title))?;
                self.screen.perform(&front, item.id, &Act::Press)?;
            }
            Special(key, flags) => self.special_key(*key, *flags)?,
            Program(program, args) => {
                if cfg!(target_os = "macos") && !cfg!(test) {
                    self.program(program, args)?;
                }
            }
        }
        Ok(true)
    }

    fn press_own(&self, id: i32) -> Result<bool> {
        let Some(keys) = self.screen.own_keys(id).filter(|k| k.on) else { return Ok(false) };
        self.screen.press_own(keys)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use crate::agent::tools::testing::{bench, Bench};
    use crate::agent::tools::NoScreen;
    use crate::agent::uiplan::fake::{node, FakeScreen};
    use crate::agent::uiplan::OwnKeys;
    use serde_json::json;
    use std::sync::Arc;

    fn system(b: &Bench, name: &str) -> crate::agent::tools::ToolOutput {
        b.tools.call("everyday", &json!({"action":"system","do":name}))
    }

    #[test]
    fn brightness_moves_every_screen_and_never_to_black() {
        let screen = Arc::new(FakeScreen { light: vec![0.5, 0.9].into(), ..FakeScreen::default() });
        let b = bench("system-light", true, screen.clone());
        let set = |to: &str| b.tools.call("everyday", &json!({"action":"brightness","to":to}));
        assert_eq!(set("up").text, "brightness: 63%");
        assert_eq!(*screen.light.lock().unwrap(), [0.625, 1.0]);
        assert_eq!(set("40%").text, "brightness: 40%");
        assert_eq!(set("0").text, "brightness: 5%");
        assert_eq!(set("down").text, "brightness: 5%");
        *screen.light.lock().unwrap() = vec![0.02];
        assert_eq!(set("down").text, "brightness: 2%");
        assert!(set("120").error && set("cosy").error);
        assert!(b.front.asked.lock().unwrap().is_empty());
        std::fs::remove_dir_all(&b.dir).unwrap();

        // A screen with only its own buttons: a level can't be promised.
        let b = bench("system-no-light", true, Arc::new(NoScreen));
        let out = b.tools.call("everyday", &json!({"action":"brightness","to":"40"}));
        assert!(out.error && out.text.contains("own buttons"), "{out:?}");
        std::fs::remove_dir_all(&b.dir).unwrap();
    }

    #[test]
    fn the_users_own_keys_are_pressed_and_ones_switched_off_are_not() {
        let key = |code, flags, on| OwnKeys { code, flags, on };
        // Mission Control moved to Cmd+1, as people do; the screenshot switched off.
        let own = vec![(32, key(18, 0x10_0000, true)), (28, key(20, 0x12_0000, false)), (119, key(19, 0x4_0000, true))];
        let screen = Arc::new(FakeScreen { own, ..FakeScreen::default() });
        let b = bench("system-own", true, screen.clone());
        assert_eq!(system(&b, "mission_control").text, "done: mission control");
        assert_eq!(system(&b, "desktop_2").text, "desktop 2");
        let off = system(&b, "screenshot");
        assert!(off.error && off.text.contains("switched off"), "{off:?}");
        assert!(system(&b, "desktop_3").error && system(&b, "self_destruct").error);
        assert_eq!(screen.log(), ["own 18 100000", "own 19 40000"]);
        std::fs::remove_dir_all(&b.dir).unwrap();
    }

    #[test]
    fn a_window_is_moved_by_the_menu_of_its_app() {
        let menus = |centre: &str| {
            vec![node(0, "MenuBar", ""), node(1, "MenuBarItem", "Apple"), node(1, "MenuBarItem", "Window"), node(2, "Menu", ""), node(3, "MenuItem", centre), node(3, "MenuItem", "Move & Resize"), node(4, "Menu", ""), node(5, "MenuItem", "Left"), node(5, "MenuItem", "Left & Right")]
        };
        let screen = Arc::new(FakeScreen::new(vec![menus("Centre")], 1));
        let b = bench("system-window", true, screen.clone());
        for name in ["window_left", "windows_side_by_side", "window_center"] {
            assert!(!system(&b, name).error, "{name}");
        }
        assert!(system(&b, "window_right").text.contains("Finder has no menu command Window > Move & Resize > Right"));
        assert_eq!(screen.log(), ["Press Finder/MenuItem \"Left\"", "Press Finder/MenuItem \"Left & Right\"", "Press Finder/MenuItem \"Centre\""]);
        std::fs::remove_dir_all(&b.dir).unwrap();
    }

    #[test]
    fn what_ends_the_work_is_asked_about_every_time() {
        let b = bench("system-no", false, Arc::new(FakeScreen::default()));
        for name in ["sleep", "log_out", "restart", "shut_down"] {
            let out = system(&b, name);
            assert!(out.error && out.text.contains("did not say yes"), "{name}: {out:?}");
        }
        assert_eq!(b.front.asked.lock().unwrap().len(), 4);
        // Locking loses nothing.
        assert!(!system(&b, "lock_screen").error && !system(&b, "display_off").error);
        // Their own words for it are no way around the question.
        let out = b.tools.call("everyday", &json!({"action":"keys","combo":"cmd+option+shift+q"}));
        assert!(out.error && b.front.asked.lock().unwrap().last().unwrap().contains("logs you out"), "{out:?}");
        assert_eq!(b.front.asked.lock().unwrap().len(), 5);
        std::fs::remove_dir_all(&b.dir).unwrap();
    }
}
