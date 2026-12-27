//! The loop that keeps one file current, shared by the settings.json and trust.json watches
//! (SPEC.md, Data sources).
//!
//! A notify watch on the file's folder, a check of the file's identity every [`CHECK`] and a
//! re-read on a deadline of its own each notice a change, including a rename over the file. The
//! check is what bounds how late a change is read: on macOS the watch's events come through
//! `fseventsd`, which under heavy file activity elsewhere on the host delivers them minutes late
//! (#320, #329). The watch only makes a change show sooner than the next check; the timed
//! re-read catches what neither shows, such as a change that kept the file's identity.

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Weak;
use std::time::{Duration, Instant};

/// How often the file's identity is checked, so a change the watch reports late or never is read
/// within about this long.
pub(super) const CHECK: Duration = Duration::from_secs(1);

/// What a stat of a path found: enough to tell a write, a rename over it or a removal from what
/// was there before, without reading it. A write changes the modification time, a rename over
/// the file its inode, and either one the change time, which a program can't set back.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Stamp {
    Missing,
    Failed(io::ErrorKind),
    Found {
        dev: u64,
        ino: u64,
        len: u64,
        modified: (i64, i64),
        changed: (i64, i64),
        /// A directory, not a file or a symlink: only a real directory is looked into.
        dir: bool,
    },
}

impl Stamp {
    /// What a stat that was already made found.
    pub(super) fn of(found: &io::Result<std::fs::Metadata>) -> Stamp {
        match found {
            Ok(metadata) => Stamp::Found {
                dev: metadata.dev(),
                ino: metadata.ino(),
                len: metadata.len(),
                modified: (metadata.mtime(), metadata.mtime_nsec()),
                changed: (metadata.ctime(), metadata.ctime_nsec()),
                dir: metadata.is_dir(),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => Stamp::Missing,
            Err(error) => Stamp::Failed(error.kind()),
        }
    }

    /// Stats `path`, following a symlink as a read through the path does.
    pub(super) fn follow(path: &Path) -> Stamp {
        Stamp::of(&std::fs::metadata(path))
    }

    /// Stats `path` itself: a symlink is stamped as the link, not as what it names.
    pub(super) fn lstat(path: &Path) -> Stamp {
        Stamp::of(&std::fs::symlink_metadata(path))
    }

    /// Whether the stat found a directory. Stamped with [`Stamp::lstat`], a symlink to one is
    /// no directory.
    pub(super) fn is_dir(&self) -> bool {
        matches!(self, Stamp::Found { dir: true, .. })
    }

    /// What is at the path, and which one: the device and inode, without the times or size.
    pub(super) fn identity(&self) -> Stamp {
        match self {
            Stamp::Found { dev, ino, dir, .. } => Stamp::Found {
                dev: *dev,
                ino: *ino,
                len: 0,
                modified: (0, 0),
                changed: (0, 0),
                dir: *dir,
            },
            other => other.clone(),
        }
    }
}

/// What keeps a watch reporting; dropping it ends the watch.
pub(super) type Armed = Box<dyn Send>;

/// Reads the file at `path` through `read` when the watch reports an event on `events`, when a
/// check every [`CHECK`] finds its identity changed since the last read, and every `reread`
/// whatever happened, so a steady stream of events neither starves nor postpones the timed
/// re-read. `arm` arms the watch, which sends a unit on `events` for each event; a watch that
/// failed to arm is tried again at each timed re-read, and the file is read once it arms.
/// `ready` is told once the first attempt to arm has been made and, when it armed, the file
/// read. Ends when `owner` is dropped.
pub(super) fn watch_loop<T>(
    owner: Weak<T>,
    path: &Path,
    reread: Duration,
    events: &mpsc::Receiver<()>,
    mut arm: impl FnMut() -> Option<Armed>,
    read: impl Fn(&T),
    mut ready: Option<mpsc::Sender<()>>,
) {
    let mut watch: Option<Armed> = None;
    let mut arm_due = true;
    // The file as it was just before the last read; None until the thread's first read.
    let mut seen: Option<Stamp> = None;
    let mut deadline = Instant::now() + reread;
    loop {
        let mut due = false;
        if watch.is_none() && arm_due {
            arm_due = false;
            watch = arm();
            // Whatever changed before the watch was armed.
            due = watch.is_some();
        }
        if !due {
            if let Some(ready) = ready.take() {
                let _ = ready.send(());
            }
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .min(CHECK);
            match events.recv_timeout(wait) {
                Ok(()) => due = true,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if Instant::now() >= deadline {
                deadline = Instant::now() + reread;
                arm_due = true;
                due = true;
            }
        }
        if owner.strong_count() == 0 {
            return;
        }
        // Taken before the read, so a change landing during the read is seen by the next check.
        let now = Stamp::follow(path);
        due |= seen.as_ref() != Some(&now);
        if !due {
            continue;
        }
        seen = Some(now);
        let Some(owner) = owner.upgrade() else {
            return;
        };
        read(&owner);
    }
}
