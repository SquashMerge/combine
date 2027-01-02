//! What the daemon says, while something else may be under way.

use std::collections::VecDeque;
use std::io::{self, BufReader};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::Duration;

use combine_protocol::{
    read_try_frame, write_try_frame, TryAnswer, TryAsk, TryFrame, TryRequest, TrySaid,
};

/// The daemon waits for each answer, so more than these wait for nothing.
const WAITING_MAX: usize = 16;

enum Heard {
    Asked(TryRequest),
    Gone(String),
}

pub struct Inbox {
    heard: Receiver<Heard>,
    waiting: VecDeque<TryRequest>,
    /// Why the test ends, and the number of the `stop` that asked for it.
    pub end: Option<(String, Option<u64>)>,
}

pub struct Outbox(UnixStream);

/// The daemon's socket is the standard input.
pub fn open() -> io::Result<(Inbox, Outbox)> {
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
                Ok(Some(TryFrame::Picture(_))) => Heard::Gone("the daemon sent a picture".into()),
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
            end: None,
        },
        Outbox(out),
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
        loop {
            match self.heard.try_recv() {
                Ok(heard) => self.take_in(heard),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return self.end.is_some(),
            }
        }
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
    /// A daemon that is gone is noticed by the inbox.
    pub fn say(&mut self, said: &TrySaid) {
        match serde_json::to_vec(said) {
            Ok(bytes) => self.write(&TryFrame::Message(bytes)),
            Err(error) => eprintln!("combine-try: a message can't be written: {error}"),
        }
    }

    pub fn answer(&mut self, id: u64, answer: TryAnswer) {
        self.say(&TrySaid::Answer { id, answer });
    }

    pub fn picture(&mut self, jpeg: Vec<u8>) {
        self.write(&TryFrame::Picture(jpeg));
    }

    fn write(&mut self, frame: &TryFrame) {
        if let Err(error) = write_try_frame(&mut self.0, frame) {
            eprintln!("combine-try: nobody reads: {error}");
        }
    }
}
