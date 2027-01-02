//! The two commands, and the order of one test.

mod inbox;
mod sweep;
mod test;

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use crate::folder;
use crate::run::note;

/// The daemon's end closed, or it said something wrong.
const USAGE: u8 = 2;

/// What ends a test by itself.
#[derive(Debug, Clone, Copy)]
struct Limits {
    idle: Duration,
    total: Duration,
    settle: Duration,
    look: Duration,
    /// How long the daemon may take to read one frame.
    write: Duration,
    log: u64,
    free: u64,
}

const LIMITS: Limits = Limits {
    idle: Duration::from_secs(600),
    total: Duration::from_secs(3600),
    settle: Duration::from_secs(3),
    look: Duration::from_secs(5),
    write: Duration::from_secs(10),
    log: 200_000_000,
    free: 15_000_000_000,
};

pub fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [command, flag, folder] = args.as_slice() else {
        return usage();
    };
    let folder = PathBuf::from(folder);
    if flag != "--folder" || !folder.is_absolute() {
        return usage();
    }
    if command == "run" {
        // The real path is the one that Apple's programs get.
        let folder = match folder::resolve(&folder) {
            Ok(folder) => folder,
            Err(error) => {
                note(format_args!("{}: {error}", folder.display()));
                return ExitCode::from(USAGE);
            }
        };
        if !is_plain(&folder) {
            note(format_args!(
                "{}: a phone's folder can't have a space or another unusual letter in its path",
                folder.display()
            ));
            return ExitCode::from(USAGE);
        }
        test::run(&folder, limits())
    } else if command == "sweep" {
        sweep::run(&folder)
    } else {
        usage()
    }
}

/// Some of Apple's programs in a phone take their folder's path from a URL as it stands. Where a URL has
/// `%20` for a space they write to another folder of that name, next to ours, which nobody deletes.
fn is_plain(folder: &Path) -> bool {
    folder
        .as_os_str()
        .as_bytes()
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || b"/-._~".contains(byte))
}

fn usage() -> ExitCode {
    note(format_args!(
        "started by combined: combine-try run|sweep --folder FOLDER"
    ));
    ExitCode::from(USAGE)
}

#[cfg(not(feature = "test-support"))]
fn limits() -> Limits {
    LIMITS
}

/// `idle=ms,total=ms,log=bytes,…` of a test.
#[cfg(feature = "test-support")]
fn limits() -> Limits {
    let mut limits = LIMITS;
    let given = std::env::var("COMBINE_TRY_LIMITS").unwrap_or_default();
    for (name, value) in given.split(',').filter_map(|part| part.split_once('=')) {
        let Ok(value) = value.parse() else { continue };
        let time = Duration::from_millis(value);
        match name {
            "idle" => limits.idle = time,
            "total" => limits.total = time,
            "settle" => limits.settle = time,
            "look" => limits.look = time,
            "write" => limits.write = time,
            "log" => limits.log = value,
            "free" => limits.free = value,
            _ => {}
        }
    }
    limits
}
