//! One framed connection to herdr-core: the hello handshake, JSON-RPC calls on channel 0 and
//! every other frame on one channel per connection.
//!
//! A reader task and a writer task own the socket halves. The writer drains a bounded queue
//! that callers fill with `try_send`, so a handle method never waits on the socket. The reader
//! sends each reply to its call by id and each other frame, in order, into one unbounded
//! channel; the channel exists before the first call, so frames that arrive in the same read as
//! an attach reply are never lost.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{timeout_at, Instant};

use super::frame::{self, Decoder, Frame, Kind};
use super::jsonrpc::{self, Hello, RpcError};
use crate::ports::{BackendError, BackendResult};

pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Encoded frames waiting for the writer task. Room for the largest reopen replay
/// (`fencing::REOPEN_QUEUE_FRAMES`) with the same again for credit and typed input.
pub(super) const WRITER_QUEUE_FRAMES: usize = 2_048;

const READ_CHUNK: usize = 64 * 1024;

/// What a call can come back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CallError {
    Rpc(RpcError),
    Failed(String),
}

impl CallError {
    pub(super) fn to_failure(&self) -> BackendError {
        match self {
            CallError::Rpc(error) => error.to_failure(),
            CallError::Failed(detail) => BackendError::Failed(detail.clone()),
        }
    }
}

#[derive(Default)]
struct Pending {
    calls: HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>,
    raw: Option<(u64, oneshot::Sender<Vec<u8>>)>,
    closed: bool,
}

type SharedPending = Arc<Mutex<Pending>>;

fn lock(pending: &SharedPending) -> MutexGuard<'_, Pending> {
    pending.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Waits for one free slot in a writer queue. Pending when there is no queue; `None` once the
/// queue is closed. Credit goes through this so it waits for room instead of being dropped.
pub(super) async fn reserve_slot(
    writer: Option<&mpsc::Sender<Vec<u8>>>,
) -> Option<mpsc::Permit<'_, Vec<u8>>> {
    match writer {
        Some(writer) => writer.reserve().await.ok(),
        None => std::future::pending().await,
    }
}

pub(super) struct Connection {
    writer: Option<mpsc::Sender<Vec<u8>>>,
    pending: SharedPending,
    next_id: AtomicU64,
    reader: JoinHandle<()>,
    writer_task: Option<JoinHandle<()>>,
    hello: Hello,
}

/// A connection and the receiving end of its non-RPC frames.
pub(super) type Opened = (Connection, mpsc::UnboundedReceiver<Frame>);

pub(super) struct RawRequest {
    id: u64,
    frame: Vec<u8>,
}

pub(super) struct RawCall<'a> {
    pending: &'a SharedPending,
    id: u64,
    reply: oneshot::Receiver<Vec<u8>>,
}

impl RawCall<'_> {
    pub(super) fn id(&self) -> u64 {
        self.id
    }

    pub(super) async fn reply(self) -> Option<Vec<u8>> {
        // Keep the registration armed while awaiting the reply.
        let mut call = self;
        (&mut call.reply).await.ok()
    }
}

impl Drop for RawCall<'_> {
    fn drop(&mut self) {
        let mut pending = lock(self.pending);
        if pending.raw.as_ref().is_some_and(|(id, _)| *id == self.id) {
            pending.raw = None;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EnqueueError {
    Closed,
    TimedOut,
}

/// Holds a raw reader's publication gate across a synchronous enqueue on another connection.
pub(super) struct IdleRawReader<'a> {
    _pending: MutexGuard<'a, Pending>,
}

impl Connection {
    /// Connects to the socket and runs the handshake. The caller passes a path it has checked.
    pub(super) async fn open(socket: &Path) -> BackendResult<Opened> {
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, UnixStream::connect(socket))
            .await
            .map_err(|_| BackendError::Failed("connecting to herdr-core timed out".to_string()))?
            .map_err(|error| BackendError::Failed(format!("connecting to herdr-core: {error}")))?;
        Connection::from_stream(stream).await
    }

    /// Naming uses a fresh deadline for each of connect and hello, both within the job budget.
    pub(super) async fn open_raw(
        socket: &Path,
        deadline: Instant,
        operation: Duration,
    ) -> BackendResult<Opened> {
        let stream = timeout_at(
            deadline.min(Instant::now() + operation),
            UnixStream::connect(socket),
        )
        .await
        .map_err(|_| BackendError::Failed("connecting to herdr-core timed out".to_string()))?
        .map_err(|error| BackendError::Failed(format!("connecting to herdr-core: {error}")))?;
        Self::handshake(stream, deadline.min(Instant::now() + operation), true).await
    }

    pub(super) async fn from_stream<S>(stream: S) -> BackendResult<Opened>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        Self::handshake(stream, Instant::now() + HELLO_TIMEOUT, false).await
    }

    async fn handshake<S>(stream: S, deadline: Instant, raw: bool) -> BackendResult<Opened>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        let (mut read, mut write) = tokio::io::split(stream);
        let (hello, leftover) = timeout_at(deadline, async {
            write
                .write_all(jsonrpc::hello_line().as_bytes())
                .await
                .map_err(|error| BackendError::Failed(format!("sending hello: {error}")))?;
            read_hello(&mut read, raw).await
        })
        .await
        .map_err(|_| BackendError::Failed("herdr-core did not answer hello".to_string()))??;

        let pending = SharedPending::default();
        let (frames_tx, frames_rx) = mpsc::unbounded_channel();
        let (writer_tx, writer_rx) = mpsc::channel(WRITER_QUEUE_FRAMES);
        let reader = tokio::spawn(read_loop(
            read,
            leftover,
            Arc::clone(&pending),
            frames_tx,
            raw,
        ));
        let writer_task = tokio::spawn(write_loop(write, writer_rx));
        Ok((
            Connection {
                writer: Some(writer_tx),
                pending,
                next_id: AtomicU64::new(1),
                reader,
                writer_task: Some(writer_task),
                hello,
            },
            frames_rx,
        ))
    }

    pub(super) fn hello(&self) -> &Hello {
        &self.hello
    }

    /// The queue a handle sends encoded frames into.
    pub(super) fn sender(&self) -> Option<mpsc::Sender<Vec<u8>>> {
        self.writer.clone()
    }

    pub(super) async fn reserve(&self) -> Option<mpsc::Permit<'_, Vec<u8>>> {
        reserve_slot(self.writer.as_ref()).await
    }

    pub(super) fn prepare_raw(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> serde_json::Result<RawRequest> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let frame = frame::rpc(&jsonrpc::raw_request(id, method, params)?);
        Ok(RawRequest { id, frame })
    }

    /// Check the queue and EOF under the same lock the raw reader uses to publish either.
    /// If there are frames to handle, release the lock before decoding them.
    pub(super) fn idle_raw_reader(
        &self,
        frames: &mpsc::UnboundedReceiver<Frame>,
    ) -> Result<Option<IdleRawReader<'_>>, EnqueueError> {
        let pending = lock(&self.pending);
        if pending.closed {
            return Err(EnqueueError::Closed);
        }
        Ok(frames
            .is_empty()
            .then_some(IdleRawReader { _pending: pending }))
    }

    /// The send cutoff. No await separates registering the id and making the frame visible
    /// to the writer. Once this returns a call, dropping it cannot retract the frame.
    pub(super) fn enqueue_raw(
        &self,
        permit: mpsc::Permit<'_, Vec<u8>>,
        request: RawRequest,
        deadline: Instant,
    ) -> Result<RawCall<'_>, EnqueueError> {
        let mut pending = lock(&self.pending);
        if Instant::now() >= deadline {
            return Err(EnqueueError::TimedOut);
        }
        if pending.closed || pending.raw.is_some() {
            return Err(EnqueueError::Closed);
        }
        let (tx, reply) = oneshot::channel();
        pending.raw = Some((request.id, tx));
        permit.send(request.frame);
        Ok(RawCall {
            pending: &self.pending,
            id: request.id,
            reply,
        })
    }

    pub(super) async fn call(&self, method: &str, params: Value) -> Result<Value, CallError> {
        self.call_within(method, params, CALL_TIMEOUT).await
    }

    /// `call` with its own time limit for the reply.
    pub(super) async fn call_within(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CallError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = oneshot::channel();
        {
            let mut pending = lock(&self.pending);
            if pending.closed {
                return Err(CallError::Failed("the connection is closed".to_string()));
            }
            pending.calls.insert(id, reply_tx);
        }
        let sent = match &self.writer {
            Some(writer) => writer
                .send(frame::rpc(&jsonrpc::request(id, method, params)))
                .await
                .is_ok(),
            None => false,
        };
        if !sent {
            lock(&self.pending).calls.remove(&id);
            return Err(CallError::Failed("the connection is closed".to_string()));
        }
        match tokio::time::timeout(timeout, reply_rx).await {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(error))) => Err(CallError::Rpc(error)),
            Ok(Err(_)) => Err(CallError::Failed(
                "the connection closed before the reply".to_string(),
            )),
            Err(_) => {
                lock(&self.pending).calls.remove(&id);
                Err(CallError::Failed(format!("{method} timed out")))
            }
        }
    }

    /// Lets the writer flush what is queued, then ends the connection.
    pub(super) fn close(mut self) {
        self.writer = None;
        self.writer_task = None;
        self.reader.abort();
    }
}

impl Drop for Connection {
    /// Ends both tasks, dropping whatever the writer still held.
    fn drop(&mut self) {
        self.reader.abort();
        if let Some(task) = &self.writer_task {
            task.abort();
        }
    }
}

async fn read_hello<R: AsyncRead + Unpin>(
    read: &mut R,
    bounded: bool,
) -> BackendResult<(Hello, Vec<u8>)> {
    let mut buffer = Vec::new();
    let mut chunk = vec![0u8; READ_CHUNK];
    loop {
        if let Some(end) = buffer.iter().position(|byte| *byte == b'\n') {
            if bounded && end > READ_CHUNK {
                break;
            }
            let hello = jsonrpc::parse_hello(&buffer[..end])?;
            return Ok((hello, buffer[end + 1..].to_vec()));
        }
        if bounded && buffer.len() > READ_CHUNK {
            break;
        }
        let count = read
            .read(&mut chunk)
            .await
            .map_err(|error| BackendError::Failed(format!("reading hello: {error}")))?;
        if count == 0 {
            return Err(BackendError::Failed(
                "herdr-core closed before answering hello".to_string(),
            ));
        }
        buffer.extend_from_slice(&chunk[..count]);
    }
    Err(BackendError::Failed(
        "herdr-core hello is too large".to_string(),
    ))
}

async fn write_loop<W: AsyncWrite + Unpin>(mut write: W, mut queue: mpsc::Receiver<Vec<u8>>) {
    while let Some(bytes) = queue.recv().await {
        if write.write_all(&bytes).await.is_err() {
            return;
        }
    }
    let _ = write.shutdown().await;
}

async fn read_loop<R: AsyncRead + Unpin>(
    mut read: R,
    leftover: Vec<u8>,
    pending: SharedPending,
    frames: mpsc::UnboundedSender<Frame>,
    raw: bool,
) {
    let mut decoder = Decoder::new();
    decoder.push(&leftover);
    let mut chunk = vec![0u8; READ_CHUNK];
    'read: loop {
        loop {
            match decoder.next_frame() {
                Ok(Some(frame)) => route(frame, &pending, &frames, raw),
                Ok(None) => break,
                Err(_) => break 'read,
            }
        }
        match read.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(count) => decoder.push(&chunk[..count]),
        }
    }
    // Publish EOF or a decoder failure through the raw reader's gate, before dropping frames.
    let mut pending = lock(&pending);
    pending.closed = true;
    pending.calls.clear();
    pending.raw = None;
}

fn route(frame: Frame, pending: &SharedPending, frames: &mpsc::UnboundedSender<Frame>, raw: bool) {
    if frame.channel == 0 {
        if frame.kind != Kind::Data {
            return;
        }
        if raw {
            if let Some(id) = jsonrpc::raw_response_id(&frame.payload) {
                let mut pending = lock(pending);
                if pending
                    .raw
                    .as_ref()
                    .is_some_and(|(active, _)| *active == id)
                {
                    if let Some((_, reply)) = pending.raw.take() {
                        let _ = reply.send(frame.payload);
                    }
                }
            }
        } else if let Some((id, result)) = jsonrpc::parse_response(&frame.payload) {
            if let Some(reply) = lock(pending).calls.remove(&id) {
                let _ = reply.send(result);
            }
        }
        return;
    }
    let _publication = raw.then(|| lock(pending));
    let _ = frames.send(frame);
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::io::DuplexStream;

    use super::*;

    fn hello_reply() -> Vec<u8> {
        let mut line = json!({
            "jsonrpc": "2.0",
            "id": 0,
            "result": {
                "generation": 1,
                "version": "0.1.21",
                "framed": true,
                "core": {"id": "x", "name": "y"},
                "methods": [
                    "terminal.attach", "terminal.list", "terminal.run", "terminal.kill",
                    "events.subscribe"
                ],
                "features": ["automatic_input"],
            }
        })
        .to_string()
        .into_bytes();
        line.push(b'\n');
        line
    }

    async fn read_line(server: &mut DuplexStream) -> Vec<u8> {
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        while server.read_exact(&mut byte).await.is_ok() {
            if byte[0] == b'\n' {
                break;
            }
            line.push(byte[0]);
        }
        line
    }

    #[tokio::test]
    async fn bytes_after_the_hello_line_are_framed() {
        let (client, mut server) = tokio::io::duplex(65_536);
        let mut reply = hello_reply();
        reply.extend(frame::encode(5, Kind::Data, b"first paint"));
        let serve = tokio::spawn(async move {
            let line = read_line(&mut server).await;
            assert!(String::from_utf8_lossy(&line).contains("\"framed\":true"));
            server.write_all(&reply).await.expect("write");
            server
        });
        let (connection, mut frames) = Connection::from_stream(client).await.expect("open");
        assert!(connection.hello().has_feature("automatic_input"));
        let frame = frames.recv().await.expect("a frame");
        assert_eq!((frame.channel, frame.payload), (5, b"first paint".to_vec()));
        let _server = serve.await.expect("server");
    }

    #[tokio::test]
    async fn frames_in_the_same_read_as_the_attach_reply_reach_the_channel() {
        let (client, mut server) = tokio::io::duplex(65_536);
        let serve = tokio::spawn(async move {
            read_line(&mut server).await;
            server.write_all(&hello_reply()).await.expect("write");
            let mut header = [0u8; frame::HEADER_LEN];
            server
                .read_exact(&mut header)
                .await
                .expect("a request frame");
            let length = u32::from_le_bytes([header[5], header[6], header[7], header[8]]);
            let mut body = vec![0u8; length as usize];
            server.read_exact(&mut body).await.expect("body");
            let request: Value = serde_json::from_slice(&body).expect("json");
            let mut both = frame::rpc(
                json!({"jsonrpc": "2.0", "id": request["id"], "result": {"channel": 1}})
                    .to_string()
                    .as_bytes(),
            );
            both.extend(frame::encode(1, Kind::Resize, &[80, 0, 24, 0]));
            both.extend(frame::encode(1, Kind::Data, b"paint"));
            server.write_all(&both).await.expect("write");
            server
        });
        let (connection, mut frames) = Connection::from_stream(client).await.expect("open");
        let result = connection
            .call("terminal.attach", json!({}))
            .await
            .expect("the reply");
        assert_eq!(result["channel"], json!(1));
        let first = frames.recv().await.expect("resize");
        let second = frames.recv().await.expect("paint");
        assert_eq!(
            (first.kind, second.payload),
            (Kind::Resize, b"paint".to_vec())
        );
        let _server = serve.await.expect("server");
    }

    #[tokio::test]
    async fn adopted_tab_raw_routing_and_cancellation() {
        async fn request_id(server: &mut DuplexStream) -> u64 {
            let mut header = [0; frame::HEADER_LEN];
            server.read_exact(&mut header).await.unwrap();
            let mut body = vec![0; u32::from_le_bytes(header[5..].try_into().unwrap()) as usize];
            server.read_exact(&mut body).await.unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()["id"]
                .as_u64()
                .unwrap()
        }

        let (client, mut server) = tokio::io::duplex(65_536);
        let deadline = Instant::now() + Duration::from_secs(3);
        timeout_at(deadline, async {
            let (opened, ()) = tokio::join!(Connection::handshake(client, deadline, true), async {
                read_line(&mut server).await;
                server.write_all(&hello_reply()).await.unwrap();
            });
            let (connection, _) = opened.unwrap();
            let abandoned = connection.enqueue_raw(
                connection.reserve().await.unwrap(),
                connection.prepare_raw("doc.get", json!({})).unwrap(),
                deadline,
            ).unwrap();
            let old_id = request_id(&mut server).await;
            assert_eq!(abandoned.id(), old_id);
            assert!(tokio::time::timeout(Duration::from_millis(10), abandoned.reply()).await.is_err());
            assert!(lock(&connection.pending).raw.is_none());

            let call = connection.enqueue_raw(
                connection.reserve().await.unwrap(),
                connection.prepare_raw("doc.get", json!({})).unwrap(),
                deadline,
            ).unwrap();
            let id = request_id(&mut server).await;
            assert_eq!(id, call.id());
            let valid = format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"value": {{ "n": 1.000e0 }},"version":1}}}}"#);
            for reply in [
                format!(r#"{{"jsonrpc":"2.0","id":{old_id},"result":null}}"#),
                format!(r#"{{"jsonrpc":"2.0","id":{id},"id":{id},"result":null}}"#),
                format!(r#"{{"jsonrpc":"2.0","id":"{id}","result":null}}"#),
                format!(r#"{{"jsonrpc":"2.0","id":{id}.0,"result":null}}"#),
                r#"{"jsonrpc":"2.0","id":null,"result":null}"#.to_owned(),
                valid.clone(),
            ] {
                server.write_all(&frame::rpc(reply.as_bytes())).await.unwrap();
            }
            assert_eq!(call.reply().await.unwrap(), valid.as_bytes());
            assert!(lock(&connection.pending).raw.is_none());

            let call = connection.enqueue_raw(
                connection.reserve().await.unwrap(),
                connection.prepare_raw("doc.get", json!({})).unwrap(),
                deadline,
            ).unwrap();
            request_id(&mut server).await;
            drop(server);
            assert!(call.reply().await.is_none());
            assert!(lock(&connection.pending).raw.is_none());
        }).await.expect("raw routing deadline");
    }
}
