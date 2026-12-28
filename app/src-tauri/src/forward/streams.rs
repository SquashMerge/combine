//! The bytes of one host session's forwarded connections. Each has two threads, and what is on its
//! way to the host is bounded, since it shares the connection with what the user types.

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use combine_protocol::{
    ClientMessage, HostId, OpenStream, RequestId, StreamClosed, StreamData, StreamEnd, StreamRoom,
    StreamsArrived, STREAMS_MAX, STREAMS_UP_MAX, STREAM_HEADER, STREAM_WINDOW,
};

use super::service::Hosts;

/// The most bytes read from a connection at once.
const READ_MAX: usize = 16 * 1024;

enum ToTab {
    Bytes(Vec<u8>),
    End,
}

struct Stream {
    /// The port of this Mac it came to.
    port: u16,
    to_tab: Sender<ToTab>,
    /// One descriptor a connection: the app may have few.
    socket: Arc<TcpStream>,
    /// How much more the host has room for.
    left: u32,
    /// The connection is over here; it counts until the host says so too.
    over: bool,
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

    fn send(&self, message: ClientMessage) {
        // It fails only when the connection is gone, and then `end` comes.
        let _ = self.hosts.send(&self.host, self.number, message);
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
                to_tab,
                socket,
                left: STREAM_WINDOW,
                over: false,
            };
            state.streams.insert(id, stream);
            self.send(ClientMessage::OpenStream(OpenStream {
                forward,
                stream: id,
                port,
                v6,
            }));
            id
        };
        let (up, down) = (Arc::clone(self), Arc::clone(self));
        let started = thread::Builder::new()
            .name("app URL up".to_owned())
            .spawn(move || up.read(id, &reads))
            .and_then(|_| {
                thread::Builder::new()
                    .name("app URL down".to_owned())
                    .spawn(move || down.write(id, &writes, &from_host))
            });
        if started.is_err() {
            self.over(id);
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
                if state.streams.get(&id).is_some_and(|stream| !stream.over) {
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
            let stream = state.streams.get_mut(&id).filter(|stream| !stream.over)?;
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
    fn write(&self, id: u64, mut socket: &TcpStream, from_host: &Receiver<ToTab>) {
        while let Ok(said) = from_host.recv() {
            match said {
                ToTab::Bytes(bytes) => {
                    if socket.write_all(&bytes).is_err() {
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

    /// The connection broke here.
    fn over(&self, id: u64) {
        let mut state = self.state();
        if let Some(stream) = state.streams.get_mut(&id).filter(|stream| !stream.over) {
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
            let _ = stream.to_tab.send(ToTab::Bytes(data.bytes));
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
            let _ = stream.to_tab.send(ToTab::End);
        }
    }

    /// The host closed a stream.
    pub fn closed(&self, id: u64) {
        // With the sender gone the writer ends, once it has written what came before.
        self.state().streams.remove(&id);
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
    use std::time::Duration;

    use combine_protocol::AppUrl;

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    /// The way to a host, on which a frame of one byte is long.
    struct Slow(Mutex<Sender<StreamData>>);
    impl Hosts for Slow {
        fn is_this_mac(&self, _: &HostId) -> bool {
            false
        }
        fn start(&self, _: &HostId, _: u64, _: &str, _: &AppUrl) -> Option<RequestId> {
            None
        }
        fn send(&self, _: &HostId, _: u64, message: ClientMessage) -> bool {
            if let ClientMessage::StreamData(data) = message {
                if data.bytes.len() == 1 {
                    thread::sleep(Duration::from_millis(300));
                }
                let queued = self.0.lock().unwrap();
                return queued.send(data).is_ok();
            }
            true
        }
    }

    #[test]
    fn what_arrived_is_of_the_frames_in_the_order_they_went() {
        let (tx, queued) = mpsc::channel();
        let hosts = Arc::new(Slow(Mutex::new(tx)));
        let session = Arc::new(Session::new(HostId("h".to_owned()), 1, hosts));
        let at = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut tabs = Vec::new();
        for id in 1..=3 {
            let tab = TcpStream::connect(at.local_addr().unwrap()).unwrap();
            let (socket, _) = at.accept().unwrap();
            let port = (3000, false);
            session.open(socket, RequestId(1), || id, port, &AtomicBool::default());
            tabs.push(tab);
        }
        // Two short frames are still going when a longer one is there.
        for (tab, bytes) in tabs.iter_mut().zip([1, 1, 100]) {
            tab.write_all(&vec![7; bytes]).unwrap();
            thread::sleep(Duration::from_millis(50));
        }
        let mut left: Vec<u32> = std::iter::repeat_with(|| queued.recv_timeout(WAIT).unwrap())
            .map(|data| u32::try_from(data.bytes.len()).unwrap())
            .take(3)
            .collect();
        while !left.is_empty() {
            let of_all: u32 = left.iter().map(|bytes| bytes + STREAM_HEADER).sum();
            assert_eq!(session.state().under_way, of_all, "{left:?}");
            session.arrived(left.remove(0));
        }
        assert_eq!(session.state().under_way, 0);
    }
}
