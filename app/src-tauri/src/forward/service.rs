//! Which app URLs have a way to their program, and what stands in the way of the others. A thread
//! of its own decides, since a port is opened and closed there; the bytes go past it
//! (`streams.rs`). Nothing listens before the host said that the URL may be opened, and nothing
//! goes through any more once it took that back, went away, or the last tab closed. A port is freed
//! only when nothing is left of the pages that used it: they would take whoever has it next for
//! their own program. So a tab ends its way in two steps: it closes it at once, and says later that
//! its page is gone.

use std::collections::{BTreeMap, BTreeSet};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use combine_protocol::{
    AppUrl, ClientMessage, ErrorCode, ForwardEndReason, ForwardEnded, HostId, RequestId,
    StreamClosed, StreamData, StreamRoom,
};

use super::listen::{open_all, Accept, NoPort, Port};
use super::streams::Session;

/// One tab's wish for a way. Never used again, so that what is said of an earlier one can be told
/// apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct WayId(pub u64);

/// What a tab hears of its way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// The host isn't connected, or hasn't answered.
    Waiting,
    /// The page can be opened at its own address.
    Open,
    Blocked(Blocked),
    /// A connection was made to the URL's own port, and no program listens there on the host.
    NobodyAnswers,
}

/// Why there is no way. For the first three it may be tried again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocked {
    /// Another program of this computer has the port, named if it could be told.
    Taken {
        port: u16,
        by: Option<String>,
    },
    /// An app URL of another host is open on the same port. `stays` when it was closed, and nothing
    /// says that its page is gone: then the port is that host's until Combine quits.
    OtherHost {
        port: u16,
        host: HostId,
        stays: bool,
    },
    /// This computer lets no program of the user's have the port.
    NotAllowed {
        port: u16,
    },
    /// The space's settings don't have the URL any more.
    Removed,
    /// The user hasn't allowed it.
    NotApproved,
    Failed(String),
}

/// The way to the hosts. It must not call back into the service.
pub trait Hosts: Send + Sync {
    /// Whether the host is this computer: its ports are its own.
    fn is_this_mac(&self, host: &HostId) -> bool;
    /// Asks the host whether the URL may be opened, through the connection with that number. None
    /// when it is over.
    fn start(&self, host: &HostId, session: u64, space: &str, app: &AppUrl) -> Option<RequestId>;
    /// Sends through the connection with that number. False when it is over.
    fn send(&self, host: &HostId, session: u64, message: ClientMessage) -> bool;
}

/// Where the ways' news goes. It must not call back into the service.
pub type WaySink = Box<dyn Fn(WayId, Way) + Send + Sync>;

/// What a host said of forwards, in the order it said it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromHost {
    Connected,
    Disconnected,
    Started(RequestId),
    /// A forward's request was refused.
    Refused {
        request: RequestId,
        code: ErrorCode,
        message: String,
    },
    Ended(ForwardEnded),
    Data(StreamData),
    Room(StreamRoom),
    Arrived(u32),
    ProgramEnded(u64),
    Closed(StreamClosed),
}

enum Message {
    Open {
        way: WayId,
        host: HostId,
        space: String,
        app: AppUrl,
    },
    Close(WayId),
    Left(WayId),
    Host(HostId, u64, FromHost),
    Stop,
}

type Sessions = Arc<Mutex<BTreeMap<HostId, (u64, Arc<Session>)>>>;

fn locked<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The way for the host connections to report, from any thread. It never waits.
#[derive(Clone)]
pub struct HostReports {
    sender: Sender<Message>,
    sessions: Sessions,
}

impl HostReports {
    /// Takes what a host said in the session numbered `number`.
    pub fn send(&self, host: &HostId, number: u64, said: FromHost) {
        let session = locked(&self.sessions)
            .get(host)
            .filter(|(of, _)| *of == number)
            .map(|(_, session)| Arc::clone(session));
        let said = match (session, said) {
            (Some(session), FromHost::Data(data)) => return session.data(data),
            (Some(session), FromHost::Room(room)) => return session.host_room(&room),
            (Some(session), FromHost::Arrived(bytes)) => return session.arrived(bytes),
            (Some(session), FromHost::ProgramEnded(stream)) => {
                return session.program_ended(stream)
            }
            (Some(session), FromHost::Closed(closed)) if !closed.refused => {
                session.closed(closed.stream);
                return;
            }
            (_, said) => said,
        };
        let _ = self.sender.send(Message::Host(host.clone(), number, said));
    }
}

/// The two ends of the service's queue, made before the host connections it asks.
pub struct ForwardQueue {
    reports: HostReports,
    receiver: Receiver<Message>,
}

impl Default for ForwardQueue {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        let sessions = Sessions::default();
        ForwardQueue {
            reports: HostReports { sender, sessions },
            receiver,
        }
    }
}

impl ForwardQueue {
    pub fn hosts(&self) -> HostReports {
        self.reports.clone()
    }
}

pub struct ForwardService {
    sender: Sender<Message>,
    next: AtomicU64,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl ForwardService {
    pub fn start(queue: ForwardQueue, hosts: Arc<dyn Hosts>, sink: WaySink) -> ForwardService {
        let ForwardQueue { reports, receiver } = queue;
        let worker = Worker {
            hosts,
            sink,
            sessions: reports.sessions,
            ways: BTreeMap::new(),
            ports: BTreeMap::new(),
            streams: Arc::new(AtomicU64::new(0)),
        };
        let thread = thread::Builder::new()
            .name("app URLs".to_owned())
            .spawn(move || worker.run(&receiver))
            .map_err(|error| eprintln!("app URLs of other hosts don't work: {error}"))
            .ok();
        ForwardService {
            sender: reports.sender,
            next: AtomicU64::new(0),
            thread: Mutex::new(thread),
        }
    }

    /// Asks for a way to `app` of a space. What becomes of it is told to the sink, until it is
    /// closed.
    pub fn open(&self, host: HostId, space: String, app: AppUrl) -> WayId {
        let way = WayId(self.next.fetch_add(1, Ordering::Relaxed));
        let _ = self.sender.send(Message::Open {
            way,
            host,
            space,
            app,
        });
        way
    }

    /// The way is wanted no more: the host is told, and nothing goes through it from now on. Its
    /// ports stay with its host until [`ForwardService::left`].
    pub fn close(&self, way: WayId) {
        let _ = self.sender.send(Message::Close(way));
    }

    /// Nothing is left of the page that used the way before it ended, closed or by itself. Its
    /// ports stay taken until then.
    pub fn left(&self, way: WayId) {
        let _ = self.sender.send(Message::Left(way));
    }

    /// Closes every port, and returns once they are free.
    pub fn stop(&self) {
        let _ = self.sender.send(Message::Stop);
        if let Some(thread) = locked(&self.thread).take() {
            let _ = thread.join();
        }
    }
}

impl Drop for ForwardService {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Wish {
    host: HostId,
    space: String,
    app: AppUrl,
    /// The request the host was sent, in this session.
    asked: Option<RequestId>,
    /// The host said yes, and the ports are open.
    open: bool,
}

/// A port that is one host's, and the ways that go through it. For an app of this computer the
/// port is its program's: nothing listens, and it is only kept from the other hosts.
struct Held {
    host: HostId,
    through: Arc<Mutex<Through>>,
    /// The ways whose pages may still be there, also when nothing goes through any more.
    pages: BTreeSet<WayId>,
    /// Since when nothing goes through it.
    idle: Option<Instant>,
    _port: Option<Port>,
}

/// A page that ended is gone a moment later, and the port with it. One that isn't by then may never
/// be known to be.
const GONE_WITHIN: Duration = Duration::from_secs(5);

fn stays(idle: Option<Instant>, now: Instant) -> bool {
    idle.is_some_and(|since| now.saturating_duration_since(since) >= GONE_WITHIN)
}

/// Where a port's connections go: nowhere without a way. The port stays open when they go through
/// another session of its host, since no other program may get it while a page of the first is there.
struct Through {
    session: Arc<Session>,
    ways: BTreeSet<RequestId>,
}

/// Hands a port's connections to the host.
struct Forwarded {
    through: Arc<Mutex<Through>>,
    streams: Arc<AtomicU64>,
    port: u16,
}

impl Accept for Forwarded {
    fn room(&self, stop: &AtomicBool) -> bool {
        let session = Arc::clone(&locked(&self.through).session);
        // One that is over takes none, and what comes then is dropped.
        session.room(stop) || !stop.load(Ordering::SeqCst)
    }

    fn accepted(&self, stream: TcpStream, v6: bool, stop: &AtomicBool) {
        let (session, way) = {
            let through = locked(&self.through);
            (Arc::clone(&through.session), through.ways.first().copied())
        };
        if let Some(way) = way {
            let number = || self.streams.fetch_add(1, Ordering::SeqCst);
            session.open(stream, way, number, (self.port, v6), stop);
        }
    }

    fn wake(&self) {
        let session = Arc::clone(&locked(&self.through).session);
        session.wake();
    }
}

struct Worker {
    hosts: Arc<dyn Hosts>,
    sink: WaySink,
    sessions: Sessions,
    ways: BTreeMap<WayId, Wish>,
    ports: BTreeMap<u16, Held>,
    streams: Arc<AtomicU64>,
}

impl Worker {
    fn run(mut self, receiver: &Receiver<Message>) {
        while let Ok(message) = receiver.recv() {
            match message {
                Message::Open {
                    way,
                    host,
                    space,
                    app,
                } => {
                    let wish = Wish {
                        host,
                        space,
                        app,
                        asked: None,
                        open: false,
                    };
                    self.ways.insert(way, wish);
                    self.ask(way);
                }
                Message::Close(way) => {
                    self.leave(way, true);
                    self.ways.remove(&way);
                }
                Message::Left(way) => {
                    // It may be open again meanwhile, for a page that is there.
                    if self.ways.get(&way).is_none_or(|wish| !wish.open) {
                        self.no_page(way);
                    }
                }
                Message::Host(host, number, said) => self.host_said(&host, number, said),
                Message::Stop => break,
            }
        }
        self.ports.clear();
        // Not under the lock: a session's end waits for its streams, which may be waiting for the
        // registry's, and what holds that asks here for the session.
        let sessions = std::mem::take(&mut *locked(&self.sessions));
        for (_, session) in sessions.into_values() {
            session.end();
        }
    }

    fn say(&self, way: WayId, what: Way) {
        (self.sink)(way, what);
    }

    fn session(&self, host: &HostId) -> Option<Arc<Session>> {
        let sessions = locked(&self.sessions);
        sessions.get(host).map(|(_, session)| Arc::clone(session))
    }

    /// Asks the host whether the way's URL may be opened, if the host is there.
    fn ask(&mut self, way: WayId) {
        let Some(wish) = self.ways.get_mut(&way) else {
            return;
        };
        wish.asked = None;
        // By the number of the session the way would be stopped in. When another is there already,
        // the way is asked for as soon as this thread hears of it.
        let number = locked(&self.sessions).get(&wish.host).map(|(of, _)| *of);
        if let Some(number) = number {
            let (host, space) = (&wish.host, &wish.space);
            wish.asked = self.hosts.start(host, number, space, &wish.app);
        }
        self.say(way, Way::Waiting);
    }

    /// Nothing is left of the way's page.
    fn no_page(&mut self, way: WayId) {
        self.ports.retain(|_, held| {
            held.pages.remove(&way);
            !(held.pages.is_empty() && locked(&held.through).ways.is_empty())
        });
    }

    /// Ends what goes through the way. Its ports stay taken while its page may be there. `tell` says whether the host still has to hear of it.
    fn leave(&mut self, way: WayId, tell: bool) {
        let Some(wish) = self.ways.get_mut(&way) else {
            return;
        };
        wish.open = false;
        let Some(forward) = wish.asked.take() else {
            return;
        };
        let (host, ports) = (wish.host.clone(), wish.app.all_ports());
        let session = self.session(&host);
        for port in ports {
            let unused = self.ports.get_mut(&port).filter(|held| {
                let ways = &mut locked(&held.through).ways;
                held.host == host && ways.remove(&forward) && ways.is_empty()
            });
            if let Some(held) = unused {
                held.idle = Some(Instant::now());
                if held.pages.is_empty() {
                    self.ports.remove(&port);
                }
                // While another tab has the port its connections stay: whose they are isn't known.
                if let Some(session) = &session {
                    session.stop(port);
                }
            }
        }
        let number = locked(&self.sessions).get(&host).map(|(of, _)| *of);
        if let Some(number) = number.filter(|_| tell) {
            let stop = combine_protocol::StopForward { forward };
            let stop = ClientMessage::StopForward(stop);
            let _ = self.hosts.send(&host, number, stop);
        }
    }

    fn block(&mut self, way: WayId, tell: bool, why: Blocked) {
        self.leave(way, tell);
        self.say(way, Way::Blocked(why));
    }

    /// The way whose request this is, in the session there is now.
    fn asked(&self, host: &HostId, request: RequestId) -> Option<WayId> {
        let of = |(_, wish): &(&WayId, &Wish)| wish.host == *host && wish.asked == Some(request);
        self.ways.iter().find(of).map(|(way, _)| *way)
    }

    fn host_said(&mut self, host: &HostId, number: u64, said: FromHost) {
        let current = locked(&self.sessions).get(host).map(|(of, _)| *of);
        match said {
            FromHost::Connected => return self.connected(host, number),
            // What was said in a session that is over is of no use; a new one began meanwhile.
            _ if current != Some(number) => return,
            FromHost::Disconnected => return self.disconnected(host),
            _ => {}
        }
        match said {
            FromHost::Started(request) => {
                if let Some(way) = self.asked(host, request) {
                    self.started(way, request);
                }
            }
            FromHost::Refused {
                request,
                code,
                message,
            } => {
                if let Some(way) = self.asked(host, request) {
                    let why = match code {
                        ErrorCode::NotApproved => Blocked::NotApproved,
                        ErrorCode::UnknownSpace => Blocked::Removed,
                        _ => Blocked::Failed(message),
                    };
                    self.block(way, false, why);
                }
            }
            FromHost::Ended(ended) => {
                if let Some(way) = self.asked(host, ended.forward) {
                    let why = match ended.reason {
                        ForwardEndReason::Removed => Blocked::Removed,
                        ForwardEndReason::NotApproved => Blocked::NotApproved,
                    };
                    self.block(way, false, why);
                }
            }
            FromHost::Closed(closed) => {
                let Some(session) = self.session(host) else {
                    return;
                };
                // Said before the tab's own connection ends, so that the page's failure can be
                // told from any other. Every tab whose address has the port hears it: any may have asked.
                // One that names it as a further port may have its page all the same.
                let port = session.port_of(closed.stream);
                for way in port.map(|port| self.holders(port)).unwrap_or_default() {
                    self.say(way, Way::NobodyAnswers);
                }
                session.closed(closed.stream);
            }
            _ => {}
        }
    }

    /// The ways that go through a port to their URL's own address.
    fn holders(&self, port: u16) -> Vec<WayId> {
        let Some(held) = self.ports.get(&port) else {
            return Vec::new();
        };
        let forwards = &locked(&held.through).ways;
        let holds = |wish: &Wish| {
            wish.host == held.host
                && wish.app.all_ports().first() == Some(&port)
                && wish.asked.is_some_and(|asked| forwards.contains(&asked))
        };
        let ways = self.ways.iter().filter(|(_, wish)| holds(wish));
        ways.map(|(way, _)| *way).collect()
    }

    fn connected(&mut self, host: &HostId, number: u64) {
        self.disconnected(host);
        let session = Session::new(host.clone(), number, Arc::clone(&self.hosts));
        locked(&self.sessions).insert(host.clone(), (number, Arc::new(session)));
        for way in self.ways_of(host) {
            self.ask(way);
        }
    }

    fn disconnected(&mut self, host: &HostId) {
        let Some((_, session)) = locked(&self.sessions).remove(host) else {
            return;
        };
        session.end();
        for way in self.ways_of(host) {
            self.leave(way, false);
            self.say(way, Way::Waiting);
        }
    }

    fn ways_of(&self, host: &HostId) -> Vec<WayId> {
        let of = |(way, wish): (&WayId, &Wish)| (wish.host == *host).then_some(*way);
        self.ways.iter().filter_map(of).collect()
    }

    /// The host lets the way be: its ports are opened, all or none.
    fn started(&mut self, way: WayId, forward: RequestId) {
        let Some(wish) = self.ways.get(&way) else {
            return;
        };
        let (host, ports) = (wish.host.clone(), wish.app.all_ports());
        if let Err(why) = self.hold(&ports, &host, forward) {
            return self.block(way, true, why);
        }
        for port in &ports {
            if let Some(held) = self.ports.get_mut(port) {
                held.pages.insert(way);
            }
        }
        if let Some(wish) = self.ways.get_mut(&way) {
            wish.open = true;
        }
        self.say(way, Way::Open);
    }

    /// Lets `ports` lead to `host`, or none of them.
    fn hold(&mut self, ports: &[u16], host: &HostId, forward: RequestId) -> Result<(), Blocked> {
        let held = |port: &u16| Some((*port, self.ports.get(port)?));
        let mut held = ports.iter().filter_map(held);
        if let Some((port, other)) = held.find(|(_, held)| held.host != *host) {
            return Err(Blocked::OtherHost {
                port,
                host: other.host.clone(),
                stays: stays(other.idle, Instant::now()),
            });
        }
        let session = self
            .session(host)
            .ok_or_else(|| Blocked::Failed("the host isn't connected".to_owned()))?;
        let mut new: BTreeMap<u16, Arc<Mutex<Through>>> = BTreeMap::new();
        for port in ports.iter().filter(|port| !self.ports.contains_key(port)) {
            let through = Through {
                session: Arc::clone(&session),
                ways: BTreeSet::from([forward]),
            };
            new.insert(*port, Arc::new(Mutex::new(through)));
        }
        let mut open = BTreeMap::new();
        if !self.hosts.is_this_mac(host) {
            let numbers: Vec<u16> = new.keys().copied().collect();
            let opened = open_all(&numbers, |port| {
                Arc::new(Forwarded {
                    through: Arc::clone(&new[&port]),
                    streams: Arc::clone(&self.streams),
                    port,
                })
            });
            let opened = opened.map_err(|(port, why)| match why {
                NoPort::Taken(by) => Blocked::Taken { port, by },
                NoPort::NotAllowed => Blocked::NotAllowed { port },
                NoPort::Failed(text) => Blocked::Failed(text),
            })?;
            open.extend(numbers.into_iter().zip(opened));
        }
        for port in ports {
            let Some(held) = self.ports.get_mut(port) else {
                continue;
            };
            // It may be left over from before the host went or took its yes back, with a page that
            // is still there: it goes on through the session there is now.
            held.idle = None;
            let mut through = locked(&held.through);
            through.session = Arc::clone(&session);
            through.ways.insert(forward);
        }
        for (port, through) in new {
            let held = Held {
                host: host.clone(),
                through,
                pages: BTreeSet::new(),
                idle: None,
                _port: open.remove(&port),
            };
            self.ports.insert(port, held);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use combine_protocol::StreamEnd;

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    struct FakeHosts {
        next: AtomicU64,
        starts: Mutex<Sender<(HostId, RequestId)>>,
        sent: Mutex<Sender<(HostId, ClientMessage)>>,
    }

    impl Hosts for FakeHosts {
        fn is_this_mac(&self, host: &HostId) -> bool {
            host.0 == "here"
        }
        fn start(&self, host: &HostId, _: u64, _: &str, _: &AppUrl) -> Option<RequestId> {
            let request = RequestId(self.next.fetch_add(1, Ordering::SeqCst));
            locked(&self.starts).send((host.clone(), request)).ok()?;
            Some(request)
        }
        fn send(&self, host: &HostId, _: u64, message: ClientMessage) -> bool {
            locked(&self.sent).send((host.clone(), message)).is_ok()
        }
    }

    struct Rig {
        service: ForwardService,
        reports: HostReports,
        starts: Receiver<(HostId, RequestId)>,
        sent: Receiver<(HostId, ClientMessage)>,
        said: Receiver<(WayId, Way)>,
    }

    fn host(name: &str) -> HostId {
        HostId(name.to_owned())
    }

    fn app(port: u16, further: &[u16]) -> AppUrl {
        AppUrl::parse("app", &format!("http://localhost:{port}"), further).unwrap()
    }

    /// Ports nobody has. Another test may take one in between, which a test then sees fail.
    fn free<const N: usize>() -> [u16; N] {
        [(); N].map(|()| super::super::listen::free_port())
    }

    /// Waits for the end of a connection, whose port stays open. A timeout isn't one.
    fn ends(tab: &mut TcpStream) {
        use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset};
        tab.set_read_timeout(Some(WAIT)).unwrap();
        match tab.read(&mut [0; 16]) {
            Ok(0) => {}
            Err(error)
                if [ConnectionReset, ConnectionAborted, BrokenPipe].contains(&error.kind()) => {}
            other => panic!("the connection didn't end: {other:?}"),
        }
    }

    fn is_free(port: u16) -> bool {
        ["127.0.0.1", "::1"]
            .iter()
            .all(|address| TcpStream::connect((*address, port)).is_err())
    }

    impl Rig {
        fn new() -> Rig {
            let (start_tx, starts) = mpsc::channel();
            let (sent_tx, sent) = mpsc::channel();
            let (said_tx, said) = mpsc::channel();
            let hosts = FakeHosts {
                next: AtomicU64::new(1),
                starts: Mutex::new(start_tx),
                sent: Mutex::new(sent_tx),
            };
            let queue = ForwardQueue::default();
            let reports = queue.hosts();
            let said_tx = Mutex::new(said_tx);
            let sink = move |way, what| {
                let _ = locked(&said_tx).send((way, what));
            };
            let service = ForwardService::start(queue, Arc::new(hosts), Box::new(sink));
            Rig {
                service,
                reports,
                starts,
                sent,
                said,
            }
        }

        fn open(&self, on: &str, app: &AppUrl) -> WayId {
            self.service.open(host(on), "/s".to_owned(), app.clone())
        }

        fn asked(&self, on: &str) -> RequestId {
            let (of, request) = self.starts.recv_timeout(WAIT).expect("a request");
            assert_eq!(of, host(on));
            request
        }

        fn said(&self) -> (WayId, Way) {
            self.said.recv_timeout(WAIT).expect("news of a way")
        }

        /// A way of a host that is there and says yes.
        fn opened(&self, on: &str, app: &AppUrl) -> (WayId, RequestId) {
            let way = self.open(on, app);
            let request = self.asked(on);
            assert_eq!(self.said(), (way, Way::Waiting));
            self.reports.send(&host(on), 1, FromHost::Started(request));
            assert_eq!(self.said(), (way, Way::Open));
            (way, request)
        }

        fn sent(&self) -> ClientMessage {
            self.sent.recv_timeout(WAIT).expect("a message").1
        }

        /// What the host is told until `last` says that this was it.
        fn sent_until(&self, last: impl Fn(&ClientMessage) -> bool) -> Vec<ClientMessage> {
            let mut all = Vec::new();
            loop {
                all.push(self.sent());
                if all.last().is_some_and(&last) {
                    return all;
                }
            }
        }

        /// Closes a way whose page is gone.
        fn close(&self, way: WayId) {
            self.service.close(way);
            self.service.left(way);
        }

        /// The port is still this app's, and nobody is reached through it.
        fn nothing_goes_through(&self, port: u16) {
            assert!(TcpListener::bind(("127.0.0.1", port)).is_err());
            assert!(self.sent.try_iter().all(|(_, sent)| !matches!(
                sent,
                ClientMessage::OpenStream(_) | ClientMessage::StreamData(_)
            )));
        }

        fn until_free(&self, port: u16) {
            let end = Instant::now() + WAIT;
            while !is_free(port) {
                assert!(Instant::now() < end, "port {port} is still open");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn a_port_stays_once_its_page_should_long_be_gone() {
        let now = Instant::now();
        assert!(!stays(None, now), "it is in use");
        assert!(!stays(Some(now), now + Duration::from_secs(4)));
        assert!(stays(Some(now), now + GONE_WITHIN));
    }

    #[test]
    fn nothing_listens_before_the_host_says_yes_and_nothing_once_the_last_tab_closed() {
        let rig = Rig::new();
        let [port, api] = free();
        let app = app(port, &[api]);
        // The host isn't there: the tab waits, and asks when it is.
        let first = rig.open("a", &app);
        assert_eq!(rig.said(), (first, Way::Waiting));
        rig.reports.send(&host("a"), 1, FromHost::Connected);
        let request = rig.asked("a");
        assert_eq!(rig.said(), (first, Way::Waiting));
        assert!(is_free(port) && is_free(api));
        rig.reports.send(&host("a"), 1, FromHost::Started(request));
        assert_eq!(rig.said(), (first, Way::Open));
        for port in [port, api] {
            for address in ["127.0.0.1", "::1"] {
                assert!(TcpStream::connect((address, port)).is_ok(), "{address}");
            }
        }
        // A second tab of the same URL shares the ports.
        let (second, _) = rig.opened("a", &app);
        rig.close(first);
        rig.sent_until(
            |sent| matches!(sent, ClientMessage::StopForward(stop) if stop.forward == request),
        );
        assert!(TcpStream::connect(("127.0.0.1", port)).is_ok());
        rig.close(second);
        rig.until_free(port);
        rig.until_free(api);
    }

    #[test]
    fn a_connection_goes_to_the_host_with_its_address_family_and_its_bytes_both_ways() {
        let rig = Rig::new();
        rig.reports.send(&host("a"), 1, FromHost::Connected);
        let [port] = free();
        let (_, forward) = rig.opened("a", &app(port, &[]));
        let mut tab = TcpStream::connect(("::1", port)).unwrap();
        let ClientMessage::OpenStream(open) = rig.sent() else {
            panic!("no stream");
        };
        assert_eq!((open.forward, open.port, open.v6), (forward, port, true));
        tab.write_all(b"GET /").unwrap();
        let ClientMessage::StreamData(data) = rig.sent() else {
            panic!("no data");
        };
        assert_eq!((data.stream, data.bytes), (open.stream, b"GET /".to_vec()));
        let data = StreamData {
            stream: open.stream,
            bytes: b"hello".to_vec(),
        };
        rig.reports.send(&host("a"), 1, FromHost::Data(data));
        rig.reports
            .send(&host("a"), 1, FromHost::ProgramEnded(open.stream));
        let mut read = String::new();
        tab.read_to_string(&mut read).unwrap();
        assert_eq!(read, "hello");
        // The tab may go on after the program ended, and says when it is done too.
        tab.shutdown(std::net::Shutdown::Write).unwrap();
        let end = ClientMessage::StreamEnd(StreamEnd {
            stream: open.stream,
        });
        rig.sent_until(|sent| *sent == end);
    }

    #[test]
    fn the_same_port_on_two_hosts_is_open_for_one_of_them_only() {
        let rig = Rig::new();
        for name in ["a", "b"] {
            rig.reports.send(&host(name), 1, FromHost::Connected);
        }
        let [port, further] = free();
        let app = app(port, &[]);
        let (first, _) = rig.opened("a", &app);
        // A second port it could have had isn't left open either.
        let both = self::app(further, &[port]);
        let second = rig.open("b", &both);
        let request = rig.asked("b");
        assert_eq!(rig.said(), (second, Way::Waiting));
        rig.reports.send(&host("b"), 1, FromHost::Started(request));
        let other = Blocked::OtherHost {
            port,
            host: host("a"),
            stays: false,
        };
        assert_eq!(rig.said(), (second, Way::Blocked(other)));
        rig.until_free(further);
        let ClientMessage::StopForward(stop) = rig.sent() else {
            panic!("the host still holds the forward");
        };
        assert_eq!(stop.forward, request);
        // Once the first is closed, the other can have it.
        rig.close(first);
        rig.opened("b", &app);
    }

    #[test]
    fn a_port_another_program_has_blocks_the_way_until_it_is_free() {
        let rig = Rig::new();
        rig.reports.send(&host("a"), 1, FromHost::Connected);
        let [port] = free();
        let theirs = TcpListener::bind(("::1", port)).unwrap();
        let app = app(port, &[]);
        let way = rig.open("a", &app);
        let request = rig.asked("a");
        assert_eq!(rig.said(), (way, Way::Waiting));
        rig.reports.send(&host("a"), 1, FromHost::Started(request));
        let (of, Way::Blocked(Blocked::Taken { port: taken, by })) = rig.said() else {
            panic!("not taken");
        };
        assert_eq!((of, taken), (way, port));
        assert!(by.is_some() || cfg!(not(target_os = "macos")));
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
        drop(theirs);
        // A program that another test starts just then has it for a moment longer.
        rig.until_free(port);
        rig.opened("a", &app);
    }

    #[test]
    fn a_url_that_is_removed_or_disallowed_closes_its_port_and_its_connections() {
        let rig = Rig::new();
        rig.reports.send(&host("a"), 1, FromHost::Connected);
        for (reason, why) in [
            (ForwardEndReason::Removed, Blocked::Removed),
            (ForwardEndReason::NotApproved, Blocked::NotApproved),
        ] {
            let [port] = free();
            let (way, forward) = rig.opened("a", &app(port, &[]));
            let mut tab = TcpStream::connect(("127.0.0.1", port)).unwrap();
            rig.sent_until(|sent| matches!(sent, ClientMessage::OpenStream(_)));
            let ended = ForwardEnded { forward, reason };
            rig.reports.send(&host("a"), 1, FromHost::Ended(ended));
            assert_eq!(rig.said(), (way, Way::Blocked(why)));
            assert_eq!(tab.read(&mut [0; 1]).unwrap_or(0), 0);
            // Another program could have the port while the page is still there.
            rig.nothing_goes_through(port);
            rig.service.left(way);
            rig.until_free(port);
        }
    }

    #[test]
    fn a_port_stays_taken_until_its_page_is_gone() {
        let rig = Rig::new();
        for name in ["a", "b"] {
            rig.reports.send(&host(name), 1, FromHost::Connected);
        }
        let [port] = free();
        let app = app(port, &[]);
        let (way, forward) = rig.opened("a", &app);
        let reason = ForwardEndReason::NotApproved;
        let ended = ForwardEnded { forward, reason };
        rig.reports.send(&host("a"), 1, FromHost::Ended(ended));
        assert_eq!(rig.said(), (way, Way::Blocked(Blocked::NotApproved)));
        // Nor may an app of another host have it: the page would take that for its own program.
        let other = rig.open("b", &app);
        let request = rig.asked("b");
        assert_eq!(rig.said(), (other, Way::Waiting));
        rig.reports.send(&host("b"), 1, FromHost::Started(request));
        let held = Blocked::OtherHost {
            port,
            host: host("a"),
            stays: false,
        };
        assert_eq!(rig.said(), (other, Way::Blocked(held)));
        // The same app may, and has a connection again.
        let (again, _) = rig.opened("a", &app);
        while !matches!(rig.sent(), ClientMessage::StopForward(_)) {}
        let _tab = TcpStream::connect(("127.0.0.1", port)).unwrap();
        assert!(matches!(rig.sent(), ClientMessage::OpenStream(_)));
        // The first page is gone, and the second still has the port; then neither.
        rig.service.left(way);
        rig.service.left(again);
        rig.close(way);
        assert!(TcpStream::connect(("127.0.0.1", port)).is_ok());
        rig.close(again);
        rig.until_free(port);
        rig.opened("b", &app);
    }

    #[test]
    fn a_lost_host_closes_the_port_and_what_its_old_session_says_opens_none() {
        let rig = Rig::new();
        rig.reports.send(&host("a"), 1, FromHost::Connected);
        let [port] = free();
        let (way, old) = rig.opened("a", &app(port, &[]));
        rig.reports.send(&host("a"), 1, FromHost::Disconnected);
        assert_eq!(rig.said(), (way, Way::Waiting));
        rig.nothing_goes_through(port);
        rig.service.left(way);
        rig.until_free(port);
        rig.reports.send(&host("a"), 2, FromHost::Connected);
        let new = rig.asked("a");
        assert_eq!(rig.said(), (way, Way::Waiting));
        // A late yes of the session before, and one to the request of the session before.
        rig.reports.send(&host("a"), 1, FromHost::Started(new));
        rig.reports.send(&host("a"), 2, FromHost::Started(old));
        let refused = FromHost::Refused {
            request: new,
            code: ErrorCode::NotApproved,
            message: "no".to_owned(),
        };
        rig.reports.send(&host("a"), 2, refused);
        assert_eq!(rig.said(), (way, Way::Blocked(Blocked::NotApproved)));
        assert!(is_free(port));
    }

    /// The old page is still there, so another program that got the port would be asked by it.
    #[test]
    fn a_host_that_is_back_before_its_old_page_went_never_lets_go_of_the_port() {
        let rig = Rig::new();
        rig.reports.send(&host("a"), 1, FromHost::Connected);
        let [port] = free();
        let app = app(port, &[]);
        let (way, _) = rig.opened("a", &app);
        let done = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&done);
        // Another program that waits for its chance.
        let other = thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                if TcpListener::bind(("127.0.0.1", port)).is_ok() {
                    return false;
                }
            }
            true
        });
        for session in 2..5 {
            rig.reports
                .send(&host("a"), session - 1, FromHost::Disconnected);
            assert_eq!(rig.said(), (way, Way::Waiting));
            // What the page asks meanwhile gets nowhere, and frees nothing.
            for _ in 0..3 {
                let mut lost = TcpStream::connect(("127.0.0.1", port)).unwrap();
                assert!(matches!(lost.read(&mut [0]), Ok(0) | Err(_)));
            }
            rig.reports.send(&host("a"), session, FromHost::Connected);
            let request = rig.asked("a");
            assert_eq!(rig.said(), (way, Way::Waiting));
            rig.sent.try_iter().for_each(drop);
            rig.reports
                .send(&host("a"), session, FromHost::Started(request));
            assert_eq!(rig.said(), (way, Way::Open));
            // It goes on through the connection there is now.
            let _tab = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let ClientMessage::OpenStream(open) = rig.sent() else {
                panic!("no stream");
            };
            assert_eq!(open.forward, request);
        }
        done.store(true, Ordering::SeqCst);
        assert!(other.join().unwrap(), "the port was free for a moment");
        rig.close(way);
        rig.until_free(port);
    }

    #[test]
    fn a_closed_way_ends_at_once_and_its_port_waits_for_the_page() {
        let rig = Rig::new();
        for name in ["a", "b", "here"] {
            rig.reports.send(&host(name), 1, FromHost::Connected);
        }
        let [port] = free();
        let app = app(port, &[]);
        let (first, forward) = rig.opened("a", &app);
        let (second, still) = rig.opened("a", &app);
        let connect = || {
            let tab = TcpStream::connect(("127.0.0.1", port)).unwrap();
            tab.set_read_timeout(Some(WAIT)).unwrap();
            tab
        };
        let stopped = |forward: RequestId| {
            rig.sent_until(
                |sent| matches!(sent, ClientMessage::StopForward(stop) if stop.forward == forward),
            );
        };
        // With another tab on the port that one goes on, and so do its connections.
        rig.service.close(first);
        stopped(forward);
        let mut tab = connect();
        let ClientMessage::OpenStream(open) = rig.sent() else {
            panic!("no stream");
        };
        assert_eq!(open.forward, still);
        let data = StreamData {
            stream: open.stream,
            bytes: b"on".to_vec(),
        };
        rig.reports.send(&host("a"), 1, FromHost::Data(data));
        let mut read = [0; 2];
        tab.read_exact(&mut read).unwrap();
        assert_eq!(&read, b"on");
        rig.service.left(first);

        // The last one is closed, and its page may still ask: that ends here.
        rig.service.close(second);
        stopped(still);
        ends(&mut tab);
        let mut lost = connect();
        ends(&mut lost);
        rig.nothing_goes_through(port);
        // Another host doesn't get the port, nor does this computer, and the same one does.
        for on in ["b", "here"] {
            let other = rig.open(on, &app);
            let request = rig.asked(on);
            assert_eq!(rig.said(), (other, Way::Waiting));
            rig.reports.send(&host(on), 1, FromHost::Started(request));
            let held = Blocked::OtherHost {
                port,
                host: host("a"),
                stays: false,
            };
            assert_eq!(rig.said(), (other, Way::Blocked(held)), "{on}");
            stopped(request);
            rig.close(other);
        }
        let (third, again) = rig.opened("a", &app);
        let _tab = connect();
        rig.sent_until(
            |sent| matches!(sent, ClientMessage::OpenStream(open) if open.forward == again),
        );
        // The page before is gone, and this one still has the port.
        rig.service.left(second);
        rig.service.close(third);
        stopped(again);
        rig.nothing_goes_through(port);
        rig.service.left(third);
        rig.until_free(port);
        rig.opened("here", &app);
    }

    /// The host gives only so many, whatever becomes of the pages.
    #[test]
    fn closed_pages_that_never_go_hold_no_forward_of_the_host() {
        let rig = Rig::new();
        rig.reports.send(&host("a"), 1, FromHost::Connected);
        let [port] = free();
        let app = app(port, &[]);
        for _ in 0..40 {
            let (way, forward) = rig.opened("a", &app);
            rig.service.close(way);
            let ClientMessage::StopForward(stop) = rig.sent() else {
                panic!("the host still holds the forward");
            };
            assert_eq!(stop.forward, forward);
        }
        rig.nothing_goes_through(port);
        rig.opened("a", &app);
        let _tab = TcpStream::connect(("127.0.0.1", port)).unwrap();
        assert!(matches!(rig.sent(), ClientMessage::OpenStream(_)));
    }

    #[test]
    fn a_host_that_is_this_mac_is_asked_too_and_nothing_listens() {
        let rig = Rig::new();
        rig.reports.send(&host("here"), 1, FromHost::Connected);
        // The app itself runs there.
        let theirs = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = theirs.local_addr().unwrap().port();
        rig.opened("here", &app(port, &[]));
        assert!(TcpStream::connect(("::1", port)).is_err());
    }

    #[test]
    fn a_page_of_this_mac_keeps_its_port_from_other_hosts_until_it_is_gone() {
        let rig = Rig::new();
        for name in ["here", "a"] {
            rig.reports.send(&host(name), 1, FromHost::Connected);
        }
        let [port] = free();
        let app = app(port, &[]);
        let refused = || {
            let way = rig.open("a", &app);
            let request = rig.asked("a");
            assert_eq!(rig.said(), (way, Way::Waiting));
            rig.reports.send(&host("a"), 1, FromHost::Started(request));
            let held = Blocked::OtherHost {
                port,
                host: host("here"),
                stays: false,
            };
            assert_eq!(rig.said(), (way, Way::Blocked(held)));
            rig.close(way);
        };
        // Two pages, and its program is down, so that anything could listen at the port.
        let (first, _) = rig.opened("here", &app);
        let (second, _) = rig.opened("here", &app);
        assert!(is_free(port));
        refused();
        rig.close(first);
        refused();
        // The last is closed, and may still ask there.
        rig.service.close(second);
        refused();
        assert!(is_free(port));
        rig.service.left(second);
        let (other, _) = rig.opened("a", &app);
        assert!(!is_free(port));
        rig.close(other);
    }

    #[test]
    fn nobody_at_the_hosts_port_is_said_before_the_connection_ends() {
        let rig = Rig::new();
        rig.reports.send(&host("a"), 1, FromHost::Connected);
        let [port] = free();
        let (way, _) = rig.opened("a", &app(port, &[]));
        let mut tab = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let ClientMessage::OpenStream(open) = rig.sent() else {
            panic!("no stream");
        };
        let closed = StreamClosed {
            stream: open.stream,
            refused: true,
        };
        rig.reports.send(&host("a"), 1, FromHost::Closed(closed));
        assert_eq!(tab.read(&mut [0; 1]).unwrap_or(0), 0);
        assert_eq!(rig.said.try_recv(), Ok((way, Way::NobodyAnswers)));
    }

    #[test]
    fn two_tabs_on_one_port_are_both_told_and_its_connections_live_for_as_long_as_either() {
        let rig = Rig::new();
        rig.reports.send(&host("a"), 1, FromHost::Connected);
        let [port, api] = free();
        // Two pages of one program, and one that only asks it for something.
        let (first, asked) = rig.opened("a", &app(port, &[]));
        let (second, _) = rig.opened("a", &app(port, &[]));
        let (third, _) = rig.opened("a", &app(api, &[port]));
        let connect = |to| {
            let tab = TcpStream::connect(("127.0.0.1", to)).unwrap();
            tab.set_read_timeout(Some(WAIT)).unwrap();
            let ClientMessage::OpenStream(open) = rig.sent() else {
                panic!("no stream");
            };
            (tab, open.stream)
        };
        let (mut tab, stream) = connect(port);
        let refused = StreamClosed {
            stream,
            refused: true,
        };
        rig.reports.send(&host("a"), 1, FromHost::Closed(refused));
        let told = [rig.said(), rig.said()];
        assert_eq!(
            told,
            [(first, Way::NobodyAnswers), (second, Way::NobodyAnswers)]
        );
        assert_eq!(tab.read(&mut [0; 1]).unwrap_or(0), 0);
        // A port that only one of them has is of no interest to the other.
        let (_tab, stream) = connect(api);
        let refused = StreamClosed {
            stream,
            refused: true,
        };
        rig.reports.send(&host("a"), 1, FromHost::Closed(refused));
        assert_eq!(rig.said(), (third, Way::NobodyAnswers));

        let (mut tab, stream) = connect(port);
        rig.close(first);
        rig.sent_until(
            |sent| matches!(sent, ClientMessage::StopForward(stop) if stop.forward == asked),
        );
        let data = StreamData {
            stream,
            bytes: b"still".to_vec(),
        };
        rig.reports.send(&host("a"), 1, FromHost::Data(data));
        let mut read = [0; 5];
        tab.read_exact(&mut read).unwrap();
        assert_eq!(&read, b"still");
        rig.close(second);
        rig.close(third);
        assert_eq!(tab.read(&mut [0; 1]).unwrap_or(0), 0);
        rig.until_free(port);
        assert!(rig.said.try_recv().is_err());
    }

    #[test]
    fn stopping_closes_every_port() {
        let rig = Rig::new();
        rig.reports.send(&host("a"), 1, FromHost::Connected);
        let [port, api] = free();
        rig.opened("a", &app(port, &[api]));
        rig.service.stop();
        assert!(is_free(port) && is_free(api));
    }
}
