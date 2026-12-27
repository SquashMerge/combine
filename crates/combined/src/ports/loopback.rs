//! The loopback port: a connection to a program that listens on this host, for an app URL's
//! forwarded streams. It only connects. Whether a port may be connected to is core's decision.

use async_trait::async_trait;

/// Why there is no connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoLoopback {
    /// Nothing listens on the port.
    Refused,
    Failed,
}

#[async_trait]
pub trait Loopback: Send + Sync {
    /// Connects to `port` on `[::1]` or `127.0.0.1`, `v6` saying which is tried first, and never to
    /// another address.
    async fn connect(&self, port: u16, v6: bool) -> Result<LoopbackPair, NoLoopback>;
}

/// The two halves of a connection. Dropping both ends it.
pub struct LoopbackPair {
    pub reader: Box<dyn LoopbackReader>,
    pub writer: Box<dyn LoopbackWriter>,
}

#[async_trait]
pub trait LoopbackReader: Send {
    /// The next bytes, at most `most`, once there are some. Empty at the end; `None` when the
    /// connection broke.
    async fn read(&mut self, most: usize) -> Option<Vec<u8>>;
}

#[async_trait]
pub trait LoopbackWriter: Send {
    /// Whether the connection took all of `bytes`.
    async fn write(&mut self, bytes: &[u8]) -> bool;
    /// Says that nothing more comes; the other half goes on.
    async fn end(&mut self);
}

/// For a server without forwards: every port refuses.
pub struct NoLoopbacks;

#[async_trait]
impl Loopback for NoLoopbacks {
    async fn connect(&self, _port: u16, _v6: bool) -> Result<LoopbackPair, NoLoopback> {
        Err(NoLoopback::Refused)
    }
}
