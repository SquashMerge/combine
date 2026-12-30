//! The bytes of one host session's forwarded connections. Each has two threads, and what is on its
//! way to the host is bounded, since it shares the connection with what the user types.

use std::collections::{BTreeMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use combine_protocol::{
    ClientMessage, HostId, OpenStream, RequestId, StreamClosed, StreamData, StreamEnd, StreamRoom,
    StreamsArrived, STREAMS_MAX, STREAMS_UP_MAX, STREAM_HEADER, STREAM_WINDOW,
};

use super::service::Hosts;

/// The most bytes read from a connection at once.
const READ_MAX: usize = 16 * 1024;
/// How long a tab may take none of what is left for it once the host closed the stream.
const DRAIN: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 10_000 });

enum ToTab {
    Bytes(Vec<u8>),
    End,
}

struct Stream {
    /// The port of this computer it came to.
    port: u16,
    /// None once the host closed it.
    to_tab: Option<Sender<ToTab>>,
    /// One descriptor a connection: the app may have few.
    socket: Arc<TcpStream>,
    /// How much more the host has room for.
    left: u32,
    /// The connection is over here; it counts until the host says so too.
    over: bool,
    /// Its writer runs. A stream the host closed counts until that has ended.
    writing: bool,
}

impl Stream {
    fn is_over(&self) -> bool {
        self.over || self.to_tab.is_none()
    }

    fn say(&self, to_tab: ToTab) {
        if let Some(writer) = &self.to_tab {
            let _ = writer.send(to_tab);
        }
    }
}

#[derive(Default)]
struct State {
    streams: BTreeMap<u64, Stream>,
    /// What each frame carries that was sent and isn't known to have arrived, in their order.
    frames: VecDeque<u32>,
    /// The bytes of those frames, headers and all: many short ones hold up a key as well.
    under_way: u32,
    ended: bool,
}

/// One session with a host, from its start to its end.
pub struct Session {
    host: HostId,
    /// The connection it is of. Nothing of it goes through a later one.
    number: u64,
    hosts: Arc<dyn Hosts>,
    state: Mutex<State>,
    changed: Condvar,
}

impl Session {
    pub fn new(host: HostId, number: u64, hosts: Arc<dyn Hosts>) -> Session {
        Session {
            host,
            number,
            hosts,
            state: Mutex::default(),
            changed: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// False when nothing goes to the host any more; `end` comes once the connection is gone.
    fn send(&self, message: ClientMessage) -> bool {
        self.hosts.send(&self.host, self.number, message)
    }

    /// Waits until the host takes one more stream. False once `stop` is set or the session ended.
    pub fn room(&self, stop: &AtomicBool) -> bool {
        self.with_room(stop).is_some()
    }

    fn with_room(&self, stop: &AtomicBool) -> Option<MutexGuard<'_, State>> {
        let mut state = self.state();
        loop {
            if stop.load(Ordering::SeqCst) || state.ended {
                return None;
            }
            if state.streams.len() < STREAMS_MAX {
                return Some(state);
            }
            state = self.wait(state);
        }
    }

    pub fn wake(&self) {
        // Under the lock, so that nobody is between looking and waiting.
        let _state = self.state();
        self.changed.notify_all();
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes over a connection a tab made. `number` is higher than any before it.
    pub fn open(
        self: &Arc<Self>,
        socket: TcpStream,
        forward: RequestId,
        number: impl FnOnce() -> u64,
        (port, v6): (u16, bool),
        stop: &AtomicBool,
    ) {
        let _ = socket.set_nodelay(true);
        let _ = socket.set_write_timeout(Some(DRAIN));
        let socket = Arc::new(socket);
        let (reads, writes) = (Arc::clone(&socket), Arc::clone(&socket));
        let (to_tab, from_host) = mpsc::channel();
        let id = {
            let Some(mut state) = self.with_room(stop) else {
                return;
            };
            // Numbered and sent under the lock: the host takes only rising numbers.
            let id = number();
            let stream = Stream {
                port,
                to_tab: Some(to_tab),
                socket,
                left: STREAM_WINDOW,
                over: false,
                writing: true,
            };
            let opens = ClientMessage::OpenStream(OpenStream {
                forward,
                stream: id,
                port,
                v6,
            });
            if !self.send(opens) {
                return;
            }
            state.streams.insert(id, stream);
            id
        };
        let (up, down) = (Arc::clone(self), Arc::clone(self));
        let started = thread::Builder::new()
            .name("app URL up".to_owned())
            .spawn(move || up.read(id, &reads))
            .and_then(|_| {
                thread::Builder::new()
                    .name("app URL down".to_owned())
                    .spawn(move || {
                        down.write(id, &writes, &from_host);
                        down.written(id);
                    })
            });
        if started.is_err() {
            self.over(id);
            self.written(id);
        }
    }

    /// What the tab says, to the host.
    fn read(&self, id: u64, mut socket: &TcpStream) {
        let mut bytes = vec![0; READ_MAX];
        loop {
            let Ok(read) = socket.read(&mut bytes) else {
                return self.over(id);
            };
            if read == 0 {
                let state = self.state();
                if state
                    .streams
                    .get(&id)
                    .is_some_and(|stream| !stream.is_over())
                {
                    self.send(ClientMessage::StreamEnd(StreamEnd { stream: id }));
                }
                return;
            }
            let mut rest = &bytes[..read];
            while !rest.is_empty() {
                let Some(now) = self.pass(id, rest) else {
                    return;
                };
                rest = &rest[now..];
            }
        }
    }

    /// Sends as many of `bytes` as may go now, once some may, and says how many. None when the
    /// stream is over. Noted and sent under the lock: the host's word that bytes arrived is of the
    /// frames in the order they went.
    fn pass(&self, id: u64, bytes: &[u8]) -> Option<usize> {
        let mut state = self.state();
        loop {
            let under_way = state.under_way;
            let stream = state
                .streams
                .get_mut(&id)
                .filter(|stream| !stream.is_over())?;
            let want = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
            let now = want
                .min(stream.left)
                .min(STREAMS_UP_MAX.saturating_sub(under_way + STREAM_HEADER));
            if now > 0 {
                stream.left -= now;
                state.frames.push_back(now);
                state.under_way += now + STREAM_HEADER;
                let now = now as usize;
                self.send(ClientMessage::StreamData(StreamData {
                    stream: id,
                    bytes: bytes[..now].to_vec(),
                }));
                return Some(now);
            }
            state = self.wait(state);
        }
    }

    /// What the program says, to the tab.
    fn write(&self, id: u64, socket: &TcpStream, from_host: &Receiver<ToTab>) {
        while let Ok(said) = from_host.recv() {
            match said {
                ToTab::Bytes(bytes) => {
                    if !self.write_all(id, socket, &bytes) {
                        let _ = socket.shutdown(Shutdown::Both);
                        return self.over(id);
                    }
                    let bytes = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
                    self.send(ClientMessage::StreamRoom(StreamRoom { stream: id, bytes }));
                }
                ToTab::End => {
                    let _ = socket.shutdown(Shutdown::Write);
                }
            }
        }
        // The host closed it, and all it said before has been written.
        let _ = socket.shutdown(Shutdown::Both);
    }

    /// False when the connection broke, or the tab takes nothing more of a stream that is closed.
    fn write_all(&self, id: u64, mut socket: &TcpStream, mut rest: &[u8]) -> bool {
        while !rest.is_empty() {
            // Before the write: a stream closed during it has the whole time still.
            let closed = self.state().streams.get(&id).is_none_or(Stream::is_over);
            match socket.write(rest) {
                Ok(0) => return false,
                Ok(written) => rest = &rest[written..],
                Err(error) => match error.kind() {
                    ErrorKind::Interrupted => {}
                    ErrorKind::WouldBlock | ErrorKind::TimedOut if !closed => {}
                    _ => return false,
                },
            }
        }
        true
    }

    /// The writer has ended.
    fn written(&self, id: u64) {
        let mut state = self.state();
        if let Some(stream) = state.streams.get_mut(&id) {
            stream.writing = false;
            if stream.to_tab.is_none() {
                state.streams.remove(&id);
            }
        }
        self.changed.notify_all();
    }

    /// The connection broke here.
    fn over(&self, id: u64) {
        let mut state = self.state();
        if let Some(stream) = state
            .streams
            .get_mut(&id)
            .filter(|stream| !stream.is_over())
        {
            stream.over = true;
            let _ = stream.socket.shutdown(Shutdown::Both);
            self.send(ClientMessage::StreamClosed(StreamClosed {
                stream: id,
                refused: false,
            }));
        }
        self.changed.notify_all();
    }

    pub fn data(&self, data: StreamData) {
        let bytes = u32::try_from(data.bytes.len()).unwrap_or(u32::MAX);
        if let Some(stream) = self.state().streams.get(&data.stream) {
            stream.say(ToTab::Bytes(data.bytes));
        }
        self.send(ClientMessage::StreamsArrived(StreamsArrived { bytes }));
    }

    pub fn host_room(&self, room: &StreamRoom) {
        if let Some(stream) = self.state().streams.get_mut(&room.stream) {
            stream.left = stream.left.saturating_add(room.bytes);
        }
        self.changed.notify_all();
    }

    /// The host has this much more of what the frames carry.
    pub fn arrived(&self, mut bytes: u32) {
        let mut state = self.state();
        while let Some(first) = state.frames.front_mut() {
            if *first > bytes {
                *first -= bytes;
                state.under_way -= bytes;
                break;
            }
            bytes -= *first;
            let whole = *first + STREAM_HEADER;
            state.frames.pop_front();
            state.under_way -= whole;
        }
        self.changed.notify_all();
    }

    pub fn program_ended(&self, id: u64) {
        if let Some(stream) = self.state().streams.get(&id) {
            stream.say(ToTab::End);
        }
    }

    /// The host closed a stream.
    pub fn closed(&self, id: u64) {
        let mut state = self.state();
        if let Some(stream) = state.streams.get_mut(&id) {
            // With the sender gone the writer ends, once it has written what came before.
            stream.to_tab = None;
            if !stream.writing {
                state.streams.remove(&id);
            }
        }
        self.changed.notify_all();
    }

    /// The port a stream came to, while it is known.
    pub fn port_of(&self, id: u64) -> Option<u16> {
        self.state().streams.get(&id).map(|stream| stream.port)
    }

    /// Drops the connections to a port no tab needs any more.
    pub fn stop(&self, port: u16) {
        let state = self.state();
        for stream in state.streams.values().filter(|s| s.port == port) {
            let _ = stream.socket.shutdown(Shutdown::Both);
        }
    }

    /// The session is over, and every connection with it.
    pub fn end(&self) {
        let mut state = self.state();
        state.ended = true;
        for stream in std::mem::take(&mut state.streams).into_values() {
            let _ = stream.socket.shutdown(Shutdown::Both);
        }
        self.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::{OnceLock, Weak};
    use std::time::Instant;

    use combine_protocol::AppUrl;

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    /// The way to a host. It says of each frame whether the session was locked as it was sent.
    struct Sent(Mutex<Sender<(StreamData, bool)>>, OnceLock<Weak<Session>>);

    fn session() -> (Arc<Session>, Receiver<(StreamData, bool)>) {
        let (tx, sent) = mpsc::channel();
        let hosts = Arc::new(Sent(Mutex::new(tx), OnceLock::new()));
        let session = Session::new(HostId("h".to_owned()), 1, hosts.clone());
        let session = Arc::new(session);
        let _ = hosts.1.set(Arc::downgrade(&session));
        (session, sent)
    }

    impl Hosts for Sent {
        fn is_this_mac(&self, _: &HostId) -> bool {
            false
        }
        fn start(&self, _: &HostId, _: u64, _: &str, _: &AppUrl) -> Option<RequestId> {
            None
        }
        fn send(&self, _: &HostId, _: u64, message: ClientMessage) -> bool {
            if let ClientMessage::StreamData(data) = message {
                let session = self.1.get().and_then(Weak::upgrade);
                let locked = session.is_some_and(|session| session.state.try_lock().is_err());
                return self.0.lock().unwrap().send((data, locked)).is_ok();
            }
            true
        }
    }

    /// A connection that takes nothing more.
    struct Gone;

    impl Hosts for Gone {
        fn is_this_mac(&self, _: &HostId) -> bool {
            false
        }
        fn start(&self, _: &HostId, _: u64, _: &str, _: &AppUrl) -> Option<RequestId> {
            None
        }
        fn send(&self, _: &HostId, _: u64, _: ClientMessage) -> bool {
            false
        }
    }

    #[test]
    fn a_closed_stream_counts_until_the_tab_has_the_rest_or_takes_none() {
        let (session, _sent) = session();
        let at = TcpListener::bind("127.0.0.1:0").unwrap();
        let open = |id| {
            let tab = TcpStream::connect(at.local_addr().unwrap()).unwrap();
            let (socket, _) = at.accept().unwrap();
            let port = (3000, false);
            session.open(socket, RequestId(1), || id, port, &AtomicBool::default());
            // More than the system keeps for a connection.
            let bytes = vec![7; 16 * 1024 * 1024];
            session.data(StreamData { stream: id, bytes });
            session.closed(id);
            assert_eq!(session.port_of(id), Some(3000));
            tab
        };
        let gone = |id| {
            let until = Instant::now() + WAIT;
            while session.port_of(id).is_some() {
                assert!(Instant::now() < until, "stream {id} stays");
                thread::sleep(Duration::from_millis(10));
            }
        };
        let mut reads = open(1);
        let mut all = Vec::new();
        reads.set_read_timeout(Some(WAIT)).unwrap();
        reads.read_to_end(&mut all).unwrap();
        assert_eq!(all.len(), 16 * 1024 * 1024);
        gone(1);
        let _stops = open(2);
        gone(2);
    }

    #[test]
    fn a_stream_the_connection_doesnt_take_has_no_place() {
        let hosts: Arc<dyn Hosts> = Arc::new(Gone);
        let session = Arc::new(Session::new(HostId("h".to_owned()), 1, hosts));
        let at = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut tab = TcpStream::connect(at.local_addr().unwrap()).unwrap();
        let (socket, _) = at.accept().unwrap();
        let port = (3000, false);
        session.open(socket, RequestId(1), || 1, port, &AtomicBool::default());
        assert_eq!(session.port_of(1), None);
        tab.set_read_timeout(Some(WAIT)).unwrap();
        assert_eq!(tab.read(&mut [0; 1]).unwrap(), 0);
    }

    #[test]
    fn what_arrived_is_of_the_frames_in_the_order_they_went() {
        let (session, sent) = session();
        let at = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut tabs = Vec::new();
        for id in 1..=3 {
            let tab = TcpStream::connect(at.local_addr().unwrap()).unwrap();
            let (socket, _) = at.accept().unwrap();
            let port = (3000, false);
            session.open(socket, RequestId(1), || id, port, &AtomicBool::default());
            tabs.push(tab);
        }
        // Each is noted and sent under one lock, so no other can come between the two.
        tabs[0].write_all(&[7]).unwrap();
        let (first, locked) = sent.recv_timeout(WAIT).unwrap();
        assert!(locked);
        for (tab, bytes) in tabs[1..].iter_mut().zip([1, 100]) {
            tab.write_all(&vec![7; bytes]).unwrap();
        }
        let rest = std::iter::repeat_with(|| sent.recv_timeout(WAIT).unwrap().0).take(2);
        let mut left: Vec<u32> = std::iter::once(first)
            .chain(rest)
            .map(|data| u32::try_from(data.bytes.len()).unwrap())
            .collect();
        while !left.is_empty() {
            let of_all: u32 = left.iter().map(|bytes| bytes + STREAM_HEADER).sum();
            assert_eq!(session.state().under_way, of_all, "{left:?}");
            session.arrived(left.remove(0));
        }
        assert_eq!(session.state().under_way, 0);
    }
}
