//! Which process is at the other end of a socket, and which program a process runs. It belongs to the
//! program and not to the library, which forbids `unsafe`. `tests/peer_pid.rs` and
//! `tests/setup_remove.rs` include it by its path.

use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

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

/// The file of the program that the process `pid` runs, however it was started. `ESRCH` when there is
/// no such process.
#[cfg(target_os = "macos")]
pub fn program_of(pid: u32) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;

    let pid = libc::pid_t::try_from(pid).map_err(io::Error::other)?;
    let mut path = vec![0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `path` is valid and writable for its length, which the call is given.
    let length = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    match usize::try_from(length) {
        Ok(length) if length > 0 => {
            path.truncate(length);
            Ok(std::ffi::OsString::from_vec(path).into())
        }
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(not(target_os = "macos"))]
pub fn program_of(_: u32) -> io::Result<PathBuf> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Only a Mac is set up from the app.
#[cfg(not(target_os = "macos"))]
pub fn peer_pid(_: &UnixStream) -> io::Result<u32> {
    Err(io::ErrorKind::Unsupported.into())
}
