//! What notices a page's attempts to reach something. Everything stays on this Mac's loopback:
//! each try has a port of its own there, and every other name goes to a proxy in the page's own
//! data store, which notes the name, answers for the made-up sites itself and refuses the rest.

use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustls::crypto::aws_lc_rs;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

const PATIENCE: Duration = Duration::from_secs(6);

/// Names the proxy answers for. All others are only noted.
const SITES: [&str; 3] = ["a.named.test", "b.named.test", "any.public.test"];

#[derive(Default)]
struct Seen {
    /// The names of the tries whose port was connected to.
    ports: Mutex<BTreeSet<String>>,
    /// Every `host:port` the proxy was asked for.
    asked: Mutex<BTreeSet<String>>,
    /// The first line of each request a made-up site got, after its name.
    served: Mutex<Vec<String>>,
}

pub struct Net {
    seen: Arc<Seen>,
    ports: Arc<Mutex<Vec<(TcpListener, u16, String)>>>,
    stop: Arc<AtomicBool>,
    pub proxy: u16,
}

/// Port numbers are given to one try each, on both loopback addresses.
fn both(port: u16) -> io::Result<(TcpListener, TcpListener, u16)> {
    let four = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let port = four.local_addr()?.port();
    let six = TcpListener::bind((Ipv6Addr::LOCALHOST, port))?;
    four.set_nonblocking(true)?;
    six.set_nonblocking(true)?;
    Ok((four, six, port))
}

impl Net {
    pub fn new(dir: &std::path::Path) -> Net {
        let seen = Arc::new(Seen::default());
        let stop = Arc::new(AtomicBool::new(false));
        let ports: Arc<Mutex<Vec<(TcpListener, u16, String)>>> = Arc::default();
        let (known, noted, ended) = (Arc::clone(&ports), Arc::clone(&seen), Arc::clone(&stop));
        thread::spawn(move || {
            while !ended.load(Ordering::Relaxed) {
                for (listener, _, name) in known.lock().unwrap().iter() {
                    while let Ok((stream, _)) = listener.accept() {
                        noted.ports.lock().unwrap().insert(name.clone());
                        thread::spawn(move || answer_plainly(stream));
                    }
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
        let proxy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a proxy port");
        let port = proxy.local_addr().expect("the proxy's port").port();
        let (asked, tls) = (Arc::clone(&seen), tls(dir));
        thread::spawn(move || {
            for stream in proxy.incoming().flatten() {
                let (asked, tls) = (Arc::clone(&asked), Arc::clone(&tls));
                thread::spawn(move || {
                    let _ = pass(stream, &asked, &tls);
                });
            }
        });
        Net {
            seen,
            ports,
            stop,
            proxy: port,
        }
    }

    /// A port on which only the try `name` could connect.
    pub fn port(&self, name: &str) -> u16 {
        let (four, six, port) = (0..50)
            .find_map(|_| both(0).ok())
            .expect("a port free on both loopback addresses");
        let mut ports = self.ports.lock().unwrap();
        ports.push((four, port, name.to_owned()));
        ports.push((six, port, name.to_owned()));
        port
    }

    /// The tries noticed since the last call, at their ports or by the proxy.
    pub fn take_reached(&self) -> BTreeSet<String> {
        let mut reached = std::mem::take(&mut *self.seen.ports.lock().unwrap());
        let ports = self.ports.lock().unwrap();
        for asked in self.seen.asked.lock().unwrap().iter() {
            let port: Option<u16> = asked.rsplit(':').next().and_then(|port| port.parse().ok());
            let of_try = ports.iter().find(|(_, known, _)| Some(*known) == port);
            reached.extend(of_try.map(|(_, _, name)| name.clone()));
        }
        reached
    }

    /// What the proxy was asked for since the last call.
    pub fn take_asked(&self) -> BTreeSet<String> {
        std::mem::take(&mut *self.seen.asked.lock().unwrap())
    }

    pub fn take_served(&self) -> Vec<String> {
        std::mem::take(&mut *self.seen.served.lock().unwrap())
    }

    pub fn has_served(&self, line: &str) -> bool {
        self.seen.served.lock().unwrap().iter().any(|l| l == line)
    }
}

impl Drop for Net {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Listens at port 443 of the loopback interface, the one port a page may use elsewhere. Only the
/// system's own `nc` can do so without an administrator and without macOS asking the user about
/// a program that takes connections: the port is only free to all on every address, and `-b`
/// keeps it to the loopback interface.
pub struct Https {
    listeners: Vec<(Child, ChildStdin)>,
    got: Arc<Mutex<Vec<u8>>>,
}

impl Https {
    pub fn new() -> Https {
        let got = Arc::default();
        let listeners = ["-4", "-6"].map(|family| listen_at_443(family, &got));
        Https {
            listeners: listeners.into(),
            got,
        }
    }

    /// Whether anything came since the last call. It may be from another program.
    pub fn take(&self) -> bool {
        !std::mem::take(&mut *self.got.lock().unwrap()).is_empty()
    }
}

impl Drop for Https {
    fn drop(&mut self) {
        for (listener, _) in &mut self.listeners {
            let _ = listener.kill();
            let _ = listener.wait();
        }
    }
}

/// Another run of this program may have the port, so this waits for it a while.
fn listen_at_443(family: &str, got: &Arc<Mutex<Vec<u8>>>) -> (Child, ChildStdin) {
    let address = if family == "-4" {
        "127.0.0.1:443"
    } else {
        "[::1]:443"
    };
    let end = Instant::now() + Duration::from_secs(180);
    loop {
        let mut listener = Command::new("/usr/bin/nc")
            .args([family, "-k", "-l", "-b", "lo0", "443"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("nc runs");
        // It listens once a connection is taken, and has the port only if it still runs then.
        while listener.try_wait().expect("its state").is_none() {
            let Ok(mut probe) = TcpStream::connect(address) else {
                thread::sleep(Duration::from_millis(10));
                continue;
            };
            let mut out = listener.stdout.take().expect("its output");
            let _ = probe.write_all(b"probe");
            drop(probe);
            let mut bytes = [0; 4096];
            if !matches!(out.read(&mut bytes), Ok(n) if bytes[..n].starts_with(b"probe")) {
                break;
            }
            let got = Arc::clone(got);
            thread::spawn(move || {
                while let Ok(n @ 1..) = out.read(&mut bytes) {
                    got.lock().unwrap().extend_from_slice(&bytes[..n]);
                }
            });
            let input = listener.stdin.take().expect("its input");
            return (listener, input);
        }
        let _ = listener.kill();
        let _ = listener.wait();
        assert!(Instant::now() < end, "another program has port 443");
        thread::sleep(Duration::from_millis(500));
    }
}

fn answer_plainly(mut stream: TcpStream) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(PATIENCE));
    let mut bytes = [0; 8192];
    // A TLS hello gets no answer: that it came is all there is to notice.
    if matches!(stream.read(&mut bytes), Ok(n) if n > 0 && bytes[0] != 0x16) {
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\naccess-control-allow-origin: *\r\n\
              content-length: 2\r\nconnection: close\r\n\r\nok",
        );
    }
}

/// A certificate for the made-up sites, made anew for each run by the system's own tool.
fn tls(dir: &std::path::Path) -> Arc<ServerConfig> {
    let (key, certificate) = (dir.join("key.pem"), dir.join("certificate.pem"));
    let settings = dir.join("openssl.cnf");
    std::fs::write(
        &settings,
        "[req]\ndistinguished_name = name\nx509_extensions = more\n[name]\n\
         [more]\nsubjectAltName = DNS:*.named.test, DNS:any.public.test\n",
    )
    .expect("the settings");
    let made = Command::new("/usr/bin/openssl")
        .args([
            "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2",
        ])
        .args(["-subj", "/CN=named.test", "-config"])
        .arg(&settings)
        .args(["-keyout"])
        .arg(&key)
        .arg("-out")
        .arg(&certificate)
        .output()
        .expect("openssl runs");
    assert!(made.status.success(), "openssl made no certificate");
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("the protocol versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from_pem_file(certificate).expect("a certificate")],
            PrivateKeyDer::from_pem_file(key).expect("a key"),
        )
        .expect("a TLS server");
    Arc::new(config)
}

/// A server on this Mac with a certificate nobody trusts. Gives its port.
pub fn self_signed(dir: &std::path::Path) -> u16 {
    let config = tls(dir);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let port = listener.local_addr().expect("the port").port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let Ok(session) = ServerConnection::new(Arc::clone(&config)) else {
                return;
            };
            thread::spawn(move || {
                let mut stream = StreamOwned::new(session, stream);
                while stream.read(&mut [0; 1024]).is_ok_and(|size| size > 0) {}
            });
        }
    });
    port
}

/// One SOCKS 5 connection: notes the address asked for, and answers for the made-up sites.
fn pass(mut stream: TcpStream, seen: &Seen, tls: &Arc<ServerConfig>) -> io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    let mut two = [0; 2];
    stream.read_exact(&mut two)?;
    let mut methods = vec![0; usize::from(two[1])];
    stream.read_exact(&mut methods)?;
    stream.write_all(&[5, 0])?;
    let mut head = [0; 4];
    stream.read_exact(&mut head)?;
    let host = match head[3] {
        1 => {
            let mut address = [0; 4];
            stream.read_exact(&mut address)?;
            Ipv4Addr::from(address).to_string()
        }
        4 => {
            let mut address = [0; 16];
            stream.read_exact(&mut address)?;
            format!("[{}]", Ipv6Addr::from(address))
        }
        _ => {
            let mut size = [0; 1];
            stream.read_exact(&mut size)?;
            let mut name = vec![0; usize::from(size[0])];
            stream.read_exact(&mut name)?;
            String::from_utf8_lossy(&name).into_owned()
        }
    };
    stream.read_exact(&mut two)?;
    let port = u16::from_be_bytes(two);
    seen.asked.lock().unwrap().insert(format!("{host}:{port}"));
    if port != 443 || !SITES.contains(&host.as_str()) {
        return stream.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]);
    }
    stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])?;
    let session = ServerConnection::new(Arc::clone(tls)).map_err(io::Error::other)?;
    let mut stream = StreamOwned::new(session, stream);
    let mut request = Vec::new();
    let mut byte = [0; 1];
    while !request.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte)? == 0 {
            return Ok(());
        }
        request.push(byte[0]);
    }
    let request = String::from_utf8_lossy(&request).into_owned();
    let path = request.split(' ').nth(1).unwrap_or("/").to_owned();
    let socket = request.to_ascii_lowercase().contains("upgrade: websocket");
    let kind = if socket { "socket" } else { "file" };
    let line = format!("{host} {kind} {}", path.split('?').next().unwrap_or("/"));
    seen.served.lock().unwrap().push(line);
    let to = decode(path.split_once('?').map_or("", |(_, to)| to));
    let (status, header, body) = if path.starts_with("/to?") {
        ("302 Found", format!("location: {to}"), String::new())
    } else if path.starts_with("/on?") {
        (
            "307 Temporary Redirect",
            format!("location: {to}"),
            String::new(),
        )
    } else if path.starts_with("/list?") {
        let list = format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:4,\n{to}seg.ts\n#EXT-X-ENDLIST\n"
        );
        (
            "200 OK",
            "content-type: application/vnd.apple.mpegurl".to_owned(),
            list,
        )
    } else if path == "/pic.svg" {
        let picture = r#"<svg xmlns="http://www.w3.org/2000/svg" width="3" height="3"/>"#;
        (
            "200 OK",
            "content-type: image/svg+xml".to_owned(),
            picture.to_owned(),
        )
    } else if path == "/code.js" {
        (
            "200 OK",
            "content-type: text/javascript".to_owned(),
            "window.ran = 'yes'".to_owned(),
        )
    } else {
        (
            "200 OK",
            "content-type: text/plain".to_owned(),
            "ok".to_owned(),
        )
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\n{header}\r\naccess-control-allow-origin: *\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.conn.send_close_notify();
    stream.flush()
}

fn decode(text: &str) -> String {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        let hex = |b: Option<u8>| b.and_then(|b| char::from(b).to_digit(16));
        if byte == b'%' {
            if let (Some(high), Some(low)) = (hex(bytes.next()), hex(bytes.next())) {
                out.push(u8::try_from(high * 16 + low).unwrap_or(b'?'));
            }
        } else {
            out.push(byte);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
