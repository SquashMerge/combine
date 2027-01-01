//! `combined connect-client`: what a client on another device starts through its SSH login. It
//! speaks this release's exact protocol with the daemon and a small one with a version of its own
//! on stdin and stdout, one JSON object a line (SPEC.md, "The interface for outside clients").
//! So far it only tells.

mod lines;

use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::{AsFd as _, AsRawFd as _, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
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
use lines::{Code, Lists, VERSIONS};

/// The most bytes of a line from the client, without its line feed.
const CLIENT_LINE_MAX: usize = 16 * 1024;
/// How long the client has for its first line, and the daemon for its first answer.
const FIRST: Duration = Duration::from_secs(10);
/// How long the client may say nothing after its hello, or take nothing of what is written to it.
/// Three of its signs of life may come in that time.
pub const SILENCE: Duration = Duration::from_secs(90);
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
pub fn run(socket: Result<PathBuf, String>, silence: Duration) -> ExitCode {
    // Small, so that a client that says much is read no faster than it is heard.
    let (events, inbox) = sync_channel(1);
    let from_client = events.clone();
    thread::spawn(move || read_client(&mut BufReader::new(io::stdin()), &from_client));
    let outbox = Arc::new(Outbox::default());
    let Some((code, say)) = serve(socket, &inbox, events, &outbox, silence) else {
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
    let out = Arc::clone(outbox);
    // Beside this, so that the client is heard while the daemon takes its time.
    thread::spawn(move || {
        let failure = connect(&socket).map_or_else(
            |failure| failure,
            |(stream, host)| {
                out.put(lines::welcome(*version, &host.0));
                follow(stream, &out)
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
            // No line after the hello has a meaning yet, but that the client is there.
            Ok(Event::Line(_)) => heard = Instant::now(),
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

/// Puts each new state of the lists out, until the daemon's connection ends. It never waits for
/// the client, since the daemon drops a connection that isn't read.
fn follow(stream: UnixStream, outbox: &Outbox) -> Failure {
    let watch = ClientMessage::WatchTerminals(WatchTerminals { request: WATCH });
    if write_message(&mut &stream, &watch).is_err() {
        return closed();
    }
    let mut lists = Lists::default();
    let unnamed = too_large(TERMINALS);
    let mut stream = BufReader::new(stream);
    loop {
        match read_message(&mut stream) {
            // In the place of a list of terminals. Of that only the spaces' names are used.
            Ok(Some(DaemonMessage::Error(error)))
                if error.code == ErrorCode::Internal && error.message == unnamed =>
            {
                if let Some(line) = lists.unname() {
                    outbox.put_list(line);
                }
            }
            Ok(Some(DaemonMessage::Error(error))) => {
                return (Code::Failed, error.trimmed_message().to_owned());
            }
            Ok(Some(message)) => {
                if let Some(line) = lists.take(message) {
                    outbox.put_list(line);
                }
            }
            Ok(None) | Err(ReadError::Io(_)) => return closed(),
            Err(ReadError::Decode(error)) => return (Code::Failed, error.to_string()),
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
    last: Option<String>,
    written: bool,
    /// Since when the client has taken nothing of what it has to take.
    writing: Option<Instant>,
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
        self.change(|waiting| waiting.list = Some(line));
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
            let nothing = |waiting: &mut Waiting| {
                waiting.line.is_none() && waiting.list.is_none() && waiting.last.is_none()
            };
            let mut waiting = self
                .changed
                .wait_while(waiting, nothing)
                .unwrap_or_else(PoisonError::into_inner);
            let line = waiting.line.take().or_else(|| waiting.list.take());
            let (is_last, line) = match line {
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
            self.change(|waiting| waiting.writing = None);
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
    fn a_line_may_be_16_kib_and_must_be_an_object() {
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
