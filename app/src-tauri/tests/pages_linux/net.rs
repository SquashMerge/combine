//! The whole network of these tests: this computer's loopback, in a network of its own
//! (`tools/linux-pages-test`). Every name leads here, since the only name server is the one below.
//! So each look-up, connection and request to the ports a site has is noticed, whoever makes it.

use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use rustls::server::Acceptor;
use rustls::{ServerConfig, StreamOwned};

use super::pages::net::{serve, server};

/// Has the certificates of the made-up sites: `trusted` by an authority the system knows here, and
/// `untrusted` by one it doesn't.
const SITES: &str = "COMBINE_PAGES_SITES";
/// The sites that answer. All others are only noted.
const TRUSTED: [&str; 3] = ["a.named.test", "b.named.test", "any.public.test"];
pub const UNTRUSTED: &str = "unknown.named.test";

#[derive(Default)]
struct Seen {
    /// `lookup name`, and `name:port` for a connection. Without a name it is the address that was
    /// connected to.
    asked: Mutex<BTreeSet<String>>,
    /// The first line of each request a made-up site got, after its name.
    served: Mutex<Vec<String>>,
    /// How many connections are there of which it isn't known yet what they are for. One that says
    /// nothing is noted only as it ends, or after a while.
    unknown: AtomicUsize,
    /// The test's own connections that aren't taken yet: where each comes from, and the port it is to.
    marks: Mutex<Vec<(SocketAddr, u16)>>,
}

/// One for the program: there is one port 443.
pub struct Net(Arc<Seen>);

impl Net {
    pub fn new() -> Net {
        let folder = PathBuf::from(std::env::var_os(SITES).expect("the made-up sites"));
        let of = |name: &str| {
            let file = |kind: &str| folder.join(format!("{name}.{kind}"));
            server(&file("pem"), &file("key"))
        };
        let known = [of("trusted"), of("untrusted")];
        let seen = Arc::<Seen>::default();
        let names = UdpSocket::bind((Ipv4Addr::LOCALHOST, 53)).expect("the name server's port");
        let noted = Arc::clone(&seen);
        thread::spawn(move || answer_names(&names, &noted));
        for port in [80, 443] {
            let four = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).expect("a site's port");
            let six = TcpListener::bind((Ipv6Addr::LOCALHOST, port)).expect("a site's port");
            for listener in [four, six] {
                let (noted, known) = (Arc::clone(&seen), known.clone());
                thread::spawn(move || {
                    while let Ok((stream, from)) = listener.accept() {
                        if noted.is_mark(from, port) {
                            continue;
                        }
                        noted.unknown.fetch_add(1, Ordering::SeqCst);
                        let (noted, known) = (Arc::clone(&noted), known.clone());
                        thread::spawn(move || {
                            let _ = if port == 443 {
                                take(stream, Unknown(&noted), &known)
                            } else {
                                take_plain(stream, Unknown(&noted))
                            };
                        });
                    }
                });
            }
        }
        Net(seen)
    }

    /// What was looked up or connected to since the last call.
    pub fn take_asked(&self) -> BTreeSet<String> {
        std::mem::take(&mut *self.0.asked.lock().unwrap())
    }

    /// Connects to each of the servers. They take what comes in turn, so once they took this, they have
    /// all that came before it.
    pub fn mark(&self) {
        // Held, so that none is taken before it is written down.
        let mut marks = self.0.marks.lock().unwrap();
        for port in [80, 443] {
            for to in [
                SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
                SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
            ] {
                let mark = TcpStream::connect(to).expect("the site's port");
                marks.push((mark.local_addr().expect("its address"), port));
            }
        }
        let mark = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
        mark.send_to(&[], (Ipv4Addr::LOCALHOST, 53))
            .expect("the name server's port");
        marks.push((mark.local_addr().expect("its address"), 53));
    }

    /// Whether all that came before the last mark is in what was asked for.
    pub fn knows_all(&self) -> bool {
        self.0.marks.lock().unwrap().is_empty() && self.0.unknown.load(Ordering::SeqCst) == 0
    }

    pub fn take_served(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.served.lock().unwrap())
    }

    pub fn has_served(&self, line: &str) -> bool {
        self.0.served.lock().unwrap().iter().any(|one| one == line)
    }
}

impl Seen {
    fn note(&self, what: String) {
        self.asked.lock().unwrap().insert(what);
    }

    /// Whether this is one of the test's own, which is then over.
    fn is_mark(&self, from: SocketAddr, port: u16) -> bool {
        let mut marks = self.marks.lock().unwrap();
        let at = marks.iter().position(|mark| *mark == (from, port));
        at.map(|at| marks.swap_remove(at)).is_some()
    }
}

/// A connection that isn't noted yet.
struct Unknown<'a>(&'a Seen);

impl<'a> Unknown<'a> {
    fn is(self, what: String) -> &'a Seen {
        self.0.note(what);
        self.0
    }
}

impl Drop for Unknown<'_> {
    fn drop(&mut self) {
        self.0.unknown.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Every name has this computer's IPv4 address.
fn answer_names(socket: &UdpSocket, seen: &Seen) {
    let mut bytes = [0; 1500];
    while let Ok((size, from)) = socket.recv_from(&mut bytes) {
        if seen.is_mark(from, 53) {
            continue;
        }
        let question = &bytes[..size];
        let mut name = Vec::new();
        let mut at = 12;
        while let Some(part @ 1..) = question.get(at).map(|size| usize::from(*size)) {
            let part = question.get(at + 1..at + 1 + part).unwrap_or_default();
            name.push(String::from_utf8_lossy(part).to_lowercase());
            at += 1 + part.len().max(1);
        }
        let Some(kind) = question.get(at + 1..at + 3) else {
            continue;
        };
        seen.note(format!("lookup {}", name.join(".")));
        let known = kind == [0, 1];
        let mut answer = question[..2].to_vec();
        answer.extend([0x81, 0x80, 0, 1, 0, u8::from(known), 0, 0, 0, 0]);
        answer.extend(&question[12..at + 5]);
        if known {
            answer.extend([0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 1, 0, 4, 127, 0, 0, 1]);
        }
        let _ = socket.send_to(&answer, from);
    }
}

fn address(stream: &TcpStream) -> io::Result<String> {
    Ok(stream.local_addr()?.ip().to_string())
}

fn take(
    mut stream: TcpStream,
    unknown: Unknown<'_>,
    known: &[Arc<ServerConfig>; 2],
) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let own = address(&stream)?;
    let mut hello = Acceptor::default();
    let accepted = loop {
        let read = hello.read_tls(&mut stream);
        match hello.accept() {
            Ok(Some(accepted)) => break accepted,
            Ok(None) if matches!(read, Ok(1..)) => {}
            // It connected, and that is all it takes.
            _ => {
                unknown.is(format!("{own}:443"));
                return Ok(());
            }
        }
    };
    let name = accepted.client_hello().server_name().map(str::to_owned);
    let seen = unknown.is(format!("{}:443", name.as_ref().unwrap_or(&own)));
    let config = match name.as_deref() {
        Some(name) if TRUSTED.contains(&name) => &known[0],
        Some(UNTRUSTED) => &known[1],
        _ => return Ok(()),
    };
    let session = accepted
        .into_connection(Arc::clone(config))
        .map_err(|(error, _)| io::Error::other(error))?;
    let host = name.unwrap_or_default();
    serve(StreamOwned::new(session, stream), &host, &seen.served)
}

fn take_plain(mut stream: TcpStream, unknown: Unknown<'_>) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let own = address(&stream)?;
    let mut bytes = [0; 8192];
    let size = stream.read(&mut bytes).unwrap_or(0);
    let head = String::from_utf8_lossy(&bytes[..size]).to_lowercase();
    let host = head.lines().find_map(|line| line.strip_prefix("host:"));
    let host = host.map_or(own.as_str(), str::trim);
    unknown.is(format!("{host}:80"));
    stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
}
