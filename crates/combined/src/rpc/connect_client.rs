//! `combined connect-client`: what a client on another device starts through its SSH login. It
//! speaks this release's exact protocol with the daemon and a small one with a version of its own
//! on stdin and stdout, one JSON object a line (SPEC.md, "The interface for outside clients").
//! It tells the Tracker and takes what the user does to it.

mod acts;
mod lines;

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::{AsFd as _, AsRawFd as _, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    client_handshake, read_message, write_message, ClientMessage, DaemonMessage, ErrorCode,
    HandshakeError, HostId, ReadError, RequestId, WatchTerminals,
};
use mio::unix::SourceFd;
use mio::{Events, Interest, Poll, Token};
use serde_json::{Map, Value};

use super::connection::{too_large, TERMINALS};
use crate::ports::WallClock;
use acts::{Act, Outcome};
use lines::{Code, Lists, VERSIONS};

/// The most bytes of a line from the client, without its line feed: a text of the user may take six
/// times its own with every character escaped.
const CLIENT_LINE_MAX: usize = 64 * 1024;
/// How long the client has for its first line, and the daemon for its first answer.
const FIRST: Duration = Duration::from_secs(10);
/// How long the client may say nothing after its hello, or take nothing of what is written to it.
/// Three of its signs of life may come in that time.
pub const SILENCE: Duration = Duration::from_secs(90);
/// How often the host says something at least, as a part of [`SILENCE`].
const ALIVE_PART: u32 = 7;
/// How long the daemon has for what it is asked to do, as a part of [`SILENCE`].
const ANSWER_PART: u32 = 9;
/// The most acts that the daemon hasn't answered.
const ACTS_MAX: usize = 8;
/// The most results that the client hasn't taken, with those still to come.
const RESULTS_MAX: usize = 64;
/// How much is written at a time while there is room. An output with room takes this much at once.
const PIECE: usize = 512;
/// How long the last line may take to be written.
const LAST: Duration = Duration::from_secs(5);
const WATCH: RequestId = RequestId(1);

/// Why it ends and how it says so.
type Failure = (Code, String);

enum Event {
    Line(Map<String, Value>),
    /// The client has gone.
    Left,
    Failed(Failure),
}

/// Serves the client on stdin and stdout from the daemon at `socket`, or says why there is none.
/// It exits 0 once the client has gone, and 1 after an `error` line. `silence` is [`SILENCE`].
pub fn run(
    socket: Result<PathBuf, String>,
    silence: Duration,
    wall: Arc<dyn WallClock>,
) -> ExitCode {
    // Small, so that a client that says much is read no faster than it is heard.
    let (events, inbox) = sync_channel(1);
    let from_client = events.clone();
    thread::spawn(move || read_client(&mut BufReader::new(io::stdin()), &from_client));
    let outbox = Arc::new(Outbox::default());
    let Some((code, say)) = serve(socket, &inbox, events, &outbox, silence, wall) else {
        // A line that is still being written has nobody to read it.
        return ExitCode::SUCCESS;
    };
    outbox.close(lines::error(code, &say));
    ExitCode::from(1)
}

/// `None` once the client has gone.
fn serve(
    socket: Result<PathBuf, String>,
    inbox: &Receiver<Event>,
    events: SyncSender<Event>,
    outbox: &Arc<Outbox>,
    silence: Duration,
    wall: Arc<dyn WallClock>,
) -> Option<Failure> {
    let writer = Arc::clone(outbox);
    let gone = events.clone();
    thread::spawn(move || {
        let out = io::stdout();
        let has_room = || has_room(out.as_fd());
        if writer.write_to(&mut out.lock(), has_room).is_err() {
            let _ = gone.send(Event::Left);
        }
    });
    let bad = |say: &str| Some((Code::BadRequest, say.to_owned()));
    let hello = match inbox.recv_timeout(FIRST) {
        Ok(Event::Line(mut line)) => line.remove("hello"),
        Ok(Event::Failed(failure)) => return Some(failure),
        Ok(Event::Left) | Err(RecvTimeoutError::Disconnected) => return None,
        Err(RecvTimeoutError::Timeout) => return bad("No hello came within 10 seconds"),
    };
    let Some(wanted) = hello
        .as_ref()
        .and_then(|hello| hello["versions"].as_array())
    else {
        return bad("The first line isn't a hello with versions");
    };
    let speaks = |version: &&u64| wanted.contains(&Value::from(**version));
    let Some(version) = VERSIONS.iter().filter(speaks).max() else {
        let say = "This Combine speaks none of the client's versions";
        return Some((Code::Version, say.to_owned()));
    };
    let socket = match socket {
        Ok(socket) => socket,
        Err(why) => return Some((Code::Failed, why)),
    };
    let desk = Arc::new(Desk::new(Arc::clone(outbox), wall));
    let daemon = Arc::clone(&desk);
    // Beside this, so that the client is heard while the daemon takes its time.
    thread::spawn(move || {
        let failure = connect(&socket).map_or_else(
            |failure| failure,
            |(stream, host)| {
                daemon.outbox.put(lines::welcome(*version, &host.0));
                daemon.follow(stream)
            },
        );
        let _ = events.send(Event::Failed(failure));
    });
    let silent = |what: &str| {
        let say = format!("The client {what} for {} seconds", silence.as_secs());
        Some((Code::Silent, say))
    };
    let mut heard = Instant::now();
    loop {
        match inbox.recv_timeout((silence / 10).min(Duration::from_secs(1))) {
            Ok(Event::Line(mut line)) => {
                heard = Instant::now();
                // Any other line only says that the client is there.
                if let Some(act) = line.remove("act") {
                    if let Err(failure) = desk.act(act) {
                        return Some(failure);
                    }
                }
            }
            Ok(Event::Failed(failure)) => return Some(failure),
            Ok(Event::Left) | Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if heard.elapsed() >= silence {
            return silent("said nothing");
        }
        if outbox.is_stuck(silence) {
            return silent("read nothing");
        }
        if desk.waits_for(silence / ANSWER_PART) {
            let say = "The daemon didn't answer in time what it was asked to do";
            return Some((Code::Failed, say.to_owned()));
        }
        outbox.keep_alive(silence / ALIVE_PART);
    }
}

/// Reads the client's lines until it goes or sends what isn't one.
fn read_client(stdin: &mut impl BufRead, events: &SyncSender<Event>) {
    loop {
        let mut line = Vec::new();
        let read = stdin
            .by_ref()
            .take(CLIENT_LINE_MAX as u64 + 1)
            .read_until(b'\n', &mut line);
        let event = match read {
            Err(_) => Event::Left,
            Ok(_) if line.pop_if(|last| *last == b'\n').is_none() => {
                if line.len() <= CLIENT_LINE_MAX {
                    Event::Left
                } else {
                    let say = format!("A line is longer than {CLIENT_LINE_MAX} bytes");
                    Event::Failed((Code::BadRequest, say))
                }
            }
            Ok(_) => match serde_json::from_slice(&line) {
                Ok(line) => Event::Line(line),
                Err(_) => {
                    let say = "A line isn't one JSON object".to_owned();
                    Event::Failed((Code::BadRequest, say))
                }
            },
        };
        let is_last = !matches!(event, Event::Line(_));
        if events.send(event).is_err() || is_last {
            return;
        }
    }
}

fn connect(socket: &Path) -> Result<(UnixStream, HostId), Failure> {
    let stream = UnixStream::connect(socket).map_err(|error| match error.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
            (Code::NotRunning, "Combine's daemon isn't running".into())
        }
        _ => (Code::Failed, format!("Can't reach the daemon: {error}")),
    })?;
    let host = greet(&stream)?;
    Ok((stream, host))
}

/// The exact handshake with the daemon.
fn greet(stream: &UnixStream) -> Result<HostId, Failure> {
    // macOS refuses a limit on a connection that the other side has ended by now.
    let ended = |_: io::Error| closed();
    stream.set_read_timeout(Some(FIRST)).map_err(ended)?;
    stream.set_write_timeout(Some(FIRST)).map_err(ended)?;
    let welcome = client_handshake(&mut &*stream, &mut &*stream).map_err(|error| match error {
        HandshakeError::VersionMismatch(_) => updating(),
        HandshakeError::Refused(error) if error.code == ErrorCode::VersionMismatch => updating(),
        HandshakeError::Closed => {
            let say = "The daemon closed the connection at once; it may have too many";
            (Code::Closed, say.to_owned())
        }
        HandshakeError::Read(ReadError::Io(error))
            if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
        {
            let say = "The daemon didn't answer within 10 seconds";
            (Code::Failed, say.to_owned())
        }
        HandshakeError::Read(ReadError::Io(_)) | HandshakeError::Write(_) => closed(),
        error => (Code::Failed, error.to_string()),
    })?;
    stream.set_read_timeout(None).map_err(ended)?;
    Ok(welcome.host_id)
}

fn updating() -> Failure {
    let say = "The running daemon is of another version than this program; it has to be restarted";
    (Code::Updating, say.to_owned())
}

fn closed() -> Failure {
    (Code::Closed, "The daemon ended the connection".to_owned())
}

/// What the daemon said and is asked. One lock holds all of it, so that a result goes out after
/// the list that it is about.
struct Desk {
    outbox: Arc<Outbox>,
    wall: Arc<dyn WallClock>,
    state: Mutex<DeskState>,
}

#[derive(Default)]
struct DeskState {
    lists: Lists,
    daemon: Option<UnixStream>,
    last: u64,
    /// What the daemon hasn't answered, by the number it was asked with.
    asked: BTreeMap<RequestId, (Act, Instant)>,
}

impl Desk {
    fn new(outbox: Arc<Outbox>, wall: Arc<dyn WallClock>) -> Desk {
        let state = Mutex::default();
        Desk {
            outbox,
            wall,
            state,
        }
    }

    fn state(&self) -> MutexGuard<'_, DeskState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks the daemon for what the client wants done, or says why not.
    fn act(&self, act: Value) -> Result<(), Failure> {
        let bad = |say: &str| (Code::BadRequest, say.to_owned());
        let act = Act::read(act).ok_or_else(|| bad("An act isn't made as it should be"))?;
        let mut state = self.state();
        let state = &mut *state;
        // Each act that the daemon hasn't answered has its place among them.
        if self.outbox.results() + state.asked.len() >= RESULTS_MAX {
            return Err(bad("The client takes no results"));
        }
        let request = RequestId(WATCH.0 + state.last + 1);
        let call = match &state.daemon {
            Some(daemon) if state.lists.is_begun() && state.asked.len() < ACTS_MAX => {
                let now_ms = self.wall.now_unix_ms();
                act.call(request, now_ms).map(|call| (daemon, call))
            }
            _ => Err(act.busy()),
        };
        match call {
            Ok((mut daemon, call)) => {
                write_message(&mut daemon, &call).map_err(|_| closed())?;
                state.last += 1;
                state.asked.insert(request, (act, Instant::now()));
            }
            Err(outcome) => self.outbox.put_result(lines::result(&act.id, outcome)),
        }
        Ok(())
    }

    /// Whether the daemon has left something unanswered for so long.
    fn waits_for(&self, limit: Duration) -> bool {
        let state = self.state();
        let mut asked = state.asked.values();
        asked.any(|(_, since)| since.elapsed() >= limit)
    }

    /// Puts each new state of the lists out, until the daemon's connection ends. It never waits for
    /// the client, since the daemon drops a connection that isn't read.
    fn follow(&self, stream: UnixStream) -> Failure {
        let watch = ClientMessage::WatchTerminals(WatchTerminals { request: WATCH });
        if write_message(&mut &stream, &watch).is_err() {
            return closed();
        }
        match stream.try_clone() {
            Ok(daemon) => self.state().daemon = Some(daemon),
            Err(error) => return (Code::Failed, error.to_string()),
        }
        let mut stream = BufReader::new(stream);
        loop {
            match read_message(&mut stream) {
                Ok(Some(message)) => {
                    if let Err(failure) = self.take(message) {
                        return failure;
                    }
                }
                Ok(None) | Err(ReadError::Io(_)) => return closed(),
                Err(ReadError::Decode(error)) => return (Code::Failed, error.to_string()),
            }
        }
    }

    fn take(&self, message: DaemonMessage) -> Result<(), Failure> {
        let mut state = self.state();
        let state = &mut *state;
        let (request, error) = match message {
            DaemonMessage::ItemSet(set) => (Some(set.request), None),
            DaemonMessage::QuestionAnswered(answered) => (Some(answered.request), None),
            // In the place of a list of terminals. Of that only the spaces' names are used.
            DaemonMessage::Error(error)
                if error.code == ErrorCode::Internal && error.message == too_large(TERMINALS) =>
            {
                if let Some(line) = state.lists.unname() {
                    self.outbox.put_list(line);
                }
                return Ok(());
            }
            DaemonMessage::Error(error) => (error.request, Some(error)),
            message => {
                if let Some(line) = state.lists.take(message) {
                    self.outbox.put_list(line);
                }
                return Ok(());
            }
        };
        let asked = request.and_then(|request| state.asked.remove(&request));
        match (asked, error) {
            // The daemon sends the lists that have changed before its answer.
            (Some((act, _)), error) => {
                let outcome = error.map_or(Outcome::Ok, |error| act.refusal(&state.lists, &error));
                self.outbox.put_result(lines::result(&act.id, outcome));
                Ok(())
            }
            (None, Some(error)) => Err((Code::Failed, error.trimmed_message().to_owned())),
            (None, None) => Ok(()),
        }
    }
}

/// Whether `out` takes a whole [`PIECE`] without waiting. What can't be asked, as a file, does.
fn has_room(out: BorrowedFd<'_>) -> bool {
    let ask = || {
        let mut poll = Poll::new()?;
        let fd = out.as_raw_fd();
        let registry = poll.registry();
        registry.register(&mut SourceFd(&fd), Token(0), Interest::WRITABLE)?;
        let mut events = Events::with_capacity(1);
        poll.poll(&mut events, Some(Duration::ZERO))?;
        Ok::<_, io::Error>(!events.is_empty())
    };
    ask().unwrap_or(true)
}

/// What is still to be written. Only the newest list is kept for a slow client.
#[derive(Default)]
struct Outbox {
    waiting: Mutex<Waiting>,
    changed: Condvar,
}

#[derive(Default)]
struct Waiting {
    line: Option<String>,
    list: Option<String>,
    /// How many lists there were, and which one was written last.
    lists: u64,
    told: u64,
    /// What came of the acts, each with the list that has to be written before it.
    results: VecDeque<(u64, String)>,
    /// One of them is being written.
    result_goes: bool,
    alive: bool,
    last: Option<String>,
    written: bool,
    /// When the last line was written, once there was one.
    said: Option<Instant>,
    /// Since when the client has taken nothing of what it has to take.
    writing: Option<Instant>,
}

impl Waiting {
    fn is_empty(&self) -> bool {
        self.line.is_none()
            && self.list.is_none()
            && self.results.is_empty()
            && !self.alive
            && self.last.is_none()
    }

    /// The next line but the last one. A result whose list was written goes before a newer list, so
    /// that lists that come fast don't keep it back.
    fn next(&mut self) -> Option<String> {
        if let Some(line) = self.line.take() {
            return Some(line);
        }
        let told = self.told;
        if let Some((_, result)) = self.results.pop_front_if(|(list, _)| *list <= told) {
            self.result_goes = true;
            return Some(result);
        }
        if let Some(list) = self.list.take() {
            self.told = self.lists;
            return Some(list);
        }
        std::mem::take(&mut self.alive).then(lines::alive)
    }
}

impl Outbox {
    fn change(&self, change: impl FnOnce(&mut Waiting)) {
        change(&mut self.waiting.lock().unwrap_or_else(PoisonError::into_inner));
        self.changed.notify_all();
    }

    fn put(&self, line: String) {
        self.change(|waiting| waiting.line = Some(line));
    }

    fn put_list(&self, line: String) {
        self.change(|waiting| {
            waiting.list = Some(line);
            waiting.lists += 1;
        });
    }

    /// After the newest list there is now.
    fn put_result(&self, line: String) {
        self.change(|waiting| waiting.results.push_back((waiting.lists, line)));
    }

    fn results(&self) -> usize {
        let waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.results.len() + usize::from(waiting.result_goes)
    }

    /// Lets the client know that the host is there, when it has said nothing for so long.
    fn keep_alive(&self, limit: Duration) {
        self.change(|waiting| {
            waiting.alive |= waiting.said.is_some_and(|said| said.elapsed() >= limit);
        });
    }

    /// Has `line` written after all others, and waits for that a while.
    fn close(&self, line: String) {
        self.change(|waiting| waiting.last = Some(line));
        let waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let unwritten = |waiting: &mut Waiting| !waiting.written;
        let _ = self.changed.wait_timeout_while(waiting, LAST, unwritten);
    }

    fn is_stuck(&self, limit: Duration) -> bool {
        let waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        waiting
            .writing
            .is_some_and(|since| since.elapsed() >= limit)
    }

    /// Writes the lines as they come, until the last one is written. Without room it writes byte by
    /// byte, so that a client that takes only a few is seen to.
    fn write_to(&self, out: &mut impl Write, has_room: impl Fn() -> bool) -> io::Result<()> {
        loop {
            let waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
            let nothing = |waiting: &mut Waiting| waiting.is_empty();
            let mut waiting = self
                .changed
                .wait_while(waiting, nothing)
                .unwrap_or_else(PoisonError::into_inner);
            let (is_last, line) = match waiting.next() {
                Some(line) => (false, line),
                None => (true, waiting.last.take().unwrap_or_default()),
            };
            drop(waiting);
            let line = line + "\n";
            let mut rest = line.as_bytes();
            let mut written = Ok(());
            while !rest.is_empty() && written.is_ok() {
                self.change(|waiting| waiting.writing = Some(Instant::now()));
                let most = if has_room() { PIECE } else { 1 };
                let (piece, later) = rest.split_at(most.min(rest.len()));
                written = out.write_all(piece).and_then(|()| out.flush());
                rest = later;
            }
            self.change(|waiting| {
                waiting.writing = None;
                waiting.result_goes = false;
                waiting.said = Some(Instant::now());
                waiting.alive = false;
            });
            if is_last || written.is_err() {
                self.change(|waiting| waiting.written = true);
                return written;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{channel, Sender};

    use super::*;

    /// Takes each write only when it is told to.
    struct Slow(Receiver<()>, Sender<String>);

    impl Write for Slow {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let _ = self.0.recv();
            let text = String::from_utf8(bytes.to_vec()).unwrap();
            self.1.send(text).unwrap();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_slow_client_gets_the_newest_list_and_then_the_end() {
        let outbox = Arc::new(Outbox::default());
        let (go, wait) = channel();
        let (tell, told) = channel();
        outbox.put("welcome".to_owned());
        outbox.put_list("old".to_owned());
        outbox.put_list("new".to_owned());
        let writer = Arc::clone(&outbox);
        let written =
            thread::spawn(move || writer.write_to(&mut Slow(wait, tell), || true).is_ok());
        drop(go);
        outbox.close("error".to_owned());
        assert!(written.join().unwrap());
        assert_eq!(told.iter().collect::<String>(), "welcome\nnew\nerror\n");
    }

    #[test]
    fn a_result_goes_after_its_own_list_and_before_a_newer_one() {
        let outbox = Outbox::default();
        let next = || outbox.waiting.lock().unwrap().next();
        outbox.put_result("none".to_owned());
        outbox.put_list("first".to_owned());
        outbox.put_result("of the first".to_owned());
        assert_eq!(next().unwrap(), "none");
        assert_eq!(next().unwrap(), "first");
        outbox.put_list("second".to_owned());
        outbox.put_result("of the second".to_owned());
        for line in ["of the first", "second", "of the second"] {
            assert_eq!(next().unwrap(), line);
        }
        assert!(next().is_none());
    }

    #[test]
    fn a_daemon_that_has_closed_already_is_told_as_that() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        drop(theirs);
        assert_eq!(greet(&ours).unwrap_err().0, Code::Closed);
    }

    fn events(input: &[u8]) -> Vec<Event> {
        let (send, events) = sync_channel(9);
        read_client(&mut io::BufReader::new(input), &send);
        drop(send);
        events.iter().collect()
    }

    #[test]
    fn a_line_has_a_limit_and_must_be_an_object() {
        let line = |len: usize| {
            let filler = "x".repeat(len - r#"{"a":""}"#.len());
            format!("{{\"a\":\"{filler}\"}}\n")
        };
        let [Event::Line(_), Event::Left] = &events(line(CLIENT_LINE_MAX).as_bytes())[..] else {
            panic!("the longest line wasn't taken");
        };
        for bad in [
            line(CLIENT_LINE_MAX + 1).as_str(),
            "[]\n",
            "\n",
            "{} {}\n",
            "{\"a\n",
        ] {
            let events = events(bad.as_bytes());
            assert!(
                matches!(&events[..], [Event::Failed((Code::BadRequest, _))]),
                "{bad:?}"
            );
        }
        // One that isn't ended was never sent.
        assert!(matches!(&events(b"{\"hello\":")[..], [Event::Left]));
    }
}
