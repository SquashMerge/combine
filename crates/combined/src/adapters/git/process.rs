//! One git command as a child in its own process group, killed with everything it started when
//! it passes its limit or is stopped. Its error output is discarded.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::ports::Cancel;

/// How often a command with nothing to say is looked at.
const PAUSE: Duration = Duration::from_millis(10);
/// The longest a killed command is waited for.
const REAP_WAIT: Duration = Duration::from_secs(1);
const CHUNK: usize = 64 * 1024;

/// What ends a command before it ends by itself.
pub(super) struct Limit<'a> {
    pub deadline: Instant,
    pub cancel: &'a Cancel,
    /// Set when the adapter is shut down.
    pub stopped: &'a AtomicBool,
}

impl Limit<'_> {
    /// The same limit with at most `span` from now.
    pub fn within(&self, span: Duration) -> Limit<'_> {
        Limit {
            deadline: self.deadline.min(Instant::now() + span),
            ..*self
        }
    }

    pub fn check(&self) -> Result<(), Halt> {
        if self.cancel.is_cancelled() || self.stopped.load(Ordering::SeqCst) {
            Err(Halt::Cancelled)
        } else if Instant::now() >= self.deadline {
            Err(Halt::Time)
        } else {
            Ok(())
        }
    }
}

/// Why a command gave no exit status of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Halt {
    Time,
    Cancelled,
    /// The command couldn't be started, fed or read, or wrote more than it may.
    Broken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum End {
    /// The exit status, none when a signal ended it.
    Exited(Option<i32>),
    /// The reader had enough, and the command was killed.
    Enough,
}

/// Runs `command` with `input` on its standard input and hands its output to `sink` as it
/// comes, until `sink` answers `false`.
pub(super) fn stream(
    mut command: Command,
    input: Option<Vec<u8>>,
    limit: &Limit<'_>,
    mut sink: impl FnMut(&[u8]) -> bool,
) -> Result<End, Halt> {
    limit.check()?;
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = command.spawn().map_err(|_| Halt::Broken)?;
    let stdin = child.stdin.take();
    let writer = input.map(|input| {
        thread::Builder::new()
            .name("combined-git-in".to_string())
            .spawn(move || {
                if let Some(mut stdin) = stdin {
                    // A command that ends without reading shows in its status.
                    let _ = stdin.write_all(&input);
                }
            })
    });
    let (chunks_tx, chunks) = mpsc::sync_channel::<std::io::Result<Vec<u8>>>(4);
    let stdout = child.stdout.take();
    let reader = thread::Builder::new()
        .name("combined-git-out".to_string())
        .spawn(move || {
            let Some(mut stdout) = stdout else { return };
            let mut buffer = vec![0; CHUNK];
            loop {
                let chunk = match stdout.read(&mut buffer) {
                    Ok(0) => return,
                    Ok(read) => Ok(buffer[..read].to_vec()),
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    Err(error) => Err(error),
                };
                let failed = chunk.is_err();
                if chunks_tx.send(chunk).is_err() || failed {
                    return;
                }
            }
        });
    if reader.is_err() || matches!(writer, Some(Err(_))) {
        kill(&mut child);
        return Err(Halt::Broken);
    }
    loop {
        if let Err(halt) = limit.check() {
            kill(&mut child);
            return Err(halt);
        }
        match chunks.recv_timeout(PAUSE) {
            Ok(Ok(chunk)) => {
                if !sink(&chunk) {
                    kill(&mut child);
                    return Ok(End::Enough);
                }
            }
            Ok(Err(_)) => {
                kill(&mut child);
                return Err(Halt::Broken);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(End::Exited(status.code())),
            Ok(None) => {}
            Err(_) => return Err(Halt::Broken),
        }
        if let Err(halt) = limit.check() {
            kill(&mut child);
            return Err(halt);
        }
        thread::sleep(PAUSE);
    }
}

/// The whole output of a command that may write at most `max` bytes, and its exit status.
pub(super) fn capture(
    command: Command,
    input: Option<Vec<u8>>,
    limit: &Limit<'_>,
    max: usize,
) -> Result<(Option<i32>, Vec<u8>), Halt> {
    let mut output = Vec::new();
    let end = stream(command, input, limit, |chunk| {
        output.extend_from_slice(chunk);
        output.len() <= max
    })?;
    match end {
        End::Exited(status) if output.len() <= max => Ok((status, output)),
        _ => Err(Halt::Broken),
    }
}

/// Sends SIGKILL to the child's process group with `/bin/kill`, then reaps the child.
fn kill(child: &mut Child) {
    let _ = Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{}", child.id())])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let give_up = Instant::now() + REAP_WAIT;
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < give_up {
        thread::sleep(PAUSE);
    }
}
