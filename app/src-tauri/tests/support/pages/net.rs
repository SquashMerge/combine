//! What notices a page's attempts to reach something. Everything stays on this computer's loopback:
//! each try has a port of its own there, and every other name goes to a proxy in the page's own
//! data store, which notes the name, answers for the made-up sites itself and refuses the rest.

use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use rustls::crypto::aws_lc_rs;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

const PATIENCE: Duration = Duration::from_secs(6);

/// Names the proxy answers for. All others are only noted.
const SITES: [&str; 3] = ["a.named.test", "b.named.test", "any.public.test"];

/// Ports of the loopback interface on which one try each could connect.
pub struct Ports {
    /// The names of the tries whose port was connected to.
    reached: Arc<Mutex<BTreeSet<String>>>,
    all: Arc<Mutex<Vec<(TcpListener, u16, String)>>>,
    /// How often all of them were looked at.
    looks: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
struct Seen {
    /// Every `host:port` the proxy was asked for.
    asked: Mutex<BTreeSet<String>>,
    /// The first line of each request a made-up site got, after its name.
    served: Mutex<Vec<String>>,
}

pub struct Net {
    seen: Arc<Seen>,
    ports: Ports,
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

impl Ports {
    pub fn new() -> Ports {
        let ports = Ports {
            reached: Arc::default(),
            all: Arc::default(),
            looks: Arc::default(),
            stop: Arc::default(),
        };
        let (known, noted) = (Arc::clone(&ports.all), Arc::clone(&ports.reached));
        let (looks, ended) = (Arc::clone(&ports.looks), Arc::clone(&ports.stop));
        thread::spawn(move || {
            while !ended.load(Ordering::Relaxed) {
                for (listener, _, name) in known.lock().unwrap().iter() {
                    while let Ok((stream, _)) = listener.accept() {
                        noted.lock().unwrap().insert(name.clone());
                        thread::spawn(move || answer_plainly(stream));
                    }
                }
                looks.fetch_add(1, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(5));
            }
        });
        ports
    }

    /// How often all ports were looked at. What connected before is noted once this is two more: the
    /// first of them may have begun already.
    #[allow(dead_code)]
    pub fn looks(&self) -> u64 {
        self.looks.load(Ordering::SeqCst)
    }

    /// A port on which only the try `name` could connect.
    pub fn port(&self, name: &str) -> u16 {
        let (four, six, port) = (0..50)
            .find_map(|_| both(0).ok())
            .expect("a port free on both loopback addresses");
        let mut all = self.all.lock().unwrap();
        all.push((four, port, name.to_owned()));
        all.push((six, port, name.to_owned()));
        port
    }

    /// The tries noticed since the last call.
    pub fn take_reached(&self) -> BTreeSet<String> {
        std::mem::take(&mut *self.reached.lock().unwrap())
    }
}

impl Drop for Ports {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Net {
    pub fn new(dir: &Path) -> Net {
        let seen = Arc::new(Seen::default());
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
            ports: Ports::new(),
            proxy: port,
        }
    }

    /// A port on which only the try `name` could connect.
    pub fn port(&self, name: &str) -> u16 {
        self.ports.port(name)
    }

    /// The tries noticed since the last call, at their ports or by the proxy.
    pub fn take_reached(&self) -> BTreeSet<String> {
        let mut reached = self.ports.take_reached();
        let ports = self.ports.all.lock().unwrap();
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
fn tls(dir: &Path) -> Arc<ServerConfig> {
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
    server(&certificate, &key)
}

/// A server with this certificate.
pub fn server(certificate: &Path, key: &Path) -> Arc<ServerConfig> {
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

/// A server on this computer with a certificate nobody trusts. Gives its port.
pub fn self_signed(dir: &Path) -> u16 {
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
    serve(StreamOwned::new(session, stream), &host, &seen.served)
}

/// Answers the one request of a connection to the made-up site `host`, and notes it.
pub fn serve(
    mut stream: StreamOwned<ServerConnection, TcpStream>,
    host: &str,
    served: &Mutex<Vec<String>>,
) -> io::Result<()> {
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
    served.lock().unwrap().push(line);
    let header = |name: &str| {
        let mut lines = request.lines().filter_map(|line| line.split_once(": "));
        lines.find_map(|(is, value)| is.eq_ignore_ascii_case(name).then_some(value))
    };
    // What isn't read would cut the answer off.
    let size = header("content-length").and_then(|size| size.parse().ok());
    stream.read_exact(&mut vec![0; size.unwrap_or(0)])?;
    // A beacon is only sent on by an answer that names its page.
    let origin = header("origin").unwrap_or("*").to_owned();
    let to = decode(path.split_once('?').map_or("", |(_, to)| to));
    let (status, header, body) = if path.starts_with("/to?") {
        ("302 Found", format!("location: {to}"), String::new())
    } else if path.starts_with("/on?") {
        (
            "307 Temporary Redirect",
            format!("location: {to}"),
            String::new(),
        )
    } else if let Some(status) = ["301", "302", "303", "307", "308"]
        .into_iter()
        .find(|status| path.starts_with(&format!("/{status}?")))
    {
        (status, format!("location: {to}"), String::new())
    } else if path.starts_with("/list?") {
        let list = format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:4,\n{to}seg.ts\n#EXT-X-ENDLIST\n"
        );
        (
            "200 OK",
            "content-type: application/vnd.apple.mpegurl".to_owned(),
            list,
        )
    } else if path.starts_with("/password") {
        (
            "401 Unauthorized",
            "www-authenticate: Basic realm=\"x\"".to_owned(),
            "no".to_owned(),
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
        "HTTP/1.1 {status}\r\n{header}\r\naccess-control-allow-origin: {origin}\r\n\
         access-control-allow-credentials: true\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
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
