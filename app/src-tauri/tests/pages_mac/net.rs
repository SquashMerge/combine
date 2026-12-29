//! Port 443 of this Mac, watched for what a page isn't to reach there. The rest that notices a
//! page's attempts is in `support/pages/net.rs`.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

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
