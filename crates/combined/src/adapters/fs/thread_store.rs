//! The threads of panels on disk, at `<root>/<space key>/<panel key>.json`, both keys the
//! SHA-256 of what they name, so a panel ID of any length makes a file name.
//!
//! The root is the data directory's `threads/` folder, outside every project. Folders are
//! created with mode 0700 and files with 0600. A symlink is never followed, with the same
//! limit as in the scratch store: the check and the later open are separate steps.

use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};

use super::file_store::{read_bounded, Bounded};
use super::safe_write::write_atomic;
use crate::core::{decode_thread, encode_thread, sha256_hex};
use crate::model::{SpaceId, Thread};
use crate::ports::ThreadStore;

/// Well above what a thread may encode to.
const READ_MAX_BYTES: usize = 1 << 20;

enum Job {
    Put {
        space: String,
        panel: String,
        bytes: Vec<u8>,
    },
    Remove {
        space: String,
        panel: String,
    },
}

/// Thread files under one root, written by one thread in the order asked. Dropping the store
/// waits for the writes still queued.
pub struct FsThreadStore {
    root: PathBuf,
    jobs: Option<Sender<Job>>,
    writer: Option<JoinHandle<()>>,
}

impl FsThreadStore {
    pub fn new(root: PathBuf) -> Self {
        let (jobs, queued) = mpsc::channel();
        let folder = root.clone();
        let writer = thread::spawn(move || {
            for job in queued {
                run(&folder, job);
            }
        });
        FsThreadStore {
            root,
            jobs: Some(jobs),
            writer: Some(writer),
        }
    }

    fn queue(&self, job: Job) {
        let sent = self
            .jobs
            .as_ref()
            .is_some_and(|jobs| jobs.send(job).is_ok());
        if !sent {
            eprintln!("combined: the thread writer has stopped; a panel's thread isn't saved");
        }
    }
}

impl Drop for FsThreadStore {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

impl ThreadStore for FsThreadStore {
    fn load(&self) -> Vec<Thread> {
        let mut threads = Vec::new();
        for (space, folder) in entries(&self.root) {
            if !is_dir(&folder) {
                eprintln!("combined: skipping the threads in {space}: it isn't a folder");
                continue;
            }
            for (name, path) in entries(&folder) {
                let Some(panel) = name.strip_suffix(".json") else {
                    continue;
                };
                match read(&path, &space, panel) {
                    Ok(thread) => threads.push(thread),
                    Err(why) => eprintln!("combined: skipping the thread {panel}: {why}"),
                }
            }
        }
        threads.sort_by(|a, b| (&a.space, &a.panel).cmp(&(&b.space, &b.panel)));
        threads
    }

    fn put(&self, thread: &Thread) {
        self.queue(Job::Put {
            space: thread.space.sha256_hex(),
            panel: sha256_hex(&thread.panel),
            bytes: encode_thread(thread),
        });
    }

    fn remove(&self, space: &SpaceId, panel: &str) {
        self.queue(Job::Remove {
            space: space.sha256_hex(),
            panel: sha256_hex(panel),
        });
    }
}

/// The names and paths in `folder`, without hidden ones. A missing folder, or one that is a
/// symlink, has none.
fn entries(folder: &Path) -> Vec<(String, PathBuf)> {
    if !is_dir(folder) {
        return Vec::new();
    }
    let listing = match fs::read_dir(folder) {
        Ok(listing) => listing,
        Err(error) => {
            eprintln!("combined: cannot list panel threads: {error}");
            return Vec::new();
        }
    };
    listing
        .flatten()
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .filter(|(name, _)| !name.starts_with('.'))
        .collect()
}

fn is_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// The thread of the file, which must be the one its names say.
fn read(path: &Path, space: &str, panel: &str) -> Result<Thread, String> {
    let bytes = match read_bounded(path, READ_MAX_BYTES).map_err(|error| error.to_string())? {
        Bounded::Bytes(bytes) => bytes,
        Bounded::TooLarge(size) => return Err(format!("it is {size} bytes")),
        Bounded::NotRegular => return Err("it isn't a regular file".to_owned()),
    };
    let thread = decode_thread(&bytes)?;
    if thread.space.sha256_hex() != space || sha256_hex(&thread.panel) != panel {
        return Err("it is under another panel's name".to_owned());
    }
    Ok(thread)
}

fn run(root: &Path, job: Job) {
    let (panel, done) = match job {
        Job::Put {
            space,
            panel,
            bytes,
        } => {
            let done = write(root, &space, &panel, &bytes);
            (panel, done)
        }
        Job::Remove { space, panel } => {
            let done = delete(root, &space, &panel);
            (panel, done)
        }
    };
    if let Err(error) = done {
        eprintln!("combined: cannot save the thread {panel}: {error}");
    }
}

fn write(root: &Path, space: &str, panel: &str, bytes: &[u8]) -> io::Result<()> {
    let folder = root.join(space);
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    real_dirs(root, &folder)?;
    write_atomic(&folder.join(format!("{panel}.json")), bytes, 0o600)
}

fn delete(root: &Path, space: &str, panel: &str) -> io::Result<()> {
    let folder = root.join(space);
    match real_dirs(root, &folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        checked => checked?,
    }
    match fs::remove_file(folder.join(format!("{panel}.json"))) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    // Fails, rightly, while the space has another thread.
    let _ = fs::remove_dir(&folder);
    Ok(())
}

fn real_dirs(root: &Path, folder: &Path) -> io::Result<()> {
    for path in [root, folder] {
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(io::Error::other("a thread folder is a symlink or a file"));
        }
    }
    Ok(())
}
