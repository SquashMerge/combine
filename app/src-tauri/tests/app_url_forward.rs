//! A program on a space's host, reached through the app's own port (#520): the real hosts and
//! forward services against an in-process daemon, and programs that listen on this Mac's loopback.
//!
//! How one Mac stands for two is in `support/app_urls.rs`. No ssh, no window and no herdr-core.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use combine_app::forward::service::{Blocked, Way, WayId};
use combine_protocol::{AppUrl, HostId};
use combined::testing::free_port;
use support::app_urls::{check_out, Client, Ports};
use support::{PanelDaemon, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000520";
const DEADLINE: Duration = Duration::from_secs(30);

struct Rig {
    daemon: PanelDaemon,
    client: Client,
    said: Receiver<(WayId, Way)>,
    app: AppUrl,
    /// The app's port. The daemon's side leads to the program's.
    port: u16,
    _scratch: ScratchDir,
}

/// Runs a program that serves each connection in a thread of its own, for as long as the test.
fn program(serve: impl Fn(TcpStream) + Send + Sync + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let serve = Arc::new(serve);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let serve = Arc::clone(&serve);
            thread::spawn(move || serve(stream));
        }
    });
    port
}

fn head(stream: &mut BufReader<TcpStream>) -> Vec<String> {
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            return lines;
        }
        lines.push(line.trim_end().to_owned());
    }
}

impl Rig {
    /// A client that watches the space of a project whose settings name the program.
    fn new(program: u16) -> Rig {
        let scratch = ScratchDir::new();
        let mut daemon = PanelDaemon::new(&scratch, "core", HOST);
        daemon.keep_trust();
        let port = free_port();
        let app = AppUrl::parse("Shop", &format!("http://localhost:{port}"), &[]).unwrap();
        let ports = Ports::from([(port, program)]);
        check_out(&daemon, std::slice::from_ref(&app), &ports);
        daemon.start();
        let (said_tx, said) = mpsc::channel();
        let said_tx = Mutex::new(said_tx);
        let news = move |way, what| {
            let _ = said_tx.lock().unwrap().send((way, what));
        };
        let client = Client::new(&scratch, &daemon, ports, Box::new(news));
        Rig {
            daemon,
            client,
            said,
            app,
            port,
            _scratch: scratch,
        }
    }

    fn listed(&self, allowed: bool) {
        self.client.listed(1, allowed);
    }

    fn approve(&self) {
        self.client.approve(&self.app);
        self.listed(true);
    }

    /// The way ended, and the page that used it is gone.
    fn left(&self, way: WayId) {
        self.client.ways.left(way);
        self.until_closed();
    }

    fn way(&self) -> WayId {
        let (host, space) = (HostId(HOST.to_owned()), self.daemon.space().0);
        self.client.ways.open(host, space, self.app.clone())
    }

    fn until(&self, what: &Way) {
        let end = Instant::now() + DEADLINE;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let (_, said) = self.said.recv_timeout(left).expect("news of the way");
            if said == *what {
                return;
            }
        }
    }

    /// The program, reached through the app's port.
    fn opened(program: u16) -> Rig {
        Rig::with_way(program).0
    }

    fn with_way(program: u16) -> (Rig, WayId) {
        let rig = Rig::new(program);
        rig.listed(false);
        rig.approve();
        let way = rig.way();
        rig.until(&Way::Open);
        (rig, way)
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.set_read_timeout(Some(DEADLINE)).unwrap();
        stream
    }

    fn get(&self, path: &str) -> Vec<u8> {
        let mut stream = self.connect();
        write!(stream, "GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut all = Vec::new();
        stream.read_to_end(&mut all).unwrap();
        all
    }

    fn until_closed(&self) {
        let end = Instant::now() + DEADLINE;
        while TcpStream::connect(("127.0.0.1", self.port)).is_ok() {
            assert!(Instant::now() < end, "the port is still open");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn a_url_of_the_repository_opens_no_port_before_the_click_and_none_after_it_is_gone() {
    let program = program(|mut stream| {
        let _ = stream.write_all(b"hello");
    });
    let rig = Rig::new(program);
    rig.listed(false);
    let early = rig.way();
    rig.until(&Way::Blocked(Blocked::NotApproved));
    assert!(TcpStream::connect(("127.0.0.1", rig.port)).is_err());
    rig.client.ways.close(early);
    rig.approve();
    let way = rig.way();
    rig.until(&Way::Open);
    assert_eq!(rig.get("/"), b"hello");
    // Somebody takes it out of the file.
    fs::write(
        rig.daemon.work().join(".workspace/settings.json"),
        r#"{"version":1}"#,
    )
    .unwrap();
    rig.until(&Way::Blocked(Blocked::Removed));
    rig.left(way);
}

/// What a page with hot reload does: a long connection both ways that brings each change, beside
/// answers that come piece by piece.
#[test]
fn a_socket_that_stays_open_and_an_answer_in_pieces_arrive_as_they_are_said() {
    let (change, changes) = mpsc::channel::<String>();
    let changes = Mutex::new(changes);
    let program = program(move |stream| {
        let mut out = stream.try_clone().unwrap();
        let mut stream = BufReader::new(stream);
        let lines = head(&mut stream);
        if lines.iter().any(|line| line == "Upgrade: websocket") {
            out.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .unwrap();
            let changes = changes.lock().unwrap();
            while let Ok(what) = changes.recv() {
                out.write_all(what.as_bytes()).unwrap();
                let mut answer = [0; 3];
                stream.read_exact(&mut answer).unwrap();
                assert_eq!(&answer, b"ok\n");
            }
        } else {
            for part in ["one ", "two ", "three"] {
                out.write_all(part.as_bytes()).unwrap();
                // The next part waits for the reader's word that this one came.
                let mut seen = [0; 1];
                stream.read_exact(&mut seen).unwrap();
            }
        }
    });
    let rig = Rig::opened(program);
    let mut socket = rig.connect();
    socket
        .write_all(b"GET /hot HTTP/1.1\r\nUpgrade: websocket\r\n\r\n")
        .unwrap();
    let mut hot = BufReader::new(socket.try_clone().unwrap());
    assert_eq!(head(&mut hot).len(), 1);
    for at in 0..20 {
        change.send(format!("update {at}\n")).unwrap();
        let mut line = String::new();
        hot.read_line(&mut line).unwrap();
        assert_eq!(line, format!("update {at}\n"));
        socket.write_all(b"ok\n").unwrap();
    }
    let mut stream = rig.connect();
    stream.write_all(b"GET /stream HTTP/1.1\r\n\r\n").unwrap();
    for part in ["one ", "two ", "three"] {
        let mut got = vec![0; part.len()];
        stream.read_exact(&mut got).unwrap();
        assert_eq!(got, part.as_bytes());
        stream.write_all(b".").unwrap();
    }
    // The page went away: the program sees its connection end.
    drop((socket, hot, change));
}

#[test]
fn a_large_file_comes_whole_while_another_reader_takes_nothing() {
    const SIZE: usize = 24 * 1024 * 1024;
    let byte = |at: usize| u8::try_from((at * 7 + at / 251) % 256).unwrap();
    let file: Arc<Vec<u8>> = Arc::new((0..SIZE).map(byte).collect());
    let served = Arc::clone(&file);
    let program = program(move |stream| {
        let mut out = stream.try_clone().unwrap();
        head(&mut BufReader::new(stream));
        let _ = out.write_all(&served);
    });
    let rig = Rig::opened(program);
    // It asks, and reads nothing.
    let mut slow = rig.connect();
    slow.write_all(b"GET /big HTTP/1.1\r\n\r\n").unwrap();
    assert!(rig.get("/big") == *file, "the file came otherwise");
    // It gets its own as well once it reads.
    let mut late = Vec::new();
    slow.read_to_end(&mut late).unwrap();
    assert!(late == *file, "the slow reader's file came otherwise");
}

#[test]
fn a_large_upload_arrives_whole() {
    const SIZE: usize = 8 * 1024 * 1024;
    let program = program(|mut stream| {
        let mut all = Vec::new();
        stream.read_to_end(&mut all).unwrap();
        let sum = all.iter().map(|byte| u64::from(*byte)).sum::<u64>();
        let _ = write!(stream, "{} {sum}", all.len());
    });
    let rig = Rig::opened(program);
    let bytes: Vec<u8> = (0..SIZE).map(|at| (at % 251) as u8).collect();
    let sum = bytes.iter().map(|byte| u64::from(*byte)).sum::<u64>();
    let mut stream = rig.connect();
    stream.write_all(&bytes).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut said = String::new();
    stream.read_to_string(&mut said).unwrap();
    assert_eq!(said, format!("{SIZE} {sum}"));
}

#[test]
fn more_connections_than_there_is_room_for_wait_and_are_all_served() {
    let program = program(|stream| {
        let mut out = stream.try_clone().unwrap();
        let lines = head(&mut BufReader::new(stream));
        thread::sleep(Duration::from_millis(20));
        let _ = out.write_all(lines[0].as_bytes());
    });
    let rig = Rig::opened(program);
    // At once no more than the system lets wait at a port, 128.
    let asks: Vec<_> = (0..120)
        .map(|at| {
            let port = rig.port;
            thread::spawn(move || {
                let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
                stream.set_read_timeout(Some(DEADLINE)).unwrap();
                write!(stream, "GET /{at} HTTP/1.1\r\n\r\n").unwrap();
                let mut said = String::new();
                stream.read_to_string(&mut said).unwrap();
                (at, said)
            })
        })
        .collect();
    let said: BTreeMap<_, _> = asks.into_iter().map(|ask| ask.join().unwrap()).collect();
    for (at, said) in said {
        assert_eq!(said, format!("GET /{at} HTTP/1.1"));
    }
}

#[test]
fn a_host_that_goes_and_comes_back_closes_the_port_and_opens_it_again() {
    let program = program(|mut stream| {
        let _ = stream.write_all(b"hello");
    });
    let (mut rig, way) = Rig::with_way(program);
    rig.daemon.stop();
    rig.until(&Way::Waiting);
    rig.left(way);
    rig.daemon.start();
    rig.until(&Way::Open);
    assert_eq!(rig.get("/"), b"hello");
}

#[test]
fn nobody_at_the_programs_port_is_told_and_the_port_stays_open() {
    let nobody = free_port();
    let rig = Rig::opened(nobody);
    let mut stream = rig.connect();
    assert_eq!(stream.read(&mut [0; 1]).unwrap_or(0), 0);
    rig.until(&Way::NobodyAnswers);
    // The program starts, and the next try finds it.
    let listener = TcpListener::bind(("127.0.0.1", nobody)).unwrap();
    let served = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(b"here now").unwrap();
    });
    assert_eq!(rig.get("/"), b"here now");
    served.join().unwrap();
}
