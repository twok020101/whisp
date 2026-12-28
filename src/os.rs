//! The small things each system does its own way: sockets on this computer, files only you can
//! read, stopping a program together with everything it started, opening a folder. What needs the
//! system's own libraries (shortcuts, pasting, sound) is in `platform`.

use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

#[cfg(unix)]
pub use std::os::unix::net::{UnixListener, UnixStream};
// Windows has the same sockets (since Windows 10 1803), but Rust's standard library does not.
#[cfg(windows)]
pub use uds_windows::{UnixListener, UnixStream};

/// Keeps a file or socket to this user. On Windows whisp's files are in the user's own profile,
/// which Windows already closes to everyone but the user and administrators.
pub fn only_you(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
    }
    #[cfg(windows)]
    {
        std::fs::metadata(path).map(|_| ())
    }
}

/// Locks a file for as long as it is open, or for as long as this process lives. Others can go on
/// reading it.
pub fn lock(f: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        f.lock()
    }
    #[cfg(windows)]
    {
        lock_far_byte(f, windows_sys::Win32::Storage::FileSystem::LOCKFILE_EXCLUSIVE_LOCK)
    }
}

/// Locks a file unless someone else has. `shared`: together with others who only ask for that.
pub fn try_lock(f: &File, shared: bool) -> Result<(), TryLockError> {
    #[cfg(unix)]
    {
        if shared { f.try_lock_shared() } else { f.try_lock() }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
        use windows_sys::Win32::Storage::FileSystem::{LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY};
        lock_far_byte(f, LOCKFILE_FAIL_IMMEDIATELY | if shared { 0 } else { LOCKFILE_EXCLUSIVE_LOCK }).map_err(|e| {
            if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) { TryLockError::WouldBlock } else { TryLockError::Error(e) }
        })
    }
}

/// On Windows nobody else can read what is locked, and `File::lock` locks everything. This locks
/// one byte, further on than any file goes.
#[cfg(windows)]
fn lock_far_byte(f: &File, flags: u32) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::LockFileEx;
    use windows_sys::Win32::System::IO::OVERLAPPED;
    let mut place = OVERLAPPED::default();
    place.Anonymous.Anonymous.OffsetHigh = 0x7fff_ffff;
    if unsafe { LockFileEx(f.as_raw_handle(), flags, 0, 1, 0, &mut place) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The program called `name` in `dirs`, as typing it in a terminal would find it.
pub fn find_program(name: &str, dirs: impl IntoIterator<Item = std::path::PathBuf>) -> Option<std::path::PathBuf> {
    #[cfg(unix)]
    let (endings, runnable) = ([""], |p: &Path| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    });
    // npm's own launchers are .cmd files there.
    #[cfg(windows)]
    let (endings, runnable) = ([".exe", ".cmd", ".bat"], |p: &Path| p.is_file());
    dirs.into_iter().flat_map(|d| endings.map(|e| d.join(format!("{name}{e}")))).find(|p| runnable(p))
}

/// A program npm installed (`npm` itself too), which on Windows is a script that only starts by its
/// full name.
pub fn npm() -> Command {
    let path = std::env::var_os("PATH").unwrap_or_default();
    Command::new(find_program("npm", std::env::split_paths(&path)).unwrap_or_else(|| "npm".into()))
}

/// Starts the command apart from this terminal and its Ctrl+C, so [`stop_tree`] can end it with
/// everything it started.
pub fn on_its_own(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
    }
}

/// Ends a program started [`on_its_own`] and everything it started. `now` does not let them tidy up.
pub fn stop_tree(pid: u32, now: bool) {
    #[cfg(unix)]
    let mut cmd = {
        let mut c = Command::new("/bin/kill");
        c.args([if now { "-KILL" } else { "-TERM" }, "--", &format!("-{pid}")]);
        c
    };
    // Windows has no polite way to end a program without a window.
    #[cfg(windows)]
    let mut cmd = {
        let _ = now;
        let mut c = quiet("taskkill");
        c.args(["/T", "/F", "/PID", &pid.to_string()]);
        c
    };
    let _ = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status();
}

/// What the program with this process id is called, or None when there is none.
pub fn process_name(pid: u32) -> Option<String> {
    #[cfg(unix)]
    {
        let out = Command::new("ps").args(["-p", &pid.to_string(), "-o", "comm="]).output().ok()?;
        let name = String::from_utf8_lossy(&out.stdout).trim().rsplit('/').next().unwrap_or_default().to_owned();
        (!name.is_empty()).then_some(name)
    }
    #[cfg(windows)]
    {
        let filter = format!("PID eq {pid}");
        let out = quiet("tasklist").args(["/FI", &filter, "/NH", "/FO", "CSV"]).output().ok()?;
        // "whisp.exe","1234","Console","1","12,345 K"; without a match, a sentence and no quotes.
        let text = String::from_utf8_lossy(&out.stdout);
        let name = text.trim().strip_prefix('"')?.split('"').next()?;
        Some(name.trim_end_matches(".exe").to_owned())
    }
}

/// The process that started this one, as long as it runs.
pub fn parent_id() -> u32 {
    #[cfg(unix)]
    {
        std::os::unix::process::parent_id()
    }
    // Only Whisp.app asks.
    #[cfg(windows)]
    {
        0
    }
}

/// A command line for the system's own shell.
pub fn shell(line: &str) -> Command {
    #[cfg(unix)]
    {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", line]);
        c
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = quiet("cmd");
        // As typed: cmd reads quotes its own way, not the way Rust escapes them.
        c.raw_arg("/D /S /C \"").raw_arg(line).raw_arg("\"");
        c
    }
}

/// A console program that does not flash a window when whisp has none.
#[cfg(windows)]
pub fn quiet(program: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new(program);
    c.creation_flags(0x0800_0000);
    c
}

/// A text of the UI, which is written for the Mac, as this system would say it.
pub fn here(text: &str) -> std::borrow::Cow<'_, str> {
    if cfg!(target_os = "macos") {
        return text.into();
    }
    elsewhere(text)
}

fn elsewhere(text: &str) -> std::borrow::Cow<'_, str> {
    const WORDS: [(&str, &str); 6] = [
        ("this Mac", "this computer"),
        ("the Mac", "the computer"),
        ("a Mac", "a computer"),
        ("for macOS", "for your computer"),
        ("macOS", "the system"),
        ("Finder", "the file manager"),
    ];
    WORDS.iter().filter(|(mac, _)| text.contains(mac)).fold(text.into(), |t, (mac, here)| t.replace(mac, here).into())
}

/// Opens a file or folder in the app the user has for it.
pub fn open(path: &Path) {
    start(if cfg!(target_os = "macos") {
        opener("open", &[], path)
    } else if cfg!(windows) {
        opener("explorer", &[], path)
    } else {
        opener("xdg-open", &[], path)
    });
}

/// Shows a file in its folder.
pub fn reveal(path: &Path) {
    if cfg!(target_os = "macos") {
        return start(opener("open", &["-R"], path));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("explorer");
        c.raw_arg(format!("/select,\"{}\"", path.display()));
        return start(c);
    }
    #[cfg(not(windows))]
    open(path.parent().unwrap_or(path));
}

/// Opens a settings file in a text editor.
pub fn edit(path: &Path) {
    start(if cfg!(target_os = "macos") {
        opener("open", &["-t"], path)
    } else if cfg!(windows) {
        opener("notepad", &[], path)
    } else {
        opener("xdg-open", &[], path)
    });
}

fn opener(program: &str, args: &[&str], path: &Path) -> Command {
    let mut c = Command::new(program);
    c.args(args).arg(path);
    c
}

/// Starts it and leaves it: nothing it prints lands on whisp's own screen.
fn start(mut cmd: Command) {
    if let Err(e) = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        log::warn!("could not start {}: {e}", cmd.get_program().to_string_lossy());
    }
}

/// Windows' own `tar` reads and writes zip files too; another one that is found first (Git's) doesn't.
pub fn tar() -> Command {
    let own = std::env::var_os("SystemRoot").filter(|_| cfg!(windows)).map(|root| Path::new(&root).join(r"System32\tar.exe"));
    Command::new(own.unwrap_or_else(|| "tar".into()))
}

/// Makes `zip` out of `folder`, which stays the zip's top folder.
pub fn zip_folder(folder: &Path, zip: &Path) -> io::Result<std::process::ExitStatus> {
    if cfg!(target_os = "macos") {
        return Command::new("ditto").args(["-c", "-k", "--keepParent"]).arg(folder).arg(zip).status();
    }
    let (parent, name) = (folder.parent().unwrap_or(folder), folder.file_name().unwrap_or_default());
    if cfg!(windows) {
        return tar().arg("-a").arg("-cf").arg(zip).arg("-C").arg(parent).arg(name).status();
    }
    Command::new("zip").arg("-qr").arg(zip).arg(name).current_dir(parent).status()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_program_has_a_name_and_a_finished_one_has_none() {
        let name = process_name(std::process::id()).expect("this test runs");
        assert!(name.starts_with("whisp"), "{name}");
        let mut child = shell("exit 0").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert!(process_name(pid).is_none_or(|n| !n.starts_with("whisp")));
    }

    #[test]
    fn a_locked_file_can_be_read() {
        let path = std::env::temp_dir().join(format!("whisp-lock-{}", std::process::id()));
        std::fs::write(&path, "words").unwrap();
        let (held, other) = (File::open(&path).unwrap(), File::open(&path).unwrap());
        lock(&held).unwrap();
        assert!(matches!(try_lock(&other, true), Err(TryLockError::WouldBlock)));
        assert!(matches!(try_lock(&other, false), Err(TryLockError::WouldBlock)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "words");
        drop(held);
        assert!(try_lock(&other, true).is_ok());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_shell_reads_quotes() {
        let out = shell("echo \"two words\"").output().unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("two words"));
        assert_eq!(shell("exit 3").status().unwrap().code(), Some(3));
    }

    #[test]
    fn a_program_is_found_by_its_plain_name() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        let found = find_program(shell, std::env::split_paths(&path)).unwrap();
        assert_eq!(found.file_stem().unwrap().to_string_lossy().to_lowercase(), shell);
        assert_eq!(find_program("no-such-program-here", std::env::split_paths(&path)), None);
    }

    #[test]
    fn sockets_carry_lines_both_ways() {
        use std::io::{BufRead, BufReader, Write};
        let path = std::env::temp_dir().join(format!("whisp-os-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        only_you(&path).unwrap();
        let there = std::thread::spawn(move || {
            let (conn, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(conn.try_clone().unwrap()).read_line(&mut line).unwrap();
            let mut conn = conn;
            writeln!(conn, "got {}", line.trim()).unwrap();
        });
        let mut conn = UnixStream::connect(&path).unwrap();
        writeln!(conn, "hello").unwrap();
        let mut line = String::new();
        BufReader::new(conn).read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "got hello");
        there.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }
}
