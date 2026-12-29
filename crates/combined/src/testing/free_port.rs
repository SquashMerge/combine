#![cfg(feature = "test-support")]
//! A port for a test that needs one nobody listens on.

use std::net::TcpStream;
use std::sync::atomic::{AtomicU16, Ordering};

/// A port nothing uses. Not one of those the system hands out, on Linux from 32768 up: it would
/// give it to any connection made meanwhile. It is asked by connecting: a listener could outlive
/// this in a program that is started just then.
pub fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let first = 26_000 + u16::try_from(std::process::id() % 60).unwrap() * 100;
    loop {
        let port = first + NEXT.fetch_add(1, Ordering::SeqCst);
        let is_free = |address| TcpStream::connect((address, port)).is_err();
        if is_free("127.0.0.1") && is_free("::1") {
            return port;
        }
    }
}
