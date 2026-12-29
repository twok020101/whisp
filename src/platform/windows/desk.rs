//! The keyboard, the windows and the programs of a Windows desktop.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_SUCCESS, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MAPVK_VSC_TO_VK_EX,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, EnumWindows, GetClassNameW, GetForegroundWindow, GetMessageW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, MessageBoxW,
    SetWindowsHookExW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, MB_ICONINFORMATION, MB_OK, MB_TOPMOST, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::platform::keys::{Listener, PcKeyboard};
use crate::platform::Hit;
use crate::shortcut::Shortcuts;

/// Written on the keys whisp presses itself, so that they are no shortcut of its own.
const OURS: usize = 0x7768_6973;

/// The Ctrl that Windows makes up beside AltGr. Nobody pressed it.
const ALTGR_CTRL: u32 = 0x21d;

/// Modifiers by Windows' name for them, and by the number `PcKeyboard` knows them under.
const MODIFIERS: [(u16, u16); 8] = [(0xa0, 42), (0xa1, 54), (0xa2, 29), (0xa3, 97), (0xa4, 56), (0xa5, 100), (0x5b, 125), (0x5c, 126)];

/// F13 to F20, which keyboards send in more than one way.
const F13: u16 = 0x7c;
const F20: u16 = 0x83;
const PC_F13: u16 = 183;

/// Where the numbers of keys that share theirs with another start (the arrows, the second Enter).
const EXTENDED: u16 = 0x100;

const CTRL: u16 = 0x11;
const SHIFT: u16 = 0x10;
const INSERT: u16 = 0x2d;
const V: u16 = 0x56;

/// Terminals that keep Ctrl+V for themselves and paste on Shift+Insert: Git Bash and Cygwin, PuTTY.
const SHIFT_INSERT: &[&str] = &["mintty", "PuTTY"];

/// How long pasting waits for a modifier that is still held down.
const LET_GO_WITHIN: Duration = Duration::from_millis(1_500);

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn from_wide(s: &[u16]) -> String {
    let end = s.iter().position(|c| *c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

/// A key as `PcKeyboard` numbers it, from Windows' name for it, its scan code, and whether that is
/// one of the codes a PC keyboard gives to two keys.
fn pc_key(vk: u16, scan: u16, extended: bool) -> u16 {
    if let Some((_, key)) = MODIFIERS.iter().find(|(v, _)| *v == vk) {
        return *key;
    }
    match vk {
        F13..=F20 => PC_F13 + (vk - F13),
        _ if extended => EXTENDED + scan,
        _ => scan,
    }
}

/// Whether a key is down now. None for keys whose name isn't known from the number.
fn is_down(key: u16) -> bool {
    let vk = MODIFIERS.iter().find(|(_, k)| *k == key).map_or_else(|| unsafe { MapVirtualKeyW(key.into(), MAPVK_VSC_TO_VK_EX) } as u16, |(v, _)| *v);
    vk_down(vk)
}

fn vk_down(vk: u16) -> bool {
    (unsafe { GetAsyncKeyState(vk.into()) }) < 0
}

thread_local! {
    /// The listener of this thread. Windows calls `hook` on the thread that asked for it.
    static KEYBOARD: RefCell<Option<(PcKeyboard, Listener)>> = const { RefCell::new(None) };
}

/// Called by Windows for every key, before the program in front gets it. Nothing is swallowed.
/// Windows drops a listener that takes its time, so this only takes note.
unsafe extern "system" fn hook(code: i32, message: WPARAM, event: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let e = unsafe { &*(event as *const KBDLLHOOKSTRUCT) };
        let down = match message as u32 {
            WM_KEYDOWN | WM_SYSKEYDOWN => Some(true),
            WM_KEYUP | WM_SYSKEYUP => Some(false),
            _ => None,
        };
        if let Some(down) = down.filter(|_| e.dwExtraInfo != OURS && e.scanCode != ALTGR_CTRL) {
            KEYBOARD.with_borrow_mut(|k| {
                if let Some((keyboard, listener)) = k {
                    // A program that presses keys may leave the scan code out.
                    let scan = if e.scanCode == 0 { unsafe { MapVirtualKeyW(e.vkCode, MAPVK_VK_TO_VSC) } } else { e.scanCode };
                    let key = pc_key(e.vkCode as u16, scan as u16, e.flags & LLKHF_EXTENDED != 0);
                    // A key let go while the screen was locked was never seen to go up, and every
                    // shortcut after it would have one modifier too many.
                    if down && keyboard.holds_modifier() {
                        keyboard.keep(|k| k == key || is_down(k));
                    }
                    let change = keyboard.on(key, down);
                    listener.on(change);
                }
            });
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, message, event) }
}

/// Runs the key listener on the current thread.
pub fn listen_shortcuts(shortcuts: Arc<Shortcuts>, tx: Sender<Hit>) -> Result<()> {
    KEYBOARD.set(Some((PcKeyboard::default(), Listener::new(shortcuts, tx))));
    let installed = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), GetModuleHandleW(std::ptr::null()), 0) };
    if installed.is_null() {
        bail!("Windows does not let whisp listen to the keyboard: {}", std::io::Error::last_os_error());
    }
    // The hook is called while this thread waits for messages, of which there are none.
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {}
    bail!("listening to the keyboard ended")
}

fn key_event(vk: u16, up: bool) -> INPUT {
    let ki = KEYBDINPUT {
        wVk: vk,
        wScan: unsafe { MapVirtualKeyW(vk.into(), MAPVK_VK_TO_VSC) } as u16,
        // Insert is one of two keys with its code; the other is on the number pad.
        dwFlags: if up { KEYEVENTF_KEYUP } else { 0 } | if vk == INSERT { 1 } else { 0 },
        time: 0,
        dwExtraInfo: OURS,
    };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }
}

/// Presses what pastes in the program in front.
pub fn press_paste() -> Result<()> {
    let asked = Instant::now();
    while MODIFIERS.iter().any(|(vk, _)| vk_down(*vk)) {
        if asked.elapsed() > LET_GO_WITHIN {
            bail!("a modifier key is still held down");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let front = class_name(unsafe { GetForegroundWindow() });
    let (modifier, key) = if SHIFT_INSERT.contains(&front.as_str()) { (SHIFT, INSERT) } else { (CTRL, V) };
    let keys = [key_event(modifier, false), key_event(key, false), key_event(key, true), key_event(modifier, true)];
    let sent = unsafe { SendInput(keys.len() as u32, keys.as_ptr(), size_of::<INPUT>() as i32) };
    if sent as usize != keys.len() {
        bail!("Windows did not take the key presses: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

fn class_name(window: HWND) -> String {
    let mut name = [0u16; 128];
    let len = unsafe { GetClassNameW(window, name.as_mut_ptr(), name.len() as i32) };
    from_wide(&name[..len.max(0) as usize])
}

/// A running program: its file's name, and the process that started it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub name: String,
    pub parent: u32,
}

/// Every process there is, by its number.
pub fn programs() -> HashMap<u32, Program> {
    let mut all = HashMap::new();
    let list = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if list == INVALID_HANDLE_VALUE {
        log::debug!("no list of programs: error {}", unsafe { GetLastError() });
        return all;
    }
    let mut p = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut more = unsafe { Process32FirstW(list, &mut p) };
    while more != 0 {
        all.insert(p.th32ProcessID, Program { name: from_wide(&p.szExeFile), parent: p.th32ParentProcessID });
        more = unsafe { Process32NextW(list, &mut p) };
    }
    unsafe { CloseHandle(list) };
    all
}

/// Every window on the desktop: the program it belongs to, and its title.
pub fn windows() -> Vec<(String, String)> {
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> i32 {
        if unsafe { IsWindowVisible(window) } != 0 {
            let mut title = [0u16; 512];
            let len = unsafe { GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32) };
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(window, &mut pid) };
            if len > 0 {
                let found = unsafe { &mut *(found as *mut Vec<(u32, String)>) };
                found.push((pid, from_wide(&title[..len as usize])));
            }
        }
        1
    }
    let mut found: Vec<(u32, String)> = Vec::new();
    unsafe { EnumWindows(Some(each), std::ptr::from_mut(&mut found) as LPARAM) };
    let programs = programs();
    found.into_iter().filter_map(|(pid, title)| Some((programs.get(&pid)?.name.clone(), title))).collect()
}

/// A text from the registry.
fn setting(root: HKEY, key: &str, value: &str) -> Option<String> {
    let mut text = [0u16; 64];
    let mut size = size_of_val(&text) as u32;
    let r = unsafe {
        RegGetValueW(root, wide(key).as_ptr(), wide(value).as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), text.as_mut_ptr().cast(), &mut size)
    };
    (r == ERROR_SUCCESS).then(|| from_wide(&text))
}

/// Whether Windows lets desktop apps use the microphone: a switch for the computer, one for the
/// user, and one for apps that are not from the Store. Off, a recording is silent.
pub fn mic_allowed() -> Option<bool> {
    const MICROPHONE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
    let desktop_apps = format!(r"{MICROPHONE}\NonPackaged");
    let set: Vec<String> = [(HKEY_LOCAL_MACHINE, MICROPHONE), (HKEY_CURRENT_USER, MICROPHONE), (HKEY_CURRENT_USER, &desktop_apps)]
        .into_iter()
        .filter_map(|(root, key)| setting(root, key, "Value"))
        .collect();
    (!set.is_empty()).then(|| !set.iter().any(|v| v == "Deny"))
}

/// A message over the other windows that stays until it is dismissed. It does not take the
/// keyboard: whoever is typing goes on typing. Returns once it is dismissed.
pub fn message(title: &str, body: &str) {
    unsafe { MessageBoxW(std::ptr::null_mut(), wide(body).as_ptr(), wide(title).as_ptr(), MB_OK | MB_ICONINFORMATION | MB_TOPMOST) };
}

/// The memory only this process uses, in bytes.
pub fn footprint_bytes() -> Option<u64> {
    let mut m = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb) };
    (ok != 0).then_some(m.PagefileUsage as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_the_numbers_linux_gives_them() {
        assert_eq!(pc_key(0xa3, 0x1d, true), 97, "right Ctrl");
        assert_eq!(pc_key(0xa2, 0x1d, false), 29, "left Ctrl");
        assert_eq!(pc_key(0xa5, 0x38, true), 100, "right Alt");
        assert_eq!(pc_key(0xa1, 0x36, true), 54, "right Shift, which Windows calls extended");
        assert_eq!(pc_key(0x5b, 0x5b, true), 125, "the Windows key");
        assert_eq!(pc_key(u16::from(b'M'), 0x32, false), 50);
        assert_eq!(pc_key(0x7b, 0x58, false), 88, "F12");
        assert_eq!(pc_key(0x7c, 0x64, false), 183, "F13");
        assert_eq!(pc_key(0x26, 0x48, true), 0x148, "the arrow, not 8 on the number pad");
    }

    #[test]
    fn whisp_finds_itself_among_the_programs() {
        let all = programs();
        let me = all.get(&std::process::id()).expect("this process");
        assert!(me.name.to_lowercase().starts_with("whisp"), "{}", me.name);
        assert!(all.contains_key(&me.parent), "and what started it");
        assert!(footprint_bytes().is_some_and(|b| b > 1_000_000));
    }
}
