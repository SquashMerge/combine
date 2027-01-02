//! What the daemon says, while something else may be under way.

use std::collections::VecDeque;
use std::io::{self, BufReader, ErrorKind, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    read_try_frame, write_try_frame, TryAnswer, TryAsk, TryFailure, TryFrame, TryRequest, TrySaid,
    TRY_FRAME_MAX,
};

use crate::run::note;

/// The daemon waits for each answer, so more than these wait for nothing.
const WAITING_MAX: usize = 16;

enum Heard {
    Asked(TryRequest),
    Gone(String),
}

pub struct Inbox {
    heard: Receiver<Heard>,
    waiting: VecDeque<TryRequest>,
    /// When the test is over, whatever is under way.
    over: Instant,
    /// Why the test ends, and the number of the `stop` that asked for it.
    pub end: Option<(String, Option<u64>)>,
}

pub struct Outbox {
    socket: UnixStream,
    /// How long one frame may take.
    limit: Duration,
    /// A frame wasn't taken whole, so nothing can follow it.
    pub is_broken: bool,
}

/// The daemon's socket is the standard input.
pub fn open(total: Duration, write: Duration) -> io::Result<(Inbox, Outbox)> {
    let socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    // Fails where it is no connected socket.
    socket.peer_addr()?;
    let out = socket.try_clone()?;
    let (tell, heard) = mpsc::sync_channel(WAITING_MAX);
    thread::spawn(move || {
        let mut from = BufReader::new(socket);
        loop {
            let said = match read_try_frame(&mut from) {
                Ok(Some(TryFrame::Message(bytes))) => match serde_json::from_slice(&bytes) {
                    Ok(request) => Heard::Asked(request),
                    Err(error) => {
                        Heard::Gone(format!("the daemon said what can't be read: {error}"))
                    }
                },
                Ok(Some(TryFrame::Picture { .. })) => {
                    Heard::Gone("the daemon sent a picture".into())
                }
                Ok(None) => Heard::Gone("the daemon is gone".into()),
                Err(error) => Heard::Gone(format!("the daemon is gone: {error}")),
            };
            let is_last = matches!(said, Heard::Gone(_));
            if tell.send(said).is_err() || is_last {
                return;
            }
        }
    });
    Ok((
        Inbox {
            heard,
            waiting: VecDeque::new(),
            over: Instant::now() + total,
            end: None,
        },
        Outbox {
            socket: out,
            limit: write,
            is_broken: false,
        },
    ))
}

impl Inbox {
    fn take_in(&mut self, heard: Heard) {
        match heard {
            Heard::Asked(TryRequest {
                id,
                ask: TryAsk::Stop {},
            }) => {
                self.end.get_or_insert(("it was asked to".into(), Some(id)));
            }
            Heard::Asked(request) if self.waiting.len() < WAITING_MAX => {
                self.waiting.push_back(request)
            }
            Heard::Asked(_) => {
                self.end
                    .get_or_insert(("the daemon asked too much at once".into(), None));
            }
            Heard::Gone(why) => {
                self.end.get_or_insert((why, None));
            }
        }
    }

    /// Whether the test shall end. Asked while a call is under way.
    pub fn is_ending(&mut self) -> bool {
        // A reader that is gone has said why before.
        while let Ok(heard) = self.heard.try_recv() {
            self.take_in(heard);
        }
        if Instant::now() >= self.over {
            self.end.get_or_insert(("its time is over".into(), None));
        }
        self.end.is_some()
    }

    /// The next request, if one comes in time.
    pub fn next(&mut self, wait: Duration) -> Option<TryRequest> {
        if self.is_ending() {
            return None;
        }
        if self.waiting.is_empty() {
            match self.heard.recv_timeout(wait) {
                Ok(heard) => self.take_in(heard),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.end.get_or_insert(("the daemon is gone".into(), None));
                }
            }
        }
        if self.end.is_some() {
            None
        } else {
            self.waiting.pop_front()
        }
    }
}

impl Outbox {
    pub fn say(&mut self, said: &TrySaid) {
        match serde_json::to_vec(said) {
            Ok(bytes) if bytes.len() < TRY_FRAME_MAX => self.write(&TryFrame::Message(bytes)),
            Ok(bytes) => {
                note(format_args!(
                    "an answer of {} bytes is too large",
                    bytes.len()
                ));
                // Whoever asked waits for an answer.
                if let TrySaid::Answer { id, .. } = said {
                    let answer = TryAnswer::Failed {
                        code: TryFailure::TooLarge,
                        say: "The answer is too large.".into(),
                        printed: None,
                    };
                    self.answer(*id, answer);
                }
            }
            Err(error) => note(format_args!("a message can't be written: {error}")),
        }
    }

    pub fn answer(&mut self, id: u64, answer: TryAnswer) {
        self.say(&TrySaid::Answer { id, answer });
    }

    pub fn picture(&mut self, number: u64, jpeg: Vec<u8>) {
        self.write(&TryFrame::Picture { number, jpeg });
    }

    fn write(&mut self, frame: &TryFrame) {
        if self.is_broken {
            return;
        }
        let mut to = Bounded {
            socket: &self.socket,
            end: Instant::now() + self.limit,
        };
        if let Err(error) = write_try_frame(&mut to, frame) {
            note(format_args!("the daemon doesn't read: {error}"));
            self.is_broken = true;
        }
    }
}

/// Writes until a moment, also to somebody who reads a little now and then.
struct Bounded<'a> {
    socket: &'a UnixStream,
    end: Instant,
}

impl Write for Bounded<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let left = self.end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        self.socket.set_write_timeout(Some(left))?;
        self.socket.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
