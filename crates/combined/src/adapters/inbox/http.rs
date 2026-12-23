//! The small HTTP/1.1 client of an agent's local service: one request to a connection, a reply
//! of bounded size, no redirect and no proxy. The caller sets the time limit.

use std::io;
use std::net::SocketAddr;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

/// The most bytes of a reply's status line and headers together, and of one chunk's size line.
const HEAD_MAX_BYTES: usize = 16 * 1024;
const BODY_MAX_BYTES: usize = 1 << 20;

/// A request that closes its connection. `body` is JSON.
pub(super) fn request(
    method: &str,
    at: SocketAddr,
    path: &str,
    authorization: &str,
    body: Option<&[u8]>,
) -> Vec<u8> {
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {at}\r\nAuthorization: {authorization}\r\nConnection: close\r\n"
    );
    if let Some(body) = body {
        let length = body.len();
        head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {length}\r\n"
        ));
    }
    head.push_str("\r\n");
    let mut request = head.into_bytes();
    request.extend_from_slice(body.unwrap_or_default());
    request
}

/// Writes `request`, counting into `sent` the bytes the socket has taken.
pub(super) async fn write(
    stream: &mut TcpStream,
    request: &[u8],
    sent: &mut usize,
) -> io::Result<()> {
    while *sent < request.len() {
        match stream.write(&request[*sent..]).await? {
            0 => return Err(io::ErrorKind::WriteZero.into()),
            written => *sent += written,
        }
    }
    Ok(())
}

/// The `Authorization` value of HTTP's Basic scheme.
pub(super) fn basic(user: &str, password: &str) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut value = String::from("Basic ");
    for group in format!("{user}:{password}").as_bytes().chunks(3) {
        let bits = group
            .iter()
            .chain([0, 0].iter())
            .take(3)
            .fold(0, |bits, byte| (bits << 8) | u32::from(*byte));
        for place in 0..4 {
            if place <= group.len() {
                let digit = (bits >> (18 - 6 * place)) & 63;
                value.push(char::from(DIGITS[digit as usize]));
            } else {
                value.push('=');
            }
        }
    }
    value
}

/// How a reply says where its body ends.
enum Framing {
    Length(usize),
    Chunked,
    Close,
}

/// A reply whose head has been read.
pub(super) struct Reply {
    pub(super) status: u16,
    framing: Framing,
    stream: BufReader<TcpStream>,
}

/// The reply's status and headers, or `None` when what arrives isn't a whole HTTP head.
pub(super) async fn reply(stream: TcpStream) -> Option<Reply> {
    let mut stream = BufReader::new(stream);
    let mut left = HEAD_MAX_BYTES;
    let status_line = line(&mut stream, &mut left).await?;
    let mut words = status_line.split(' ');
    if !words.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let status = words.next().filter(|code| code.len() == 3)?.parse().ok()?;

    let mut framing = Framing::Close;
    loop {
        let header = line(&mut stream, &mut left).await?;
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':')?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            if !value.eq_ignore_ascii_case("chunked") {
                return None;
            }
            framing = Framing::Chunked;
        } else if name.eq_ignore_ascii_case("content-length")
            && !matches!(framing, Framing::Chunked)
        {
            framing = Framing::Length(value.parse().ok()?);
        }
    }
    Some(Reply {
        status,
        framing,
        stream,
    })
}

impl Reply {
    /// The whole body, or `None` when it is cut short, malformed or over 1 MiB.
    pub(super) async fn body(mut self) -> Option<Vec<u8>> {
        let mut body = Vec::new();
        match self.framing {
            Framing::Length(length) => append(&mut self.stream, &mut body, length).await?,
            Framing::Chunked => loop {
                let size = line(&mut self.stream, &mut { HEAD_MAX_BYTES }).await?;
                let size = size.split(';').next()?.trim();
                let size = usize::from_str_radix(size, 16).ok()?;
                if size == 0 {
                    break;
                }
                append(&mut self.stream, &mut body, size).await?;
                if !line(&mut self.stream, &mut { 2 }).await?.is_empty() {
                    return None;
                }
            },
            Framing::Close => {
                let most = BODY_MAX_BYTES as u64 + 1;
                self.stream.take(most).read_to_end(&mut body).await.ok()?;
            }
        }
        (body.len() <= BODY_MAX_BYTES).then_some(body)
    }
}

/// Reads the next `length` bytes onto `body`, if they fit.
async fn append(
    stream: &mut BufReader<TcpStream>,
    body: &mut Vec<u8>,
    length: usize,
) -> Option<()> {
    let start = body.len();
    if length > BODY_MAX_BYTES - start {
        return None;
    }
    body.resize(start + length, 0);
    stream.read_exact(&mut body[start..]).await.ok()?;
    Some(())
}

/// The next line without its end, taking what it reads off `left`. `None` when the stream or
/// `left` ends first.
async fn line(stream: &mut BufReader<TcpStream>, left: &mut usize) -> Option<String> {
    let mut bytes = Vec::new();
    let read = stream
        .take(*left as u64)
        .read_until(b'\n', &mut bytes)
        .await
        .ok()?;
    *left -= read;
    let line = bytes.strip_suffix(b"\n")?;
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    String::from_utf8(line.to_vec()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_pads_every_length() {
        for (password, expected) in [
            ("", "Basic dTo="),
            ("f", "Basic dTpm"),
            ("fo", "Basic dTpmbw=="),
            ("foo", "Basic dTpmb28="),
            ("\u{fb}\u{ff}", "Basic dTrDu8O/"),
        ] {
            assert_eq!(basic("u", password), expected, "{password:?}");
        }
    }
}
