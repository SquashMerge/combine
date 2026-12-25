//! The Tracker's items on disk, in one file of the data directory with mode 0600.
//!
//! One thread writes, always the newest state, so quick changes make few writes and the daemon
//! never waits for the disk. A write that fails is tried again each [`RETRY_EVERY`], and once
//! more when the store is dropped. A symlink in the file's place is neither read nor replaced, and
//! a file that can't be used is moved aside before anything is written.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::file_store::{read_bounded, Bounded};
use super::safe_write::write_atomic;
use crate::core::{decode_items, encode_items};
use crate::model::TrackerItem;
use crate::ports::TrackerStore;

/// Well above what the items may encode to.
const READ_MAX_BYTES: usize = 2 << 20;

const RETRY_EVERY: Duration = Duration::from_secs(1);

/// Takes a line for the daemon's log. No line has any text of an item.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// Dropping the store waits for the newest state to be written.
pub struct FsTrackerStore {
    path: PathBuf,
    log: Log,
    /// The file can't be used and is still in its place.
    unmoved: Arc<AtomicBool>,
    states: Option<Sender<Vec<TrackerItem>>>,
    writer: Option<JoinHandle<()>>,
}

impl FsTrackerStore {
    pub fn new(path: PathBuf) -> Self {
        FsTrackerStore::with_log(path, Arc::new(|line| eprintln!("combined: {line}")))
    }

    pub fn with_log(path: PathBuf, log: Log) -> Self {
        let (states, queued) = mpsc::channel();
        let unmoved = Arc::new(AtomicBool::new(false));
        let file = TrackerFile {
            path: path.clone(),
            unmoved: Arc::clone(&unmoved),
        };
        let say = Arc::clone(&log);
        let writer = thread::spawn(move || write_newest(&file, &say, &queued));
        FsTrackerStore {
            path,
            log,
            unmoved,
            states: Some(states),
            writer: Some(writer),
        }
    }

    /// Moves a file that can't be used out of the way. While that fails nothing is written, which
    /// would lose it.
    fn set_aside(&self, why: &str) {
        let aside = aside(&self.path);
        match fs::rename(&self.path, &aside) {
            Ok(()) => (self.log)(&format!(
                "the tracker starts empty: {why}; its file is kept as {}",
                aside.display()
            )),
            Err(error) => {
                self.unmoved.store(true, Ordering::SeqCst);
                (self.log)(&format!(
                    "the tracker starts empty: {why}; it isn't saved until its file can be renamed: {error}"
                ));
            }
        }
    }
}

impl Drop for FsTrackerStore {
    fn drop(&mut self) {
        self.states = None;
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

impl TrackerStore for FsTrackerStore {
    fn load(&self) -> Vec<TrackerItem> {
        let why = match read_bounded(&self.path, READ_MAX_BYTES) {
            Ok(Bounded::Bytes(bytes)) => match decode_items(&bytes) {
                Ok(items) => return items,
                Err(why) => why,
            },
            Ok(Bounded::TooLarge(size)) => format!("it is {size} bytes"),
            Ok(Bounded::NotRegular) => {
                (self.log)(
                    "the tracker starts empty and isn't saved: its file isn't a regular file",
                );
                return Vec::new();
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Vec::new(),
            Err(error) => error.to_string(),
        };
        self.set_aside(&why);
        Vec::new()
    }

    fn put(&self, items: &[TrackerItem]) {
        let sent = self
            .states
            .as_ref()
            .is_some_and(|states| states.send(items.to_vec()).is_ok());
        if !sent {
            (self.log)("the tracker's writer has stopped; its items aren't saved");
        }
    }
}

/// Where the writer writes.
struct TrackerFile {
    path: PathBuf,
    unmoved: Arc<AtomicBool>,
}

/// Where a file that can't be used goes.
fn aside(path: &Path) -> PathBuf {
    path.with_extension("unreadable.json")
}

fn write_newest(file: &TrackerFile, log: &Log, states: &Receiver<Vec<TrackerItem>>) {
    let mut unsaved: Option<Vec<TrackerItem>> = None;
    let mut failing = false;
    loop {
        let next = match unsaved {
            None => states.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(_) => states.recv_timeout(RETRY_EVERY),
        };
        let ended = next == Err(RecvTimeoutError::Disconnected);
        if let Ok(state) = next {
            unsaved = Some(states.try_iter().last().unwrap_or(state));
        }
        if let Some(items) = &unsaved {
            match file.write(items) {
                Ok(()) => {
                    unsaved = None;
                    failing = false;
                }
                Err(error) => {
                    if !failing {
                        log(&format!("cannot save the tracker: {error}"));
                    }
                    failing = true;
                }
            }
        }
        if ended {
            return;
        }
    }
}

impl TrackerFile {
    fn write(&self, items: &[TrackerItem]) -> io::Result<()> {
        match fs::symlink_metadata(&self.path) {
            Ok(meta) if !meta.is_file() => {
                return Err(io::Error::other("its file isn't a regular file"))
            }
            Ok(_) if self.unmoved.load(Ordering::SeqCst) => {
                fs::rename(&self.path, aside(&self.path))?;
            }
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        self.unmoved.store(false, Ordering::SeqCst);
        write_atomic(&self.path, &encode_items(items), 0o600)
    }
}
