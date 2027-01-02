//! Which process is at the other end of a socket, which program a process runs, and a process's parent
//! and its arguments. It belongs to the program and not to the library, which forbids `unsafe`.
//! `tests/peer_pid.rs` and `tests/setup_remove.rs` include it by its path.

use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use combine_cli::ancestry::Program;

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

/// The parent of the process `pid` and its program. The system tells the arguments of this user's
/// processes only, so another's has just its name.
#[cfg(target_os = "macos")]
pub fn parent_and_program(pid: u32) -> io::Result<(u32, Program)> {
    let pid = libc::pid_t::try_from(pid).map_err(io::Error::other)?;
    // SAFETY: the struct holds integers and arrays of them, for which zeros are valid.
    let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_bsdshortinfo>() as libc::c_int;
    // SAFETY: `info` is valid and writable for `size` bytes, which the call is given.
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDT_SHORTBSDINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    if read != size {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `geteuid` only reads this process's user.
    let user = unsafe { libc::geteuid() };
    let program = match arguments(pid) {
        Ok(args) => Program::Args(args),
        Err(_) if info.pbsi_uid != user => {
            let name = info.pbsi_comm.iter().map(|&byte| byte as u8);
            let name: Vec<u8> = name.take_while(|&byte| byte != 0).collect();
            Program::Name(String::from_utf8_lossy(&name).into_owned())
        }
        Err(error) => return Err(error),
    };
    Ok((info.pbsi_ppid, program))
}

#[cfg(target_os = "macos")]
fn arguments(pid: libc::pid_t) -> io::Result<Vec<String>> {
    let mut largest = [0_u8; size_of::<libc::c_int>()];
    read_system(&mut [libc::CTL_KERN, libc::KERN_ARGMAX], &mut largest)?;
    let largest = libc::c_int::from_ne_bytes(largest);
    let mut bytes = vec![0_u8; usize::try_from(largest).map_err(io::Error::other)?];
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let length = read_system(&mut name, &mut bytes)?;
    listed(&bytes[..length]).ok_or_else(|| io::Error::other("the arguments aren't all there"))
}

/// The arguments in what `KERN_PROCARGS2` has of a process: how many they are, the program's path,
/// zeros, and then the arguments, each with a zero after it. `None` unless all of them are there.
#[cfg(target_os = "macos")]
pub fn listed(bytes: &[u8]) -> Option<Vec<String>> {
    let (count, rest) = bytes.split_first_chunk()?;
    let count = usize::try_from(libc::c_int::from_ne_bytes(*count)).ok()?;
    let path = rest.iter().position(|&byte| byte == 0)?;
    let zeros = rest[path..].iter().position(|&byte| byte != 0)?;
    let args: Vec<String> = rest[path + zeros..]
        .split_inclusive(|&byte| byte == 0)
        .take(count)
        .map_while(|arg| arg.strip_suffix(&[0]))
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect();
    (count > 0 && args.len() == count).then_some(args)
}

/// `sysctl` of `name` into `into`, and how many bytes it wrote.
#[cfg(target_os = "macos")]
fn read_system(name: &mut [libc::c_int], into: &mut [u8]) -> io::Result<usize> {
    let mut length = into.len();
    // SAFETY: `name` and `into` are valid for the lengths given with them, `length` is writable, and
    // nothing is set.
    let result = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            name.len() as libc::c_uint,
            into.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(length)
}

/// As on a Mac, from `/proc`, which tells every process's arguments but those of one that has ended
/// and is still listed.
#[cfg(target_os = "linux")]
pub fn parent_and_program(pid: u32) -> io::Result<(u32, Program)> {
    let stat = std::fs::read(format!("/proc/{pid}/stat"))?;
    let stat = String::from_utf8_lossy(&stat);
    // `<pid> (<name>) <state> <parent> ...`, where the name may hold anything.
    let parent = stat
        .rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse().ok())
        .ok_or_else(|| io::Error::other("the answer isn't a process"))?;
    let args = std::fs::read(format!("/proc/{pid}/cmdline"))?;
    if args.is_empty() {
        return Err(io::Error::other("the process has no arguments"));
    }
    let args = args.strip_suffix(&[0]).unwrap_or(&args);
    let args = args.split(|&byte| byte == 0);
    let args = args.map(|arg| String::from_utf8_lossy(arg).into_owned());
    Ok((parent, Program::Args(args.collect())))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn parent_and_program(_: u32) -> io::Result<(u32, Program)> {
    Err(io::ErrorKind::Unsupported.into())
}
