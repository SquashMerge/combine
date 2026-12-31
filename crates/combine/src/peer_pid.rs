//! Which process is at the other end of a socket. It belongs to the program and not to the library,
//! which forbids `unsafe`. `tests/peer_pid.rs` includes it by its path.

use std::io;
use std::os::unix::net::UnixStream;

/// The process at the other end of `stream`, by macOS's `LOCAL_PEERPID`.
#[cfg(target_os = "macos")]
pub fn peer_pid(stream: &UnixStream) -> io::Result<u32> {
    use std::os::fd::AsRawFd;

    let mut pid: libc::pid_t = 0;
    let size = size_of::<libc::pid_t>() as libc::socklen_t;
    let mut length = size;
    // SAFETY: `pid` and `length` are valid and writable for the call, `length` is the size of
    // `pid`, and `stream` keeps the descriptor open.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &mut length,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    match u32::try_from(pid) {
        Ok(pid) if pid > 0 && length == size => Ok(pid),
        _ => Err(io::Error::other("the answer isn't a process")),
    }
}

/// Only a Mac is set up from the app.
#[cfg(not(target_os = "macos"))]
pub fn peer_pid(_: &UnixStream) -> io::Result<u32> {
    Err(io::ErrorKind::Unsupported.into())
}
