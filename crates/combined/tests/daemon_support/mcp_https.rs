#![cfg(feature = "test-support")]
#![allow(dead_code)] // Each integration test crate uses a different part of this fixture.

use std::collections::BTreeMap;
use std::future::Future;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use combined::testing::ANSWER_WAIT;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Notify};
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::{crypto::aws_lc_rs, ServerConfig};
use tokio_rustls::TlsAcceptor;

pub const CA_PEM: &[u8] = include_bytes!("mcp_tls/ca.pem");
pub const LEAF_PEM: &[u8] = include_bytes!("mcp_tls/leaf.pem");
pub const LEAF_KEY: &[u8] = include_bytes!("mcp_tls/leaf-key.pem");
/// The longest a held reply waits for its release before it is sent anyway: a fallback so the
/// fixture never holds a connection forever, not a wait for something a test expects.
const HOLD: Duration = Duration::from_secs(8);

#[derive(Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Value,
}

impl Request {
    pub fn rpc_method(&self) -> Option<&str> {
        self.body["method"].as_str()
    }

    pub fn respond(&self, result: Value) -> Value {
        json!({"jsonrpc":"2.0", "id":self.body["id"], "result":result})
    }

    pub fn initialize(&self) -> Value {
        self.initialize_version(&self.body["params"]["protocolVersion"])
    }

    /// Fixtures that issue a session ID must negotiate a revision with sessions.
    pub fn initialize_session(&self) -> Reply {
        Reply::json(self.initialize_version(&json!("2025-11-25"))).session()
    }

    fn initialize_version(&self, version: &Value) -> Value {
        self.respond(json!({
            "protocolVersion":version,
            "capabilities":{"tools":{}},
            "serverInfo":{"name":"combine-test","version":"1"}
        }))
    }
}

pub struct Reply {
    pub status: &'static str,
    pub content_type: &'static str,
    pub headers: Vec<(&'static str, Vec<u8>)>,
    pub body: Vec<u8>,
    pub chunked: bool,
    pub hold: Option<watch::Receiver<bool>>,
}

impl Reply {
    pub fn status(status: &'static str) -> Self {
        Self {
            status,
            content_type: "text/plain",
            headers: vec![],
            body: vec![],
            chunked: false,
            hold: None,
        }
    }

    pub fn json(value: Value) -> Self {
        Self {
            content_type: "application/json",
            body: value.to_string().into_bytes(),
            ..Self::status("200 OK")
        }
    }

    pub fn sse(value: Value) -> Self {
        Self {
            content_type: "text/event-stream",
            body: format!("data: {value}\n\n").into_bytes(),
            ..Self::status("200 OK")
        }
    }

    pub fn session(mut self) -> Self {
        self.headers
            .push(("Mcp-Session-Id", b"combine-fixture".to_vec()));
        self
    }
}

pub struct HttpsServer {
    pub uri: String,
    requests: Arc<Mutex<Vec<Request>>>,
    changed: Arc<Notify>,
    task: JoinHandle<()>,
}

impl HttpsServer {
    pub async fn start<F, Fut>(reply: F) -> Self
    where
        F: Fn(Request) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Reply> + Send,
    {
        let server = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                CertificateDer::pem_slice_iter(LEAF_PEM)
                    .collect::<Result<_, _>>()
                    .unwrap(),
                PrivateKeyDer::from_pem_slice(LEAF_KEY).unwrap(),
            )
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(server));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let uri = format!("https://{}/mcp", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let changed = Arc::new(Notify::new());
        let track = Arc::clone(&requests);
        let wake = Arc::clone(&changed);
        let reply = Arc::new(reply);
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (socket, _) = accepted.unwrap();
                        let tls = acceptor.clone();
                        let track = Arc::clone(&track);
                        let wake = Arc::clone(&wake);
                        let reply = Arc::clone(&reply);
                        connections.spawn(async move {
                            let _ = serve(socket, tls, &track, &wake, &*reply).await;
                        });
                    }
                    done = connections.join_next(), if !connections.is_empty() => {
                        if let Some(Err(error)) = done {
                            std::panic::resume_unwind(error.into_panic());
                        }
                    }
                }
            }
        });
        Self {
            uri,
            requests,
            changed,
            task,
        }
    }

    pub async fn wait_for(&self, predicate: impl Fn(&[Request]) -> bool) {
        tokio::time::timeout(ANSWER_WAIT, async {
            loop {
                let changed = self.changed.notified();
                if predicate(&self.requests.lock().unwrap()) {
                    return;
                }
                changed.await;
            }
        })
        .await
        .expect("HTTPS fixture did not receive expected request");
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for HttpsServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve<F, Fut>(
    socket: TcpStream,
    tls: TlsAcceptor,
    ledger: &Mutex<Vec<Request>>,
    wake: &Notify,
    reply: &F,
) -> std::io::Result<()>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Reply>,
{
    let mut reader = BufReader::new(tls.accept(socket).await?);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    let mut first = line.split_whitespace();
    let method = first.next().unwrap_or_default().to_owned();
    let path = first.next().unwrap_or_default().to_owned();
    let mut headers = BTreeMap::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let bytes = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    assert!(bytes <= 1_048_576);
    let mut body = vec![0; bytes];
    reader.read_exact(&mut body).await?;
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let request = Request {
        method,
        path,
        headers,
        body,
    };
    {
        let mut ledger = ledger.lock().unwrap();
        assert!(ledger.len() < 64, "fixture request ledger exceeded");
        ledger.push(request.clone());
    }
    wake.notify_one();
    let mut reply = reply(request).await;
    let mut response = format!(
        "HTTP/1.1 {}\r\nConnection: close\r\nContent-Type: {}\r\n",
        reply.status, reply.content_type,
    )
    .into_bytes();
    if reply.chunked {
        response.extend_from_slice(b"Transfer-Encoding: chunked\r\n");
    } else {
        response.extend_from_slice(format!("Content-Length: {}\r\n", reply.body.len()).as_bytes());
    }
    for (name, value) in reply.headers {
        response.extend_from_slice(name.as_bytes());
        response.extend_from_slice(b": ");
        response.extend_from_slice(&value);
        response.extend_from_slice(b"\r\n");
    }
    response.extend_from_slice(b"\r\n");
    let mut socket = reader.into_inner();
    socket.write_all(&response).await?;
    socket.flush().await?;
    if let Some(release) = &mut reply.hold {
        let _ = tokio::time::timeout(HOLD, release.wait_for(|released| *released)).await;
    }
    if reply.chunked {
        for chunk in reply.body.chunks(8192) {
            socket
                .write_all(format!("{:x}\r\n", chunk.len()).as_bytes())
                .await?;
            socket.write_all(chunk).await?;
            socket.write_all(b"\r\n").await?;
        }
        socket.write_all(b"0\r\n\r\n").await?;
    } else {
        socket.write_all(&reply.body).await?;
    }
    socket.shutdown().await
}
