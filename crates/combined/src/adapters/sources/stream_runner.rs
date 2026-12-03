//! Runs a long-lived streaming command with `std::process`, set up as `CliRunner` sets up a
//! command: argv with no shell, a cleared environment, the space's folder as the working
//! directory and a process group of its own, so a cancel stops the whole tree. Its stdout is
//! split into lines for the sink. It logs nothing and writes no file: stderr goes to the null
//! device, and no line, argument or environment value is written anywhere.

use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use crate::model::SpaceId;
use crate::ports::{
    ProjectDirs, RunningCommand, StreamCommand, StreamEnd, StreamLine, StreamRunner, StreamSink,
    STREAM_LINE_READ_MAX_BYTES, STREAM_READ_CHUNK_BYTES,
};

use super::cli_runner::{command_setup, kill_and_reap, kill_group};

/// What the helper threads and `cancel` tell the supervising thread.
enum Event {
    /// The reader reached the end of stdout, or failed.
    Eof {
        read_ok: bool,
    },
    /// The child was reaped: its exit code, or none when a signal ended it.
    Exited(Option<i32>),
    Cancel,
}

/// The streaming CLI runner. `home` is the daemon's own HOME, passed to each command when it
/// has one.
pub struct StreamCliRunner {
    home: Option<PathBuf>,
    dirs: Arc<dyn ProjectDirs>,
}

impl StreamCliRunner {
    pub fn new(home: Option<PathBuf>, dirs: Arc<dyn ProjectDirs>) -> StreamCliRunner {
        StreamCliRunner { home, dirs }
    }
}

struct Handle {
    events: Option<mpsc::Sender<Event>>,
}

impl RunningCommand for Handle {
    fn cancel(&self) {
        if let Some(events) = &self.events {
            let _ = events.send(Event::Cancel);
        }
    }
}

/// Lets the end be the last thing the sink hears: once closed, the reader gives it no line.
struct Gate {
    sink: Arc<dyn StreamSink>,
    closed: Mutex<bool>,
}

impl Gate {
    fn line(&self, line: StreamLine) {
        let closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        if !*closed {
            self.sink.line(line);
        }
    }

    fn admits(&self) -> bool {
        self.sink.admits()
    }

    fn end(&self, end: StreamEnd) {
        let mut closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        if !*closed {
            *closed = true;
            self.sink.ended(end);
        }
    }
}

impl StreamRunner for StreamCliRunner {
    fn start(
        &self,
        space: SpaceId,
        command: StreamCommand,
        sink: Arc<dyn StreamSink>,
    ) -> Box<dyn RunningCommand> {
        let (events_tx, events_rx) = mpsc::channel();
        let gate = Arc::new(Gate {
            sink,
            closed: Mutex::new(false),
        });
        let home = self.home.clone();
        let dirs = Arc::clone(&self.dirs);
        let supervisor = {
            let gate = Arc::clone(&gate);
            let events_tx = events_tx.clone();
            thread::Builder::new()
                .name("combined-stream".to_string())
                .spawn(move || {
                    let end =
                        supervise(&space, command, home, &*dirs, &gate, events_tx, &events_rx);
                    gate.end(end);
                })
        };
        if supervisor.is_err() {
            gate.end(StreamEnd::Spawn);
            return Box::new(Handle { events: None });
        }
        Box::new(Handle {
            events: Some(events_tx),
        })
    }
}

fn supervise(
    space: &SpaceId,
    command: StreamCommand,
    home: Option<PathBuf>,
    dirs: &dyn ProjectDirs,
    gate: &Arc<Gate>,
    events_tx: mpsc::Sender<Event>,
    events: &mpsc::Receiver<Event>,
) -> StreamEnd {
    if dirs.check_dir(space, "").is_err() {
        return StreamEnd::Spawn;
    }
    // The folder check can block. A cancel or a lost approval that came meanwhile is seen here,
    // just before the spawn, so it never starts the command. Nothing else is sent before then.
    if matches!(events.try_recv(), Ok(Event::Cancel)) || !gate.admits() {
        return StreamEnd::Stopped;
    }
    let mut process = command_setup(
        &command.program,
        &command.args,
        &command.env,
        &command.cwd,
        home.as_deref(),
    );
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(_) => return StreamEnd::Spawn,
    };
    let pid = child.id();

    let stdout = child.stdout.take();
    let reader_tx = events_tx.clone();
    let reader_gate = Arc::clone(gate);
    let reader = thread::Builder::new()
        .name("combined-stream-out".to_string())
        .spawn(move || {
            let read_ok = match stdout {
                Some(stdout) => read_lines(stdout, |line| reader_gate.line(line)).is_ok(),
                None => false,
            };
            let _ = reader_tx.send(Event::Eof { read_ok });
        });
    let waiter = thread::Builder::new()
        .name("combined-stream-wait".to_string())
        .spawn(move || {
            let code = child.wait().ok().and_then(|status| status.code());
            let _ = events_tx.send(Event::Exited(code));
        });
    if reader.is_err() || waiter.is_err() {
        kill_group(pid);
        return StreamEnd::Io;
    }

    let mut eof = false;
    let mut exit: Option<Option<i32>> = None;
    loop {
        if eof {
            if let Some(code) = exit {
                // The leader is gone and stdout closed, but what it started in its group, with
                // its own output elsewhere, may live on; the handle goes with this end, so the
                // group goes now.
                kill_group(pid);
                return match code {
                    Some(code) => StreamEnd::Exited(code),
                    None => StreamEnd::Signal,
                };
            }
        }
        match events.recv() {
            Ok(Event::Eof { read_ok: true }) => eof = true,
            Ok(Event::Eof { read_ok: false }) => {
                return stop(pid, exit.is_some(), events, StreamEnd::Io);
            }
            Ok(Event::Exited(code)) => exit = Some(code),
            Ok(Event::Cancel) => return stop(pid, exit.is_some(), events, StreamEnd::Stopped),
            Err(_) => return StreamEnd::Io,
        }
    }
}

/// Kills the group, waits at most the reap wait for the child to be reaped, and gives `end`.
fn stop(pid: u32, reaped: bool, events: &mpsc::Receiver<Event>, end: StreamEnd) -> StreamEnd {
    kill_and_reap(pid, reaped, events, |event| {
        matches!(event, Event::Exited(_))
    });
    end
}

/// Reads `stdout` to its end and gives `emit` each line.
fn read_lines(mut stdout: impl Read, mut emit: impl FnMut(StreamLine)) -> io::Result<()> {
    let mut splitter = LineSplitter::default();
    let mut chunk = vec![0u8; STREAM_READ_CHUNK_BYTES];
    loop {
        match stdout.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => splitter.push(&chunk[..read], &mut emit),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    splitter.finish(&mut emit);
    Ok(())
}

/// Splits bytes into lines at CR, LF and CRLF, keeping at most [`STREAM_LINE_READ_MAX_BYTES`]
/// of each.
#[derive(Default)]
struct LineSplitter {
    line: Vec<u8>,
    /// The line reached the limit and was emitted cut; its rest is dropped up to the line end.
    discarding: bool,
    /// The last byte read ended a line with CR, so an LF next belongs to that end.
    after_cr: bool,
}

impl LineSplitter {
    fn push(&mut self, bytes: &[u8], emit: &mut impl FnMut(StreamLine)) {
        for &byte in bytes {
            let after_cr = std::mem::take(&mut self.after_cr);
            match byte {
                b'\n' if after_cr => {}
                b'\r' | b'\n' => {
                    self.after_cr = byte == b'\r';
                    if std::mem::take(&mut self.discarding) {
                        continue;
                    }
                    emit(StreamLine {
                        bytes: std::mem::take(&mut self.line),
                        cut: false,
                    });
                }
                _ if self.discarding => {}
                _ => {
                    self.line.push(byte);
                    if self.line.len() >= STREAM_LINE_READ_MAX_BYTES {
                        self.discarding = true;
                        emit(StreamLine {
                            bytes: std::mem::take(&mut self.line),
                            cut: true,
                        });
                    }
                }
            }
        }
    }

    fn finish(&mut self, emit: &mut impl FnMut(StreamLine)) {
        if !self.line.is_empty() {
            emit(StreamLine {
                bytes: std::mem::take(&mut self.line),
                cut: false,
            });
        }
    }
}
