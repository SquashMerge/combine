//! Runs `combine-try`, installed beside the daemon: one helper for each test of an app, and the sweep
//! after those that were killed (SPEC.md, The helper for test apps). A pair of connected sockets
//! joins the two, and nobody else can reach it. The helper deletes its phone by itself when the
//! daemon's end closes, so nothing here waits for it when the daemon ends.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufReader, ErrorKind};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{read_try_frame, write_try_frame, TryAsk, TryFrame, TryRequest};
use sha2::{Digest, Sha256};

use crate::ports::{FromHelper, NoPhoneHelper, PhoneHelper, RunningHelper, Swept};

const PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";
const LANG: &str = "en_US.UTF-8";
/// What else of the daemon's environment it gets.
const PASSED_ON: [&str; 3] = ["USER", "LOGNAME", "TMPDIR"];
/// How long a helper may take to read one request. It always reads, so it hangs after that.
const WRITE: Duration = Duration::from_secs(10);
/// The longest a sweep runs. It has a limit for each step, and there may be several phones.
pub const PHONE_SWEEP_LIMIT: Duration = Duration::from_secs(15 * 60);
const LOOK: Duration = Duration::from_millis(50);
/// The log is begun anew past this.
const LOG_MAX: u64 = 1 << 20;

/// Where the phones of a daemon are: not in its data folder, whose path has a space on a Mac.
pub fn phone_folder(home: &Path, data: &Path) -> PathBuf {
    let hash = Sha256::digest(data.as_os_str().as_bytes());
    let name = hash.iter().take(8).fold(String::new(), |mut name, byte| {
        let _ = write!(name, "{byte:02x}");
        name
    });
    home.join(".local/state/combine/try").join(name)
}

pub struct TryHelper {
    program: PathBuf,
    folder: PathBuf,
    home: PathBuf,
    sweep_limit: Duration,
}

impl TryHelper {
    /// `program` is run as `program run|sweep --folder <folder>`.
    pub fn new(program: PathBuf, folder: PathBuf, home: PathBuf, sweep_limit: Duration) -> Self {
        TryHelper {
            program,
            folder,
            home,
            sweep_limit,
        }
    }

    fn log(&self) -> io::Result<File> {
        DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&self.folder)?;
        let log = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(self.folder.join("log"))?;
        if log.metadata()?.len() > LOG_MAX {
            log.set_len(0)?;
        }
        Ok(log)
    }

    /// It leads a process group of its own, so that what ends the daemon's doesn't end it before it
    /// has cleaned up.
    fn spawn(&self, command: &str, stdin: Stdio) -> io::Result<Child> {
        let passed: Vec<(&str, OsString)> = PASSED_ON
            .iter()
            .filter_map(|name| Some((*name, std::env::var_os(name)?)))
            .collect();
        Command::new(&self.program)
            .args([command, "--folder"])
            .arg(&self.folder)
            .env_clear()
            .envs(passed)
            .env("HOME", &self.home)
            .env("PATH", PATH)
            .env("LANG", LANG)
            .current_dir("/")
            .stdin(stdin)
            .stdout(Stdio::null())
            .stderr(self.log()?)
            .process_group(0)
            .spawn()
            .inspect_err(|error| {
                eprintln!("combined: cannot run {}: {error}", self.program.display());
            })
    }

    /// Whether there is anything a sweep could find.
    fn has_folders(&self) -> io::Result<bool> {
        match fs::read_dir(&self.folder) {
            Ok(entries) => {
                for entry in entries {
                    if entry?.file_type()?.is_dir() {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

fn is_over(child: &Mutex<Child>) -> Option<Option<i32>> {
    let mut child = child.lock().unwrap_or_else(PoisonError::into_inner);
    match child.try_wait() {
        Ok(None) => None,
        Ok(Some(status)) => Some(status.code()),
        Err(_) => Some(None),
    }
}

impl PhoneHelper for TryHelper {
    fn start(
        &self,
        tell: Box<dyn Fn(FromHelper) + Send>,
    ) -> Result<Box<dyn RunningHelper>, NoPhoneHelper> {
        // The threads come first: once there is a process, somebody looks after it.
        let start = || -> io::Result<_> {
            let (ours, its) = UnixStream::pair()?;
            ours.set_write_timeout(Some(WRITE))?;
            let (reads, writes) = (ours.try_clone()?, ours.try_clone()?);
            let (asks, asked) = mpsc::channel();
            let (born, child) = mpsc::channel::<Arc<Mutex<Child>>>();
            thread::Builder::new()
                .name("combined-phone-in".to_owned())
                .spawn(move || {
                    if let Ok(child) = child.recv() {
                        read(reads, &child, tell);
                    }
                })?;
            thread::Builder::new()
                .name("combined-phone-out".to_owned())
                .spawn(move || write(&writes, &asked))?;
            let child = self.spawn("run", Stdio::from(OwnedFd::from(its)))?;
            let child = Arc::new(Mutex::new(child));
            let _ = born.send(Arc::clone(&child));
            Ok(Running {
                asks,
                line: ours,
                child,
            })
        };
        match start() {
            Ok(running) => Ok(Box::new(running)),
            Err(_) => Err(NoPhoneHelper),
        }
    }

    fn sweep(&self) -> Swept {
        match self.has_folders() {
            Ok(true) => {}
            Ok(false) => return Swept::Clean,
            Err(_) => return Swept::Left,
        }
        let Ok(child) = self.spawn("sweep", Stdio::null()) else {
            return Swept::Left;
        };
        let child = Mutex::new(child);
        let end = Instant::now() + self.sweep_limit;
        loop {
            match is_over(&child) {
                Some(Some(0)) => return Swept::Clean,
                Some(_) => return Swept::Left,
                None if Instant::now() >= end => break,
                None => thread::sleep(LOOK),
            }
        }
        // A call of its that hangs keeps its folder, and the next sweep leaves that alone.
        end_child(&child);
        Swept::Left
    }
}

fn end_child(child: &Mutex<Child>) {
    let mut child = child.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = child.kill();
    let _ = child.wait();
}

/// Hands on all that the helper says, and then its end.
fn read(from: UnixStream, child: &Mutex<Child>, tell: Box<dyn Fn(FromHelper) + Send>) {
    let mut frames = BufReader::new(from);
    while let Ok(Some(frame)) = read_try_frame(&mut frames) {
        tell(match frame {
            TryFrame::Picture { number, jpeg } => FromHelper::Picture { number, jpeg },
            TryFrame::Message(bytes) => match serde_json::from_slice(&bytes) {
                Ok(said) => FromHelper::Said(said),
                Err(error) => {
                    eprintln!(
                        "combined: the helper for test apps said what can't be read: {error}"
                    );
                    break;
                }
            },
        });
    }
    // Where it still runs, it hears that nobody listens any more.
    let _ = frames.get_ref().shutdown(Shutdown::Both);
    tell(FromHelper::Closed);
    let code = loop {
        match is_over(child) {
            Some(code) => break code,
            None => thread::sleep(LOOK),
        }
    };
    tell(FromHelper::Gone { code });
}

fn write(mut to: &UnixStream, asked: &Receiver<TryRequest>) {
    for request in asked {
        let sent = serde_json::to_vec(&request)
            .map_err(io::Error::from)
            .and_then(|bytes| write_try_frame(&mut to, &TryFrame::Message(bytes)));
        if sent.is_err() {
            let _ = to.shutdown(Shutdown::Both);
            return;
        }
    }
    // Nobody asks any more. What it says until its end is still read.
    let _ = to.shutdown(Shutdown::Write);
}

struct Running {
    asks: Sender<TryRequest>,
    line: UnixStream,
    child: Arc<Mutex<Child>>,
}

impl RunningHelper for Running {
    fn ask(&self, id: u64, ask: TryAsk) {
        // Where nobody takes it, the helper is gone, which its reader tells.
        let _ = self.asks.send(TryRequest { id, ask });
    }

    fn close(&self) {
        let _ = self.line.shutdown(Shutdown::Both);
    }

    fn kill(&self) {
        // Its reader waits for the line's end first, and another program may have the other side too:
        // one that the daemon started just as it made the pair.
        self.close();
        // Its calls lead groups of their own and go on: one of them may be making a phone.
        let _ = self
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .kill();
    }
}
