//! Reads the host's settings.json and keeps it current (SPEC.md, Data sources).
//!
//! The file is read whole, strictly, through [`parse_host_settings`]. A notify watch on its
//! folder, a check of the file's identity every second and a re-read every 30 s notice a change,
//! including a rename over the file. The check is what bounds how late a change, such as a
//! revoked approval, takes effect: on macOS the watch's events come through `fseventsd`, which
//! under heavy file activity elsewhere on the host delivers them minutes late (#320). A file
//! that is invalid or can't be read keeps the last good settings; a missing one empties them.
//! One line is logged each time the bytes change, with the path, the error kind and its detail,
//! and never any of the file's text.

use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher};

use crate::model::{
    parse_host_settings, EntryState, HostSettings, SettingsError, SettingsErrorKind,
    SETTINGS_MAX_BYTES,
};
use crate::ports::{SettingsSnapshot, SettingsState, SettingsWatch};

/// How often the file is read again even when the watch reported nothing, and a watch that
/// failed to arm is tried again.
const REREAD: Duration = Duration::from_secs(30);

/// How often the file's identity is checked, so a change the watch reports late or never is read
/// within about this long.
const CHECK: Duration = Duration::from_secs(1);

/// What one read of the file found, as compared with the read before.
#[derive(PartialEq, Eq)]
enum Found {
    Missing,
    Unreadable(String),
    Bytes(Vec<u8>),
}

struct Current {
    snapshot: SettingsSnapshot,
    last: Option<Found>,
    /// A valid file was loaded at some point.
    loaded_once: bool,
}

struct Inner {
    path: PathBuf,
    log: Arc<dyn Fn(&str) + Send + Sync>,
    current: Mutex<Current>,
}

/// settings.json, read and watched.
pub struct FsSettingsWatch {
    inner: Arc<Inner>,
}

impl FsSettingsWatch {
    /// Reads `path` and watches it, logging to stderr.
    pub fn start(path: PathBuf) -> FsSettingsWatch {
        FsSettingsWatch::start_with_log(path, Arc::new(|line: &str| eprintln!("combined: {line}")))
    }

    /// Reads `path` once, then watches it from the `combined-settings` thread.
    pub fn start_with_log(path: PathBuf, log: Arc<dyn Fn(&str) + Send + Sync>) -> FsSettingsWatch {
        FsSettingsWatch::start_inner(path, log, arm, None)
    }

    /// [`FsSettingsWatch::start_with_log`] with a watch that is armed but never reports an event,
    /// as when `fseventsd` holds the events back. Returns once the thread has armed it and read
    /// the file, so a change made after this returns can only be seen by the thread's own checks.
    #[cfg(feature = "test-support")]
    pub fn start_without_events(
        path: PathBuf,
        log: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> FsSettingsWatch {
        let (ready_tx, ready_rx) = mpsc::channel();
        let deaf: ArmFn = |_, _| Some(Box::new(()));
        let watch = FsSettingsWatch::start_inner(path, log, deaf, Some(ready_tx));
        let _ = ready_rx.recv();
        watch
    }

    fn start_inner(
        path: PathBuf,
        log: Arc<dyn Fn(&str) + Send + Sync>,
        arm: ArmFn,
        ready: Option<mpsc::Sender<()>>,
    ) -> FsSettingsWatch {
        let watch = FsSettingsWatch::unwatched(path, log);
        let weak = Arc::downgrade(&watch.inner);
        // A thread that won't spawn leaves the settings as read at start.
        let _ = thread::Builder::new()
            .name("combined-settings".to_string())
            .spawn(move || watch_loop(weak, arm, ready));
        watch
    }

    /// Reads `path` once and starts no thread: [`FsSettingsWatch::reread`] is the only way to
    /// see a change.
    pub fn unwatched(path: PathBuf, log: Arc<dyn Fn(&str) + Send + Sync>) -> FsSettingsWatch {
        let watch = FsSettingsWatch {
            inner: Arc::new(Inner {
                path,
                log,
                current: Mutex::new(Current {
                    snapshot: SettingsSnapshot::missing(),
                    last: None,
                    loaded_once: false,
                }),
            }),
        };
        watch.reread();
        watch
    }

    /// Reads the file again and applies what it holds.
    pub fn reread(&self) {
        self.inner.reread();
    }
}

impl SettingsWatch for FsSettingsWatch {
    fn current(&self) -> SettingsSnapshot {
        self.inner.lock().snapshot.clone()
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, Current> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reread(&self) {
        let read = read_file(&self.path);
        let line = {
            let mut current = self.lock();
            if current.last.as_ref() == Some(&read) {
                return;
            }
            let line = self.apply(&mut current, &read);
            current.last = Some(read);
            line
        };
        if let Some(line) = line {
            (self.log)(&line);
        }
    }

    /// Applies one read to `current` and returns the line to log, if any.
    fn apply(&self, current: &mut Current, read: &Found) -> Option<String> {
        let path = self.path.display();
        let failure = match read {
            Found::Missing => {
                let was_loaded = current.loaded_once;
                let changed = current.snapshot.state != SettingsState::Missing;
                if changed {
                    current.snapshot = SettingsSnapshot {
                        settings: Arc::new(HostSettings::empty()),
                        state: SettingsState::Missing,
                        generation: current.snapshot.generation + 1,
                    };
                }
                current.loaded_once = false;
                return was_loaded
                    .then(|| format!("{path} is gone; no CLI source runs until it is back"));
            }
            Found::Unreadable(detail) => SettingsError {
                kind: SettingsErrorKind::Unreadable,
                detail: detail.clone(),
            },
            Found::Bytes(bytes) if bytes.len() > SETTINGS_MAX_BYTES => SettingsError {
                kind: SettingsErrorKind::TooLarge,
                detail: format!("settings.json is over {SETTINGS_MAX_BYTES} bytes; the limit is {SETTINGS_MAX_BYTES}"),
            },
            Found::Bytes(bytes) => match std::str::from_utf8(bytes) {
                Err(_) => SettingsError {
                    kind: SettingsErrorKind::Json,
                    detail: "settings.json isn't valid UTF-8".to_string(),
                },
                Ok(text) => match parse_host_settings(text) {
                    Ok(settings) => {
                        let sources = settings.entries().len();
                        let approved = settings
                            .entries()
                            .iter()
                            .filter(|entry| settings.state(entry) == EntryState::Approved)
                            .count();
                        current.snapshot = SettingsSnapshot {
                            settings: Arc::new(settings),
                            state: SettingsState::Loaded,
                            generation: current.snapshot.generation + 1,
                        };
                        current.loaded_once = true;
                        return Some(format!(
                            "{path} loaded: {sources} CLI sources, {approved} approved"
                        ));
                    }
                    Err(error) => error,
                },
            },
        };
        let line = format!(
            "{path} can't be used ({}): {}; CLI sources keep the last good allowlist",
            failure.kind.as_str(),
            failure.detail
        );
        current.snapshot.state = SettingsState::Invalid(failure);
        Some(line)
    }
}

/// Reads at most [`SETTINGS_MAX_BYTES`] + 1 bytes of the file at `path`.
fn read_file(path: &Path) -> Found {
    let unreadable = |kind: io::ErrorKind| {
        Found::Unreadable(format!("settings.json couldn't be read ({kind:?})"))
    };
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return unreadable(io::ErrorKind::InvalidInput),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Found::Missing,
        Err(error) => return unreadable(error.kind()),
    }
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Found::Missing,
        Err(error) => return unreadable(error.kind()),
    };
    let mut bytes = Vec::new();
    match file
        .take(SETTINGS_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
    {
        Ok(_) => Found::Bytes(bytes),
        Err(error) => unreadable(error.kind()),
    }
}

/// What a stat of the file found: enough to tell a write, a rename over it or a removal from
/// the file a read saw, without reading it. A write changes the modification time, a rename over
/// the file its inode, and either one the change time.
#[derive(Debug, PartialEq, Eq)]
enum Stamp {
    Missing,
    Failed(io::ErrorKind),
    File {
        dev: u64,
        ino: u64,
        len: u64,
        modified: (i64, i64),
        changed: (i64, i64),
    },
}

/// Stats the file at `path`, following a symlink as the read does.
fn stamp(path: &Path) -> Stamp {
    match std::fs::metadata(path) {
        Ok(metadata) => Stamp::File {
            dev: metadata.dev(),
            ino: metadata.ino(),
            len: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Stamp::Missing,
        Err(error) => Stamp::Failed(error.kind()),
    }
}

/// What keeps a watch reporting; dropping it ends the watch.
type Armed = Box<dyn Send>;

/// Arms a watch on the folder of `path` that sends a unit for each event, or None when it can't.
type ArmFn = fn(&Path, &mpsc::Sender<()>) -> Option<Armed>;

/// Arms a non-recursive watch on the file's folder, sending a unit for each event. A bare file
/// name's folder is `.`, as in `wiring::config::config_dir`.
fn arm(path: &Path, events: &mpsc::Sender<()>) -> Option<Armed> {
    let folder = match path.parent()? {
        parent if parent.as_os_str().is_empty() => Path::new("."),
        parent => parent,
    };
    let events = events.clone();
    let mut watcher = notify::recommended_watcher(move |_: notify::Result<notify::Event>| {
        let _ = events.send(());
    })
    .ok()?;
    watcher.watch(folder, RecursiveMode::NonRecursive).ok()?;
    Some(Box::new(watcher))
}

/// Reads the file when the watch reports an event, when a check every [`CHECK`] finds its
/// identity changed since the last read, and every [`REREAD`] whatever happened, so a steady
/// stream of events neither starves nor postpones the timed re-read. A watch that failed to arm
/// is tried again at each timed re-read. `ready` is told once the first attempt to arm has been
/// made and, when it armed, the file read.
fn watch_loop(inner: Weak<Inner>, arm: ArmFn, mut ready: Option<mpsc::Sender<()>>) {
    let Some(path) = inner.upgrade().map(|inner| inner.path.clone()) else {
        return;
    };
    let (events_tx, events_rx) = mpsc::channel();
    let mut watch: Option<Armed> = None;
    let mut arm_due = true;
    // The file as it was just before the last read; None until the thread's first read.
    let mut seen: Option<Stamp> = None;
    let mut deadline = Instant::now() + REREAD;
    loop {
        let mut due = false;
        if watch.is_none() && arm_due {
            arm_due = false;
            watch = arm(&path, &events_tx);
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
            match events_rx.recv_timeout(wait) {
                Ok(()) => due = true,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if Instant::now() >= deadline {
                deadline = Instant::now() + REREAD;
                arm_due = true;
                due = true;
            }
        }
        if inner.strong_count() == 0 {
            return;
        }
        // Taken before the read, so a change landing during the read is seen by the next check.
        let now = stamp(&path);
        due |= seen.as_ref() != Some(&now);
        if !due {
            continue;
        }
        seen = Some(now);
        let Some(inner) = inner.upgrade() else {
            return;
        };
        inner.reread();
    }
}
