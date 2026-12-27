//! A space's app URLs (#520): which of them may open here, and the connections an app has
//! forwarded to them. A forward stands on one URL with its ports, as the space's settings have it
//! and the user approved it; that is asked again for every stream it opens. The bytes share the
//! app's connection with its terminals, so what is under way is bounded, and more tightly while a
//! terminal is in use.

use std::collections::{BTreeMap, VecDeque};
use std::ops::Bound;

use combine_protocol::{
    AppUrl, AppUrlEntry, AppUrls, ErrorCode, ForwardEndReason, RequestId, STREAMS_MAX,
    STREAM_CHUNK, STREAM_WINDOW,
};
use serde_json::Value;

use crate::model::{Millis, SpaceId, SpaceSettings, TrustFile, ValueApproval, APP_URL_KEY};

/// The most forwards of a connection: more than an app has tabs loaded.
pub const FORWARDS_MAX: usize = 32;
/// The most bytes of the streams under way to an app.
const UNDER_WAY_MAX: u32 = 256 * 1024;
/// The same while a terminal of the app is in use: the next output waits behind no more.
const UNDER_WAY_MAX_BUSY: u32 = 64 * 1024;
/// How long a terminal counts as in use after its last output or input.
const TERMINAL_IN_USE: u64 = 1_000;
/// A stream without a byte in either direction for this long is closed. A page that waits for its
/// server's news is silent for long.
const IDLE_MAX: u64 = 2 * 60 * 60 * 1_000;
/// The same once one side said that it is done.
const IDLE_MAX_ENDING: u64 = 2 * 60 * 1_000;

/// Whether the user lets `app` open in `space`.
pub fn app_url_allowed(trust: &TrustFile, space: &SpaceId, app: &AppUrl) -> bool {
    let grant = Value::String(app.grant());
    trust
        .values()
        .iter()
        .any(|record| record.space == space.0 && record.key == APP_URL_KEY && record.value == grant)
}

/// The record that lets `app` open in `space`.
pub fn app_url_approval(space: &SpaceId, app: &AppUrl, at_ms: u64) -> ValueApproval {
    ValueApproval {
        space: space.0.clone(),
        key: APP_URL_KEY.to_owned(),
        value: Value::String(app.grant()),
        at_ms,
    }
}

/// What a user's save approves: what they added, or gave another address or other ports. What was
/// there before keeps waiting if it did. The other way round, it is what the save takes out.
pub fn app_urls_typed(before: &[AppUrl], after: &[AppUrl]) -> Vec<AppUrl> {
    after
        .iter()
        .filter(|app| !before.iter().any(|old| old.grant() == app.grant()))
        .cloned()
        .collect()
}

/// What an app is told of the space's URLs. `settings` is what the space's file holds, `None` for
/// no file, or why it can't be used.
pub fn app_url_list(
    space: &SpaceId,
    settings: Result<Option<&SpaceSettings>, &str>,
    trust: &TrustFile,
) -> AppUrls {
    let urls = |settings: &SpaceSettings| {
        settings
            .app_urls
            .iter()
            .map(|app| AppUrlEntry {
                app: app.clone(),
                allowed: app_url_allowed(trust, space, app),
            })
            .collect()
    };
    AppUrls {
        space: space.0.clone(),
        urls: settings.ok().flatten().map(urls).unwrap_or_default(),
        problem: settings.err().map(str::to_owned),
    }
}

/// Whether a forward to `app` may stand now, and why not.
pub fn app_url_standing(
    space: &SpaceId,
    app: &AppUrl,
    settings: Result<Option<&SpaceSettings>, &str>,
    trust: &TrustFile,
) -> Result<(), ForwardEndReason> {
    let listed = settings.ok().flatten().is_some_and(|settings| {
        settings
            .app_urls
            .iter()
            .any(|other| other.grant() == app.grant())
    });
    if !listed {
        Err(ForwardEndReason::Removed)
    } else if !app_url_allowed(trust, space, app) {
        Err(ForwardEndReason::NotApproved)
    } else {
        Ok(())
    }
}

/// How a forward that may not stand is refused.
pub fn forward_refusal(reason: ForwardEndReason) -> (ErrorCode, &'static str) {
    match reason {
        ForwardEndReason::Removed => (
            ErrorCode::InvalidRequest,
            "the space's settings don't have that app URL with those ports",
        ),
        ForwardEndReason::NotApproved => (ErrorCode::NotApproved, "the app URL waits for the user"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forward {
    pub space: SpaceId,
    pub app: AppUrl,
}

/// Why a stream wasn't opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamRefusal {
    /// The number was used, which would mix two streams up. The connection is at fault.
    Reused,
    /// No such forward, or its URL doesn't name the port.
    NotNamed,
    TooMany,
}

/// What the app may be sent of its streams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamOut {
    Opened(u64),
    Data(u64, Vec<u8>),
    /// The program had this many bytes of the stream.
    Room(u64, u32),
    Arrived(u32),
    /// The program has no more to say.
    End(u64),
    Closed {
        stream: u64,
        refused: bool,
    },
}

#[derive(Debug)]
struct Stream {
    forward: RequestId,
    port: u16,
    /// What the program said and the app wasn't sent yet: at most [`STREAM_WINDOW`], since no
    /// more is read from the program before the app has made room.
    waiting: VecDeque<Vec<u8>>,
    /// The program is done, which the app is told after `waiting`.
    program_ended: bool,
    end_sent: bool,
    app_ended: bool,
    /// What the app was sent and hasn't made room for again.
    unread: u32,
    /// How much more the app may send.
    left: u32,
    active: Millis,
}

/// The forwards of one connection, and their streams.
#[derive(Debug, Default)]
pub struct Forwards {
    forwards: BTreeMap<RequestId, Forward>,
    streams: BTreeMap<u64, Stream>,
    /// The highest number a stream had.
    last: Option<u64>,
    /// What the app is owed before any data.
    notes: VecDeque<StreamOut>,
    /// What arrived from the app since it was told last.
    arrived: u32,
    /// What was sent and the app hasn't said arrived.
    under_way: u32,
    /// The stream served last.
    served: u64,
    terminal_used: Option<Millis>,
}

impl Forwards {
    pub fn start(&mut self, forward: RequestId, space: SpaceId, app: AppUrl) -> bool {
        let room = self.forwards.len() < FORWARDS_MAX && !self.forwards.contains_key(&forward);
        if room {
            self.forwards.insert(forward, Forward { space, app });
        }
        room
    }

    pub fn iter(&self) -> impl Iterator<Item = (RequestId, &Forward)> {
        self.forwards.iter().map(|(id, forward)| (*id, forward))
    }

    pub fn get(&self, forward: RequestId) -> Option<&Forward> {
        self.forwards.get(&forward)
    }

    /// Ends a forward and gives its streams, whose connections are to be dropped. Two URLs of one
    /// program share its port, and the app can't tell which of their pages made a connection, so
    /// a stream goes on under another forward that names its port.
    pub fn stop(&mut self, forward: RequestId) -> Vec<u64> {
        self.forwards.remove(&forward);
        let mut over = Vec::new();
        for (id, stream) in &mut self.streams {
            if stream.forward != forward {
                continue;
            }
            let names =
                |(_, other): &(&RequestId, &Forward)| other.app.all_ports().contains(&stream.port);
            match self.forwards.iter().find(names) {
                Some((other, _)) => stream.forward = *other,
                None => over.push(*id),
            }
        }
        for stream in &over {
            self.closed(*stream, false);
        }
        over
    }

    /// Takes in a new stream. The caller has asked whether its forward stands.
    pub fn open(
        &mut self,
        forward: RequestId,
        stream: u64,
        port: u16,
        now: Millis,
    ) -> Result<(), StreamRefusal> {
        if self.last.is_some_and(|last| stream <= last) {
            return Err(StreamRefusal::Reused);
        }
        self.last = Some(stream);
        let named = self
            .forwards
            .get(&forward)
            .is_some_and(|forward| forward.app.all_ports().contains(&port));
        if !named || self.streams.len() >= STREAMS_MAX {
            self.notes.push_back(StreamOut::Closed {
                stream,
                refused: false,
            });
            return Err(if named {
                StreamRefusal::TooMany
            } else {
                StreamRefusal::NotNamed
            });
        }
        self.streams.insert(
            stream,
            Stream {
                forward,
                port,
                left: STREAM_WINDOW,
                active: now,
                waiting: VecDeque::new(),
                program_ended: false,
                end_sent: false,
                app_ended: false,
                unread: 0,
            },
        );
        Ok(())
    }

    /// The connection to the program is made.
    pub fn opened(&mut self, stream: u64) {
        if self.streams.contains_key(&stream) {
            self.notes.push_back(StreamOut::Opened(stream));
        }
    }

    /// Bytes from the app. False when it had no room for them: the stream is then closed, and its
    /// connection is to be dropped. They count as arrived in any case.
    pub fn from_app(&mut self, stream: u64, bytes: usize, now: Millis) -> bool {
        let bytes = u32::try_from(bytes).unwrap_or(u32::MAX);
        self.arrived = self.arrived.saturating_add(bytes);
        let Some(entry) = self.streams.get_mut(&stream) else {
            return true;
        };
        entry.active = now;
        match entry.left.checked_sub(bytes).filter(|_| !entry.app_ended) {
            Some(left) => {
                entry.left = left;
                true
            }
            None => {
                self.closed(stream, false);
                false
            }
        }
    }

    /// The program took bytes of the app's.
    pub fn taken(&mut self, stream: u64, bytes: u32, now: Millis) {
        if let Some(entry) = self.streams.get_mut(&stream) {
            entry.active = now;
            entry.left = entry.left.saturating_add(bytes);
            self.notes.push_back(StreamOut::Room(stream, bytes));
        }
    }

    /// The app has no more to say. False when it said so before.
    pub fn app_ended(&mut self, stream: u64, now: Millis) -> bool {
        let entry = self.streams.get_mut(&stream).filter(|s| !s.app_ended);
        entry.is_some_and(|entry| {
            entry.app_ended = true;
            entry.active = now;
            true
        })
    }

    /// The app has room for `bytes` more. How many of them it was sent before: only so much more may
    /// be read from the program.
    pub fn app_took(&mut self, stream: u64, bytes: u32) -> u32 {
        self.streams.get_mut(&stream).map_or(0, |entry| {
            let took = bytes.min(entry.unread);
            entry.unread -= took;
            took
        })
    }

    /// Bytes from the program.
    pub fn from_program(&mut self, stream: u64, bytes: Vec<u8>, now: Millis) {
        if let Some(entry) = self.streams.get_mut(&stream) {
            entry.active = now;
            entry.waiting.push_back(bytes);
        }
    }

    pub fn program_ended(&mut self, stream: u64) {
        if let Some(entry) = self.streams.get_mut(&stream) {
            entry.program_ended = true;
        }
    }

    pub fn has(&self, stream: u64) -> bool {
        self.streams.contains_key(&stream)
    }

    /// Forgets a stream and what waits of it. The app hears so once, whichever side closed it, and
    /// only then has room for another.
    pub fn closed(&mut self, stream: u64, refused: bool) {
        if self.streams.remove(&stream).is_some() {
            self.notes.push_back(StreamOut::Closed { stream, refused });
        }
    }

    /// The app says that bytes arrived.
    pub fn arrived(&mut self, bytes: u32) {
        self.under_way = self.under_way.saturating_sub(bytes);
    }

    /// A terminal of the app had output or input.
    pub fn terminal_used(&mut self, now: Millis) {
        if !self.forwards.is_empty() {
            self.terminal_used = Some(now);
        }
    }

    fn room(&self, now: Millis) -> u32 {
        let in_use = self
            .terminal_used
            .is_some_and(|at| now.0.saturating_sub(at.0) < TERMINAL_IN_USE);
        let most = if in_use {
            UNDER_WAY_MAX_BUSY
        } else {
            UNDER_WAY_MAX
        };
        most.saturating_sub(self.under_way)
    }

    /// Whether [`Forwards::take`] has something for the app.
    pub fn pending(&self, now: Millis) -> bool {
        !self.notes.is_empty()
            || self.arrived > 0
            || self.streams.values().any(|stream| {
                if stream.waiting.is_empty() {
                    stream.program_ended && !stream.end_sent
                } else {
                    self.room(now) > 0
                }
            })
    }

    /// What goes to the app now: the notes, then data of each stream in turn, as far as the
    /// connection has room.
    pub fn take(&mut self, now: Millis) -> Vec<StreamOut> {
        let mut out = Vec::new();
        if self.arrived > 0 {
            out.push(StreamOut::Arrived(std::mem::take(&mut self.arrived)));
        }
        let mut closed = Vec::new();
        for note in self.notes.drain(..) {
            match note {
                StreamOut::Closed { .. } => closed.push(note),
                note => out.push(note),
            }
        }
        let mut room = usize::try_from(self.room(now)).unwrap_or(usize::MAX);
        while room > 0 {
            let ready = |stream: &Stream| !stream.waiting.is_empty();
            let after = self
                .streams
                .range((Bound::Excluded(self.served), Bound::Unbounded));
            let next = after
                .chain(self.streams.range(..=self.served))
                .find(|(_, stream)| ready(stream))
                .map(|(id, _)| *id);
            let Some((id, stream)) =
                next.and_then(|id| self.streams.get_mut(&id).map(|stream| (id, stream)))
            else {
                break;
            };
            self.served = id;
            let bytes = chunk(&mut stream.waiting, room.min(STREAM_CHUNK));
            room -= bytes.len().min(room);
            let sent = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
            stream.unread = stream.unread.saturating_add(sent);
            self.under_way = self.under_way.saturating_add(sent);
            out.push(StreamOut::Data(id, bytes));
        }
        for (id, stream) in &mut self.streams {
            if stream.program_ended && !stream.end_sent && stream.waiting.is_empty() {
                stream.end_sent = true;
                stream.active = now;
                out.push(StreamOut::End(*id));
            }
        }
        out.extend(closed);
        out
    }

    /// The streams that had no byte for too long.
    pub fn idle(&self, now: Millis) -> Vec<u64> {
        let idle = |stream: &Stream| {
            let most = if stream.end_sent || stream.app_ended {
                IDLE_MAX_ENDING
            } else {
                IDLE_MAX
            };
            now.0.saturating_sub(stream.active.0) >= most
        };
        self.streams
            .iter()
            .filter(|(_, stream)| idle(stream))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Whether every byte the program said was handed over, and its end if it came to one: a
    /// connection that broke has none.
    pub fn delivered(&self, stream: u64) -> bool {
        self.streams.get(&stream).is_none_or(|stream| {
            stream.waiting.is_empty() && (stream.end_sent || !stream.program_ended)
        })
    }
}

/// Up to `most` bytes from the front of `waiting`, small pieces put together.
fn chunk(waiting: &mut VecDeque<Vec<u8>>, most: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    while out.len() < most {
        let Some(mut piece) = waiting.pop_front() else {
            break;
        };
        let left = most - out.len();
        if piece.len() > left {
            waiting.push_front(piece.split_off(left));
        }
        if out.is_empty() {
            out = piece;
        } else {
            out.extend_from_slice(&piece);
        }
    }
    out
}
