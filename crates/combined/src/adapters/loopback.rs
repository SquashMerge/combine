//! Connects to programs that listen on this host, on its two loopback addresses and nowhere else.
//! It opens no listener.

use std::future::Future;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;

use crate::ports::{Loopback, LoopbackPair, LoopbackReader, LoopbackWriter, NoLoopback};

/// A program on the same host answers at once, unless its queue is full.
const CONNECT_LIMIT: Duration = Duration::from_secs(10);

pub struct HostLoopback;

#[async_trait]
impl Loopback for HostLoopback {
    async fn connect(&self, port: u16, v6: bool) -> Result<LoopbackPair, NoLoopback> {
        let mut addresses = [
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ];
        if !v6 {
            addresses.reverse();
        }
        let to = addresses.map(|address| SocketAddr::new(address, port));
        let stream = first(to, CONNECT_LIMIT, TcpStream::connect).await?;
        let _ = stream.set_nodelay(true);
        let (reader, writer) = stream.into_split();
        Ok(LoopbackPair {
            reader: Box::new(Reader(reader)),
            writer: Box::new(Writer(writer)),
        })
    }
}

/// The first of the addresses that answers, all of them tried within `limit`.
async fn first<T, C: Future<Output = io::Result<T>>>(
    addresses: [SocketAddr; 2],
    limit: Duration,
    connect: impl Fn(SocketAddr) -> C,
) -> Result<T, NoLoopback> {
    let mut why = NoLoopback::Refused;
    let tries = async {
        for address in addresses {
            match connect(address).await {
                Ok(stream) => return Ok(stream),
                Err(error) if nobody_there(&error) => {}
                Err(_) => why = NoLoopback::Failed,
            }
        }
        Err(why)
    };
    let tried = tokio::time::timeout(limit, tries).await;
    tried.unwrap_or(Err(NoLoopback::Failed))
}

/// Nothing listens at the address, or the host has no such address: one without IPv6 says so in
/// several ways.
fn nobody_there(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::ConnectionRefused
            | ErrorKind::AddrNotAvailable
            | ErrorKind::NetworkUnreachable
            | ErrorKind::HostUnreachable
    ) || error.raw_os_error() == Some(libc::EAFNOSUPPORT)
}

struct Reader(OwnedReadHalf);

#[async_trait]
impl LoopbackReader for Reader {
    async fn read(&mut self, most: usize) -> Option<Vec<u8>> {
        let mut bytes = vec![0; most];
        let read = self.0.read(&mut bytes).await.ok()?;
        bytes.truncate(read);
        Some(bytes)
    }
}

struct Writer(OwnedWriteHalf);

#[async_trait]
impl LoopbackWriter for Writer {
    async fn write(&mut self, bytes: &[u8]) -> bool {
        self.0.write_all(bytes).await.is_ok()
    }

    async fn end(&mut self) {
        let _ = self.0.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_host_without_ipv6_refuses_too_and_both_addresses_share_the_limit() {
        let both = [
            SocketAddr::new(Ipv6Addr::LOCALHOST.into(), 1),
            SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 1),
        ];
        let long = Duration::from_secs(60);
        for (v6, why) in [
            (libc::EAFNOSUPPORT, NoLoopback::Refused),
            (libc::ENETUNREACH, NoLoopback::Refused),
            (libc::EMFILE, NoLoopback::Failed),
        ] {
            let connect = |to: SocketAddr| {
                let code = if to.is_ipv6() { v6 } else { libc::ECONNREFUSED };
                std::future::ready(Err::<(), _>(io::Error::from_raw_os_error(code)))
            };
            assert_eq!(first(both, long, connect).await, Err(why), "{v6}");
        }
        let limit = Duration::from_millis(200);
        let slow = |_| async move {
            tokio::time::sleep(limit * 3 / 4).await;
            Err::<(), _>(io::Error::from_raw_os_error(libc::ECONNREFUSED))
        };
        assert_eq!(first(both, limit, slow).await, Err(NoLoopback::Failed));
    }
}
