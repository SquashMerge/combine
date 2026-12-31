//! Runs a long-lived streaming command with `std::process`, set up as `CliRunner` sets up a
//! command: argv with no shell, a cleared environment, the space's folder as the working
//! directory and a process group of its own, so a cancel stops the whole tree. The group is a
//! [`Keeper`]'s, so it can be killed safely when the command's leader exits. Its stdout is
//! split into lines for the sink. It logs nothing and writes no file: stderr goes to the null
//! device, and no line, argument or environment value is written anywhere.

use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use mio::unix::pipe::Receiver;
use mio::{Events, Interest, Poll, Token, Waker};

use crate::model::SpaceId;
use crate::ports::{
    LineReading, ProjectDirs, RunningCommand, StreamCommand, StreamEnd, StreamLine, StreamRunner,
    StreamSink, STREAM_READ_CHUNK_BYTES,
};

use super::cli_runner::{command_setup, kill_and_reap, kill_group};

/// How long, after the leader's exit, the output already written may take to be read.
const DRAIN_WAIT: Duration = Duration::from_secs(1);

/// The group keeper's program (see [`Keeper`]).
const KEEPER_PROGRAM: &str = "/bin/cat";

/// What the reader does with a last line that has no end: gives it to the sink at the end of
/// stdout but drops it at a stop (the default); gives it at a stop too, once the process has
/// exited and the drain gave up waiting for the end of stdout; or drops it even at the end of
/// stdout, once the stream is cancelled, since the kill itself closes stdout.
const LAST_AT_EOF: u8 = 0;
const LAST_KEPT: u8 = 1;
const LAST_DROPPED: u8 = 2;

/// The reader's poll tokens: stdout readable, and the supervisor's wake.
const STDOUT: Token = Token(0);
const WAKE: Token = Token(1);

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
    /// Called by a supervisor that has received a cancel, before it acts on it. Only tests set
    /// it, to hold the supervisor there.
    cancel_hook: Option<CancelHook>,
}

/// What a supervisor calls on receiving a cancel, before acting on it.
type CancelHook = Arc<dyn Fn() + Send + Sync>;

impl StreamCliRunner {
    pub fn new(home: Option<PathBuf>, dirs: Arc<dyn ProjectDirs>) -> StreamCliRunner {
        StreamCliRunner {
            home,
            dirs,
            cancel_hook: None,
        }
    }

    /// The runner whose supervisors call `hook` on receiving a cancel, before acting on it, so a
    /// test can hold one there.
    #[cfg(feature = "test-support")]
    pub fn with_cancel_hook(mut self, hook: Arc<dyn Fn() + Send + Sync>) -> StreamCliRunner {
        self.cancel_hook = Some(hook);
        self
    }
}

/// The stream's process group as [`Handle::kill_now`] and the supervisor share it.
#[derive(Default)]
struct Group {
    /// The keeper's pid while it is unreaped, so the group's ID can't name another group.
    id: Option<u32>,
    /// `kill_now` ran: nothing is spawned after it.
    killed: bool,
}

type SharedGroup = Arc<Mutex<Group>>;

fn lock_group(group: &SharedGroup) -> std::sync::MutexGuard<'_, Group> {
    group.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Handle {
    events: Option<mpsc::Sender<Event>>,
    group: SharedGroup,
    /// The reader's rule for a last line without an end.
    last: Arc<AtomicU8>,
}

impl RunningCommand for Handle {
    /// Tells the reader to drop a last line without an end before anything is killed, so the
    /// end of stdout that the kill brings never delivers it, then tells the supervisor.
    fn cancel(&self) {
        self.last.store(LAST_DROPPED, Ordering::SeqCst);
        if let Some(events) = &self.events {
            let _ = events.send(Event::Cancel);
        }
    }

    /// Kills the group on the calling thread, under the lock the spawn and the keeper's reaping
    /// take, so the command is either never spawned or sent SIGKILL before this returns. The
    /// cancel goes first, so the supervisor hears it before the command's exit and winds down
    /// as after a cancel.
    fn kill_now(&self) {
        self.cancel();
        let mut group = lock_group(&self.group);
        group.killed = true;
        if let Some(id) = group.id {
            kill_group(id);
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

    fn spawned(&self) {
        let closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        if !*closed {
            self.sink.spawned();
        }
    }

    fn exited(&self) {
        let closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        if !*closed {
            self.sink.exited();
        }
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
        let group = SharedGroup::default();
        let last = Arc::new(AtomicU8::new(LAST_AT_EOF));
        let cancel_hook = self.cancel_hook.clone();
        let supervisor = {
            let gate = Arc::clone(&gate);
            let events_tx = events_tx.clone();
            let group = Arc::clone(&group);
            let last = Arc::clone(&last);
            thread::Builder::new()
                .name("combined-stream".to_string())
                .spawn(move || {
                    let parts = Supervised {
                        space: &space,
                        home,
                        dirs: &*dirs,
                        gate: &gate,
                        group: &group,
                        last,
                        cancel_hook,
                    };
                    let end = supervise(parts, command, events_tx, &events_rx);
                    gate.end(end);
                })
        };
        if supervisor.is_err() {
            gate.end(StreamEnd::Spawn);
            return Box::new(Handle {
                events: None,
                group,
                last,
            });
        }
        Box::new(Handle {
            events: Some(events_tx),
            group,
            last,
        })
    }
}

/// What the supervising thread works with, besides the command and its events.
struct Supervised<'a> {
    space: &'a SpaceId,
    home: Option<PathBuf>,
    dirs: &'a dyn ProjectDirs,
    gate: &'a Arc<Gate>,
    group: &'a SharedGroup,
    /// The reader's rule for a last line without an end, which a cancel sets too.
    last: Arc<AtomicU8>,
    cancel_hook: Option<CancelHook>,
}

fn supervise(
    parts: Supervised<'_>,
    command: StreamCommand,
    events_tx: mpsc::Sender<Event>,
    events: &mpsc::Receiver<Event>,
) -> StreamEnd {
    let Supervised {
        space,
        home,
        dirs,
        gate,
        group,
        last,
        cancel_hook,
    } = parts;
    if dirs.check_dir(space, "").is_err() {
        return StreamEnd::Spawn;
    }
    let Ok(keeper) = Keeper::start(group) else {
        return StreamEnd::Spawn;
    };
    let mut process = command_setup(
        &command.program,
        &command.args,
        &command.env,
        &command.cwd,
        home.as_deref(),
    );
    match i32::try_from(keeper.group()) {
        Ok(group) => process.process_group(group),
        Err(_) => {
            keeper.end();
            return StreamEnd::Spawn;
        }
    };
    // The folder check and the keeper's start come first: what is left between the approval and
    // the spawn is the checks themselves. A cancel that came meanwhile, or while `admits` waited,
    // or a lost approval, starts nothing. Nothing else is sent before the spawn.
    let cancelled = |events: &mpsc::Receiver<Event>| matches!(events.try_recv(), Ok(Event::Cancel));
    if cancelled(events) || !gate.admits() || cancelled(events) {
        keeper.end();
        return StreamEnd::Stopped;
    }
    // The spawn holds the group's lock, so a `kill_now` either comes first and nothing is
    // spawned, or comes after and kills the spawned command's group.
    let spawned = {
        let group = lock_group(group);
        (!group.killed).then(|| process.spawn())
    };
    let mut child = match spawned {
        Some(Ok(child)) => child,
        None => {
            keeper.end();
            return StreamEnd::Stopped;
        }
        Some(Err(_)) => {
            keeper.end();
            return StreamEnd::Spawn;
        }
    };
    gate.spawned();

    let reader = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))
        .and_then(|stdout| {
            Reader::start(
                stdout,
                command.reading,
                Arc::clone(gate),
                last,
                events_tx.clone(),
            )
        });
    let waiter = thread::Builder::new()
        .name("combined-stream-wait".to_string())
        .spawn(move || {
            let code = child.wait().ok().and_then(|status| status.code());
            let _ = events_tx.send(Event::Exited(code));
        });
    // The waiter ends with the command: the group's kill at the latest.
    let reader = match (reader, waiter) {
        (Ok(reader), Ok(_waiter)) => reader,
        (reader, _) => {
            if let Ok(reader) = reader {
                reader.stop();
            }
            keeper.end();
            return StreamEnd::Io;
        }
    };

    let end = watch(&keeper, events, &reader, gate, cancel_hook.as_deref());
    // The reader lets go of stdout and the sink whoever still holds the pipe's other end.
    reader.stop();
    keeper.end();
    end
}

/// The thread that reads the command's stdout into lines for the sink, through a poll the
/// supervisor can wake, so it ends when told even while a process outside the group holds
/// stdout open.
struct Reader {
    stop: Arc<AtomicBool>,
    /// What becomes of a last line without an end: `LAST_AT_EOF`, `LAST_KEPT` or `LAST_DROPPED`.
    last: Arc<AtomicU8>,
    waker: Waker,
    thread: JoinHandle<()>,
}

impl Reader {
    fn start(
        stdout: ChildStdout,
        reading: LineReading,
        gate: Arc<Gate>,
        last: Arc<AtomicU8>,
        events: mpsc::Sender<Event>,
    ) -> io::Result<Reader> {
        let poll = Poll::new()?;
        let waker = Waker::new(poll.registry(), WAKE)?;
        let mut stdout = Receiver::from(stdout);
        stdout.set_nonblocking(true)?;
        poll.registry()
            .register(&mut stdout, STDOUT, Interest::READABLE)?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = Arc::clone(&stop);
            let last = Arc::clone(&last);
            thread::Builder::new()
                .name("combined-stream-out".to_string())
                .spawn(move || {
                    let read_ok =
                        read_lines(poll, stdout, reading, &stop, &last, |line| gate.line(line))
                            .is_ok();
                    let _ = events.send(Event::Eof { read_ok });
                })?
        };
        Ok(Reader {
            stop,
            last,
            waker,
            thread,
        })
    }

    /// The process exited and the drain gave up: the stop gives the sink the last line without
    /// an end, as the end of stdout would have.
    fn keep_last(&self) {
        // A cancel that came first keeps the line dropped.
        let _ =
            self.last
                .compare_exchange(LAST_AT_EOF, LAST_KEPT, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// The stream is cancelled: a last line without an end is dropped, even at the end of
    /// stdout that the kill brings.
    fn drop_last(&self) {
        self.last.store(LAST_DROPPED, Ordering::SeqCst);
    }

    /// Tells the thread to stop, wakes its poll and waits for it: once this returns, the pipe and
    /// the thread's hold on the sink are gone.
    fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.waker.wake();
        let _ = self.thread.join();
    }
}

/// Waits for the command to end, and gives how it ended. The leader's exit ends it even while
/// stdout is open: a process it left in the group may hold stdout, so the group is killed then,
/// and the output already written is read to its end, for at most [`DRAIN_WAIT`]. A cancel
/// drops the last line without an end.
fn watch(
    keeper: &Keeper,
    events: &mpsc::Receiver<Event>,
    reader: &Reader,
    gate: &Gate,
    cancel_hook: Option<&(dyn Fn() + Send + Sync)>,
) -> StreamEnd {
    let group = keeper.group();
    let mut eof = false;
    loop {
        match events.recv() {
            Ok(Event::Eof { read_ok: true }) => eof = true,
            Ok(Event::Eof { read_ok: false }) => return stop(group, false, events, StreamEnd::Io),
            Ok(Event::Exited(code)) => {
                gate.exited();
                kill_group(group);
                let end = match code {
                    Some(code) => StreamEnd::Exited(code),
                    None => StreamEnd::Signal,
                };
                if eof {
                    return end;
                }
                return drain(events, end, reader);
            }
            Ok(Event::Cancel) => {
                if let Some(hook) = cancel_hook {
                    hook();
                }
                reader.drop_last();
                return stop(group, false, events, StreamEnd::Stopped);
            }
            Err(_) => return StreamEnd::Io,
        }
    }
}

/// After the leader's exit and the group's kill: waits at most [`DRAIN_WAIT`] for the reader to
/// reach the end of stdout, so the lines already written come before `end`. A holder of stdout
/// outside the group can keep it open; the end is reported anyway, after the reader has given
/// the sink the last line it holds without an end (the process exited, so it is a line), and
/// the gate gives the sink no line after the end. A cancel meanwhile drops that line. Either
/// way the reader is stopped, letting go of the pipe and the sink.
fn drain(events: &mpsc::Receiver<Event>, end: StreamEnd, reader: &Reader) -> StreamEnd {
    let give_up = Instant::now() + DRAIN_WAIT;
    loop {
        let wait = give_up.saturating_duration_since(Instant::now());
        match events.recv_timeout(wait) {
            // The reader reached the end itself and finished the line there.
            Ok(Event::Eof { .. }) => return end,
            Err(_) => {
                reader.keep_last();
                return end;
            }
            Ok(Event::Cancel) => {
                reader.drop_last();
                return StreamEnd::Stopped;
            }
            Ok(Event::Exited(_)) => {}
        }
    }
}

/// Kills the group, waits at most the reap wait for the child to be reaped, and gives `end`.
fn stop(group: u32, reaped: bool, events: &mpsc::Receiver<Event>, end: StreamEnd) -> StreamEnd {
    kill_and_reap(group, reaped, events, |event| {
        matches!(event, Event::Exited(_))
    });
    end
}

/// The process whose pid is the stream's process group ID: `/bin/cat` reading a pipe only the
/// supervisor holds, started first, with the command put in its group. Until it is reaped its
/// pid, and so the group's ID, can't be reused, so the group can be killed after the command's
/// leader has been reaped without the kill reaching another group. It ends with the group's
/// kill, or by itself if the daemon goes and the pipe closes. Its pid is in the shared group
/// from its start until its reaping, so `kill_now` may kill the group from another thread.
struct Keeper {
    child: Child,
    shared: SharedGroup,
}

impl Keeper {
    fn start(shared: &SharedGroup) -> io::Result<Keeper> {
        let child = Command::new(KEEPER_PROGRAM)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        lock_group(shared).id = Some(child.id());
        Ok(Keeper {
            child,
            shared: Arc::clone(shared),
        })
    }

    /// The group's ID: the keeper's pid.
    fn group(&self) -> u32 {
        self.child.id()
    }

    /// Kills the group and then the keeper itself, and reaps it; the group's ID is free after.
    /// The shared group lets go of the ID first, under its lock.
    fn end(mut self) {
        let mut shared = lock_group(&self.shared);
        shared.id = None;
        kill_group(self.group());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Reads `stdout` to its end, or until `stop` is set and the poll woken, and gives `emit` each
/// line. A last line without an end is given at the end of stdout and dropped at a stop, or as
/// `last` says otherwise.
fn read_lines(
    mut poll: Poll,
    mut stdout: Receiver,
    reading: LineReading,
    stop: &AtomicBool,
    last: &AtomicU8,
    mut emit: impl FnMut(StreamLine),
) -> io::Result<()> {
    let mut splitter = LineSplitter {
        reading,
        line: Vec::new(),
        discarding: false,
        after_cr: false,
    };
    let mut chunk = vec![0u8; STREAM_READ_CHUNK_BYTES];
    let mut events = Events::with_capacity(4);
    loop {
        // The poll is edge-triggered: read until the pipe has nothing more.
        loop {
            if stop.load(Ordering::SeqCst) {
                if last.load(Ordering::SeqCst) == LAST_KEPT {
                    splitter.finish(&mut emit);
                }
                return Ok(());
            }
            match stdout.read(&mut chunk) {
                Ok(0) => {
                    if last.load(Ordering::SeqCst) != LAST_DROPPED {
                        splitter.finish(&mut emit);
                    }
                    return Ok(());
                }
                Ok(read) => splitter.push(&chunk[..read], &mut emit),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        match poll.poll(&mut events, None) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Splits bytes into lines at CR, LF and CRLF, keeping as much of each as [`LineReading`] says.
struct LineSplitter {
    reading: LineReading,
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
                    if self.reading.reaches_max(self.line.len()) {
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
