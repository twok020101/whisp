//! Who is at the other end of whisp's sockets. The files are closed to other accounts, but any
//! program that runs under this one could still connect and have whisp's engine act for it, with
//! the microphone, the screen and the keyboard that macOS gave to whisp and not to that program.
//!
//! So on a Mac the engine answers programs that carry whisp's own signature: the app, and the
//! `whisp` in a terminal. The agent's tools answer only what this whisp started itself.

use crate::os::UnixStream;
use crate::signer;

/// Whether the other end may tell whisp's engine what to do.
///
/// The program that started the engine always may: macOS counts the engine's rights as that
/// program's, so it gains nothing here. (It is Whisp.app, whose signature can't be checked any
/// more once an update has put a new one in its place.) Any other has to be signed like this one.
/// A whisp built on this Mac has no signature to compare, and other systems don't tie such rights
/// to a program.
pub fn may_command(conn: &UnixStream) -> bool {
    pid_of(conn) == Some(crate::os::parent_id()) || signer::ours().is_none_or(|ours| signer::of_peer(conn).as_ref() == Some(ours))
}

/// Whether the other end is this process or one that it started, at any remove.
pub fn started_by_us(conn: &UnixStream) -> bool {
    let me = std::process::id();
    let mut pid = pid_of(conn);
    // Longer than any real line of parents; a loop can't keep us here.
    for _ in 0..64 {
        match pid {
            Some(p) if p == me => return true,
            Some(p) if p > 1 => pid = parent(p),
            _ => return false,
        }
    }
    false
}

#[cfg(target_os = "macos")]
use mac::{parent, pid_of};
#[cfg(target_os = "macos")]
pub use mac::token;

#[cfg(target_os = "linux")]
fn pid_of(conn: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut who = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    let got = unsafe { libc::getsockopt(conn.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut who).cast(), &mut len) };
    (got == 0).then(|| who.pid.try_into().ok()).flatten()
}

#[cfg(target_os = "linux")]
fn parent(pid: u32) -> Option<u32> {
    // "12 (a name) S 7 …": the name may hold spaces and brackets.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(windows)]
fn pid_of(conn: &UnixStream) -> Option<u32> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{WSAIoctl, SIO_AF_UNIX_GETPEERPID};
    let (mut pid, mut got) = (0u32, 0u32);
    let failed = unsafe {
        WSAIoctl(conn.as_raw_socket() as _, SIO_AF_UNIX_GETPEERPID, std::ptr::null(), 0, (&raw mut pid).cast(), 4, &mut got, std::ptr::null_mut(), None)
    };
    (failed == 0 && pid != 0).then_some(pid)
}

/// Only the agent's tools ask, and the agent isn't on Windows yet.
#[cfg(windows)]
fn parent(_pid: u32) -> Option<u32> {
    None
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    // <sys/un.h>
    const SOL_LOCAL: i32 = 0;
    const LOCAL_PEERPID: i32 = 0x002;
    const LOCAL_PEERTOKEN: i32 = 0x006;

    fn option<T: Copy>(conn: &UnixStream, name: i32, mut value: T) -> Option<T> {
        let mut len = size_of::<T>() as libc::socklen_t;
        let got = unsafe { libc::getsockopt(conn.as_raw_fd(), SOL_LOCAL, name, (&raw mut value).cast::<c_void>(), &mut len) };
        (got == 0 && len as usize == size_of::<T>()).then_some(value)
    }

    /// The kernel's own word on who connected; a process number could be another's by now.
    pub fn token(conn: &UnixStream) -> Option<[u8; 32]> {
        option(conn, LOCAL_PEERTOKEN, [0u8; 32])
    }

    pub fn pid_of(conn: &UnixStream) -> Option<u32> {
        option(conn, LOCAL_PEERPID, 0i32)?.try_into().ok()
    }

    pub fn parent(pid: u32) -> Option<u32> {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        let got = unsafe { libc::proc_pidinfo(pid as i32, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
        (got == size).then_some(info.pbi_ppid)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::process::{Command, Stdio};

    #[test]
    fn a_program_is_known_by_who_started_it() {
        let dir = std::env::temp_dir().join(format!("whisp-peer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s");
        let listener = UnixListener::bind(&path).unwrap();
        let ours = UnixStream::connect(&path).unwrap();
        let (seen, _) = listener.accept().unwrap();
        assert!(started_by_us(&seen) && may_command(&seen));
        assert_eq!(pid_of(&seen), Some(std::process::id()));
        drop(ours);

        // A grandchild: a shell between it and us.
        let script = "import socket,sys,time; s=socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.recv(1)";
        let line = format!("python3 -c '{script}' '{}'; true", path.display());
        let mut child = Command::new("sh").args(["-c", &line]).stdin(Stdio::null()).spawn().unwrap();
        let (seen, _) = listener.accept().unwrap();
        assert_ne!(pid_of(&seen), Some(std::process::id()));
        assert!(started_by_us(&seen));
        // Our own parent is not one of ours.
        assert!(parent(std::process::id()).is_some_and(|p| p != std::process::id()));
        drop(seen);
        child.wait().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
