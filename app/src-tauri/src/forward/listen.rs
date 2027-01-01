//! The one place of Combine that listens on a network port: loopback only, on a port an approved
//! app URL names, and never on another port instead (tools/arch-guard).

use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const ADDRESSES: [IpAddr; 2] = [
    IpAddr::V4(Ipv4Addr::LOCALHOST),
    IpAddr::V6(Ipv6Addr::LOCALHOST),
];
/// Something on this computer answers or refuses at once.
const PROBE: Duration = Duration::from_millis(500);
const NAME_LIMIT: Duration = Duration::from_secs(2);

/// Why a port isn't listened on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoPort {
    /// Another program has it, named if it could be found out.
    Taken(Option<String>),
    /// The system keeps it for itself.
    NotAllowed,
    Failed(String),
}

/// What a port's connections are for.
pub trait Accept: Send + Sync {
    /// Waits until there is room for one more connection. False when the port is closed.
    fn room(&self, stop: &AtomicBool) -> bool;
    /// `v6` says which of the two addresses it came to. It may wait for room as [`Accept::room`]
    /// does, since another port's connection can have taken it.
    fn accepted(&self, stream: TcpStream, v6: bool, stop: &AtomicBool);
    /// Ends every [`Accept::room`] that waits, so that it looks at `stop`.
    fn wake(&self);
}

/// Both loopback addresses of one port. Dropping it closes them, and returns once they are free.
pub struct Port {
    stop: Arc<AtomicBool>,
    accept: Arc<dyn Accept>,
    /// What each thread waits for before it accepts anything; without it, it ends.
    gates: Vec<Sender<()>>,
    threads: Vec<(SocketAddr, JoinHandle<()>)>,
}

/// Starts a named thread.
type Start<'a> = &'a mut dyn FnMut(String, Box<dyn FnOnce() + Send>) -> io::Result<JoinHandle<()>>;

/// Whether something answers there. A program that listens on every address answers too, though
/// the system would let another take the one address from it.
fn answers(at: SocketAddr) -> bool {
    match TcpStream::connect_timeout(&at, PROBE) {
        Ok(_) => true,
        // Full, or held up: somebody is there.
        Err(error) => matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock),
    }
}

fn no_port(port: u16, error: &io::Error) -> NoPort {
    match error.kind() {
        ErrorKind::AddrInUse => NoPort::Taken(holder(port)),
        ErrorKind::PermissionDenied => NoPort::NotAllowed,
        _ => NoPort::Failed(error.to_string()),
    }
}

/// Listens on both addresses of every one of `ports`, or on none: nothing is accepted before all
/// are had and their threads stand. The error names the port it is about.
pub fn open_all(
    ports: &[u16],
    accept: impl Fn(u16) -> Arc<dyn Accept>,
) -> Result<Vec<Port>, (u16, NoPort)> {
    open_with(ports, accept, &mut |name, run| {
        thread::Builder::new().name(name).spawn(run)
    })
}

fn open_with(
    ports: &[u16],
    accept: impl Fn(u16) -> Arc<dyn Accept>,
    start: Start,
) -> Result<Vec<Port>, (u16, NoPort)> {
    let mut bound = Vec::new();
    for port in ports {
        match bind(*port) {
            Ok(listeners) => bound.push((*port, listeners)),
            Err(error) => {
                // Finding out who has it can take seconds, and the others aren't held meanwhile.
                drop(bound);
                return Err((*port, no_port(*port, &error)));
            }
        }
    }
    let mut open = Vec::new();
    for (port, listeners) in bound {
        let threads = run_all(port, listeners, accept(port), start);
        open.push(threads.map_err(|error| (port, NoPort::Failed(error.to_string())))?);
    }
    for gate in open.iter_mut().flat_map(|port| port.gates.drain(..)) {
        let _ = gate.send(());
    }
    Ok(open)
}

fn bind(port: u16) -> io::Result<Vec<(SocketAddr, TcpListener)>> {
    let at = ADDRESSES.map(|address| SocketAddr::new(address, port));
    if at.into_iter().any(answers) {
        return Err(ErrorKind::AddrInUse.into());
    }
    at.into_iter()
        .map(|at| Ok((at, TcpListener::bind(at)?)))
        .collect()
}

fn run_all(
    port: u16,
    listeners: Vec<(SocketAddr, TcpListener)>,
    accept: Arc<dyn Accept>,
    start: Start,
) -> io::Result<Port> {
    let mut open = Port {
        stop: Arc::new(AtomicBool::new(false)),
        accept,
        gates: Vec::new(),
        threads: Vec::new(),
    };
    for (at, listener) in listeners {
        let (stop, accept) = (Arc::clone(&open.stop), Arc::clone(&open.accept));
        let (gate, opened) = mpsc::channel();
        open.gates.push(gate);
        let run = move || {
            if opened.recv().is_ok() {
                run(&listener, at.is_ipv6(), &stop, &*accept);
            }
        };
        let thread = start(format!("app URL port {port}"), Box::new(run))?;
        open.threads.push((at, thread));
    }
    Ok(open)
}

fn run(listener: &TcpListener, v6: bool, stop: &AtomicBool, accept: &dyn Accept) {
    while accept.room(stop) {
        let stream = listener.accept();
        if stop.load(Ordering::SeqCst) {
            return;
        }
        match stream {
            Ok((stream, _)) => accept.accepted(stream, v6, stop),
            // The connection is gone already, or there are too many open files for a moment.
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.gates.clear();
        self.accept.wake();
        for (at, thread) in self.threads.drain(..) {
            // The thread waits for a connection; this is the last one.
            while !thread.is_finished() {
                if let Ok(last) = TcpStream::connect_timeout(&at, PROBE) {
                    let _ = last.shutdown(Shutdown::Both);
                }
                thread::sleep(Duration::from_millis(1));
            }
            let _ = thread.join();
        }
    }
}

/// The program that listens on `port`, by the system's own list. None when it isn't the user's,
/// or can't be told in time.
fn holder(port: u16) -> Option<String> {
    let mut lsof = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-Fc", "-sTCP:LISTEN"])
        .arg(format!("-iTCP:{port}"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let until = Instant::now() + NAME_LIMIT;
    while lsof.try_wait().ok()?.is_none() {
        if Instant::now() >= until {
            let _ = lsof.kill();
            let _ = lsof.wait();
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let said = lsof.wait_with_output().ok()?.stdout;
    let said = String::from_utf8_lossy(&said).into_owned();
    let name = said.lines().find_map(|line| line.strip_prefix('c'))?;
    let name: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
    (!name.is_empty()).then_some(name)
}

/// A port nothing uses, for one test. Not one of those the system hands out, on Linux from 32768
/// up: it would give it to any connection made meanwhile. It is asked by connecting, not by listening: a program that
/// another test starts just then would have the listener for a moment longer.
#[cfg(test)]
pub fn free_port() -> u16 {
    use std::sync::atomic::AtomicU16;
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let first = 20_000 + u16::try_from(std::process::id() % 60).unwrap_or(0) * 100;
    loop {
        let port = first + NEXT.fetch_add(1, Ordering::SeqCst);
        if is_free(port) {
            return port;
        }
    }
}

/// Whether nothing answers at either address of `port`.
#[cfg(test)]
pub fn is_free(port: u16) -> bool {
    ADDRESSES
        .iter()
        .all(|address| TcpStream::connect((*address, port)).is_err())
}

/// Waits until `port` is free. A program that another test starts just when a listener is closed
/// has it for a moment longer.
#[cfg(test)]
pub fn until_free(port: u16) {
    let end = Instant::now() + Duration::from_secs(10);
    while !is_free(port) {
        assert!(Instant::now() < end, "port {port} is still open");
        thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::sync::mpsc::channel;
    use std::sync::Mutex;

    use super::*;

    struct Took(Mutex<Sender<bool>>);

    impl Accept for Took {
        fn room(&self, stop: &AtomicBool) -> bool {
            !stop.load(Ordering::SeqCst)
        }
        fn accepted(&self, _: TcpStream, v6: bool, _: &AtomicBool) {
            let _ = self.0.lock().unwrap().send(v6);
        }
        fn wake(&self) {}
    }

    /// A port nobody has. Another test may take it in between, which `Port::open` then says.
    fn free() -> u16 {
        free_port()
    }

    fn open(port: u16, took: &Arc<Took>) -> Result<Port, NoPort> {
        let opened = open_all(&[port], |_| took.clone());
        opened
            .map(|mut open| open.remove(0))
            .map_err(|(_, why)| why)
    }

    fn accept() -> (Arc<Took>, std::sync::mpsc::Receiver<bool>) {
        let (tx, rx) = channel();
        (Arc::new(Took(Mutex::new(tx))), rx)
    }

    #[test]
    fn it_listens_on_both_loopback_addresses_and_is_free_again_after() {
        let (took, takes) = accept();
        let port = free();
        for _ in 0..3 {
            let held = open(port, &took).unwrap();
            for (address, v6) in [("127.0.0.1", false), ("::1", true)] {
                let mut stream = TcpStream::connect((address, port)).unwrap();
                assert_eq!(takes.recv(), Ok(v6));
                assert_eq!(stream.read(&mut [0; 1]).unwrap(), 0);
            }
            drop(held);
            // Its threads, which have the listeners, are gone by now.
            assert_eq!(Arc::strong_count(&took), 1);
            until_free(port);
        }
    }

    #[test]
    fn a_port_somebody_has_on_either_address_or_on_all_is_left_alone() {
        for address in ["127.0.0.1:0", "[::1]:0", "0.0.0.0:0", "[::]:0"] {
            let theirs = TcpListener::bind(address).unwrap();
            let port = theirs.local_addr().unwrap().port();
            let (took, takes) = accept();
            let refused = open(port, &took).err();
            let Some(NoPort::Taken(name)) = refused else {
                panic!("{address}: {refused:?}");
            };
            // Its name is asked of macOS's own `lsof`.
            if cfg!(target_os = "macos") {
                assert!(name.is_some_and(|name| !name.is_empty()), "{address}");
            }
            assert!(takes.try_recv().is_err());
            // Nor is the other address left open.
            let other = if address.starts_with('[') {
                "127.0.0.1"
            } else {
                "::1"
            };
            drop(theirs);
            until_free(port);
            assert!(TcpStream::connect((other, port)).is_err(), "{address}");
        }
    }

    #[test]
    fn nothing_is_accepted_when_another_of_the_ports_is_taken() {
        let (first, second) = (free(), free());
        let _theirs = TcpListener::bind(("127.0.0.1", second)).unwrap();
        let accepts = std::cell::Cell::new(0);
        let (took, _takes) = accept();
        let opened = open_all(&[first, second], |_| {
            accepts.set(accepts.get() + 1);
            took.clone()
        });
        assert!(matches!(opened, Err((port, NoPort::Taken(_))) if port == second));
        assert_eq!(accepts.get(), 0);
        until_free(first);
    }

    #[test]
    fn nothing_is_accepted_when_a_thread_of_the_ports_cant_start() {
        let (first, second) = (free(), free());
        let (took, takes) = accept();
        let mut tabs = Vec::new();
        let mut started = 0;
        let opened = open_with(&[first, second], |_| took.clone(), &mut |name, run| {
            started += 1;
            if started == 4 {
                // A tab that asks just then, with time for the others to take it.
                tabs.push(TcpStream::connect(("127.0.0.1", first)).unwrap());
                thread::sleep(Duration::from_millis(50));
                return Err(ErrorKind::WouldBlock.into());
            }
            thread::Builder::new().name(name).spawn(run)
        });
        assert!(matches!(opened, Err((port, NoPort::Failed(_))) if port == second));
        assert_eq!(tabs.len(), 1);
        assert!(takes.try_recv().is_err());
        assert_eq!(Arc::strong_count(&took), 1);
        for port in [first, second] {
            until_free(port);
        }
    }

    #[test]
    fn a_port_of_the_systems_is_said_to_be_one() {
        // Port 1 is nobody's on a Mac, and nobody but root may have it on a loopback address.
        let (took, _takes) = accept();
        assert_eq!(open(1, &took).err(), Some(NoPort::NotAllowed));
    }
}
