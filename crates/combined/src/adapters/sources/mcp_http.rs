//! A one-shot, bounded Streamable HTTP client. The supervisor, not the rmcp service,
//! owns and joins the worker, including when the initialize future is cancelled.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use futures::StreamExt;
use reqwest::header::{HeaderName, HeaderValue};
use reqwest::{Client, Method, StatusCode};
use rmcp::model::{
    ClientJsonRpcMessage, ClientNotification, ClientRequest, RequestId, ServerJsonRpcMessage,
};
use rmcp::service::serve_client_with_ct;
use rmcp::transport::common::client_side_sse::{BoxedSseResponse, NeverRetry};
use rmcp::transport::streamable_http_client::{
    StreamableHttpClient, StreamableHttpClientTransportConfig, StreamableHttpError,
    StreamableHttpPostResponse, StreamableHttpResponseLimits,
};
use rmcp::transport::{StreamableHttpClientTransport, Transport};
use rmcp::RoleClient;
use tokio::sync::{mpsc, oneshot, watch};

use super::mcp_runner::{project, Call, MESSAGE_MAX};
use crate::model::McpLaunch;
use crate::ports::{McpCancel, McpFailure, McpGrant, McpResult};

const DIAGNOSTICS_MAX: usize = 65_536;
type Headers = HashMap<HeaderName, HeaderValue>;
type HttpResult<T> = Result<T, StreamableHttpError<reqwest::Error>>;

pub(super) fn bearer(name: Option<&str>) -> Result<Option<String>, McpFailure> {
    let Some(name) = name else { return Ok(None) };
    let value = std::env::var(name).map_err(|_| McpFailure::AuthRequired)?;
    if value.is_empty() || HeaderValue::from_str(&format!("Bearer {value}")).is_err() {
        return Err(McpFailure::AuthRequired);
    }
    Ok(Some(value))
}

#[derive(Clone)]
struct Exchange {
    client: Client,
    uri: Arc<str>,
    name: Option<String>,
    credential: Option<String>,
    tool: String,
    grant: McpGrant,
    cancel: [McpCancel; 3],
    deadline: Instant,
    stop_io: McpCancel,
    failure: watch::Sender<Option<McpFailure>>,
    state: Arc<Mutex<State>>,
    _live: Arc<watch::Sender<()>>,
}

#[derive(Default)]
struct State {
    posts: u8,
    tool_id: Option<RequestId>,
    mode: Option<PostMode>,
    get_started: bool,
    get_ended: bool,
    get_replied: bool,
    normal_close: bool,
    delete_started: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PostMode {
    Direct,
    Associated,
    Accepted,
}

fn signal(tx: &watch::Sender<Option<McpFailure>>, error: McpFailure) {
    tx.send_if_modified(|current| {
        if current.is_some() {
            false
        } else {
            *current = Some(error);
            true
        }
    });
}

fn closed<T>() -> HttpResult<T> {
    Err(StreamableHttpError::TransportChannelClosed)
}

fn limits(sse: usize) -> StreamableHttpResponseLimits {
    let mut limits = StreamableHttpResponseLimits::default();
    limits.max_sse_event_size = sse.min(MESSAGE_MAX);
    limits.max_json_response_size = MESSAGE_MAX;
    limits.max_error_response_size = DIAGNOSTICS_MAX;
    limits
}

impl Exchange {
    fn admit(&self, uri: &str, transition: impl FnOnce(&mut State) -> bool) -> bool {
        if self.uri.as_ref() != uri {
            return false;
        }
        match bearer(self.name.as_deref()) {
            Ok(current) if current == self.credential => {}
            _ => {
                signal(&self.failure, McpFailure::AuthRequired);
                return false;
            }
        }
        let mut state = self.state.lock().unwrap();
        self.grant.try_admit_start(|| {
            Instant::now() < self.deadline
                && !self.cancel.iter().any(McpCancel::is_cancelled)
                && transition(&mut state)
        }) == Some(true)
    }

    fn get_ended(&self, state: &mut State) {
        state.get_ended = true;
        self.check_get(state);
    }

    fn check_get(&self, state: &State) {
        if state.mode == Some(PostMode::Accepted) && state.get_ended && !state.get_replied {
            signal(&self.failure, McpFailure::Failed);
        }
    }

    fn watch_sse(&self, stream: BoxedSseResponse, origin: Origin) -> BoxedSseResponse {
        let exchange = self.clone();
        Box::pin(futures::stream::unfold(
            (stream, exchange, origin, false),
            |(mut stream, exchange, origin, mut matched)| async move {
                let item = tokio::select! {
                    biased;
                    _ = exchange.stop_io.cancelled() => return None,
                    item = stream.next() => item,
                };
                {
                    let mut state = exchange.state.lock().unwrap();
                    match &item {
                        Some(Ok(event)) => {
                            if let Some(message) = event.data.as_deref().and_then(|text| {
                                serde_json::from_str::<ServerJsonRpcMessage>(text).ok()
                            }) {
                                matched |= state
                                    .tool_id
                                    .as_ref()
                                    .is_some_and(|id| is_reply(&message, id));
                                if origin == Origin::Get && matched {
                                    state.get_replied = true;
                                }
                            }
                        }
                        Some(Err(_)) | None => {
                            if origin == Origin::Get {
                                exchange.get_ended(&mut state);
                            } else if origin == Origin::Associated && !matched {
                                signal(&exchange.failure, McpFailure::Failed);
                            }
                        }
                    }
                }
                item.map(|item| (item, (stream, exchange, origin, matched)))
            },
        ))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Init,
    Associated,
    Get,
}

fn is_reply(message: &ServerJsonRpcMessage, id: &RequestId) -> bool {
    match message {
        ServerJsonRpcMessage::Response(reply) => &reply.id == id,
        ServerJsonRpcMessage::Error(reply) => reply.id.as_ref() == Some(id),
        _ => false,
    }
}

impl StreamableHttpClient for Exchange {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        auth: Option<String>,
        headers: Headers,
    ) -> HttpResult<StreamableHttpPostResponse> {
        self.post_message_with_response_limits(
            uri,
            message,
            session,
            auth,
            headers,
            limits(MESSAGE_MAX),
        )
        .await
    }

    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        auth: Option<String>,
        headers: Headers,
        sse: usize,
    ) -> HttpResult<StreamableHttpPostResponse> {
        self.post_message_with_response_limits(uri, message, session, auth, headers, limits(sse))
            .await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        _auth: Option<String>,
        headers: Headers,
        bounds: StreamableHttpResponseLimits,
    ) -> HttpResult<StreamableHttpPostResponse> {
        let mut tool = false;
        if !self.admit(&uri, |state| {
            if state.normal_close || self.stop_io.is_cancelled() {
                return false;
            }
            match (&message, state.posts) {
                (ClientJsonRpcMessage::Request(request), 0)
                    if matches!(request.request, ClientRequest::InitializeRequest(_)) => {}
                (ClientJsonRpcMessage::Notification(note), 1)
                    if matches!(
                        note.notification,
                        ClientNotification::InitializedNotification(_)
                    ) => {}
                (ClientJsonRpcMessage::Request(request), 2) => {
                    let ClientRequest::CallToolRequest(request_tool) = &request.request else {
                        return false;
                    };
                    if request_tool.params.name != self.tool {
                        return false;
                    }
                    state.tool_id = Some(request.id.clone());
                    // A stateless peer cannot send the reply on an initial session GET.
                    state.get_ended |= session.is_none();
                    tool = true;
                }
                _ => return false,
            }
            state.posts += 1;
            true
        }) {
            return closed();
        }
        let result = tokio::select! {
            biased;
            _ = self.stop_io.cancelled() => return closed(),
            result = self.client.post_message_with_response_limits(
                uri, message, session, self.credential.clone(), headers, limits(bounds.max_sse_event_size),
            ) => result,
        };
        if tool {
            let mut state = self.state.lock().unwrap();
            state.mode = match &result {
                Ok(StreamableHttpPostResponse::Accepted) => Some(PostMode::Accepted),
                Ok(StreamableHttpPostResponse::Json(reply, _)) => {
                    if state
                        .tool_id
                        .as_ref()
                        .is_some_and(|id| !is_reply(reply, id))
                    {
                        signal(&self.failure, McpFailure::Failed);
                    }
                    Some(PostMode::Direct)
                }
                Ok(StreamableHttpPostResponse::Sse(..)) => Some(PostMode::Associated),
                _ => None,
            };
            self.check_get(&state);
        }
        if result.is_err() {
            signal(&self.failure, McpFailure::Failed);
        }
        result.map(|reply| match reply {
            StreamableHttpPostResponse::Sse(stream, session) => {
                let origin = if tool {
                    Origin::Associated
                } else {
                    Origin::Init
                };
                StreamableHttpPostResponse::Sse(self.watch_sse(stream, origin), session)
            }
            reply => reply,
        })
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        auth: Option<String>,
        headers: Headers,
    ) -> HttpResult<BoxedSseResponse> {
        self.get_stream_with_max_sse_event_size(uri, session, last, auth, headers, MESSAGE_MAX)
            .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        _auth: Option<String>,
        headers: Headers,
        sse: usize,
    ) -> HttpResult<BoxedSseResponse> {
        if !self.admit(&uri, |state| {
            if state.get_started
                || state.normal_close
                || self.stop_io.is_cancelled()
                || session.is_none()
                || last.is_some()
                || state.posts < 2
            {
                return false;
            }
            state.get_started = true;
            true
        }) {
            return closed();
        }
        let result = tokio::select! {
            biased;
            _ = self.stop_io.cancelled() => return closed(),
            result = self.client.get_stream_with_max_sse_event_size(
                uri, session, None, self.credential.clone(), headers, sse.min(MESSAGE_MAX),
            ) => result,
        };
        match result {
            Ok(stream) => Ok(self.watch_sse(stream, Origin::Get)),
            Err(error) => {
                self.get_ended(&mut self.state.lock().unwrap());
                Err(error)
            }
        }
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        _auth: Option<String>,
        headers: Headers,
    ) -> HttpResult<()> {
        if !self.admit(&uri, |state| {
            if !state.normal_close || state.delete_started {
                return false;
            }
            state.delete_started = true;
            true
        }) {
            return Ok(());
        }
        tokio::select! {
            biased;
            _ = self.grant.revoked() => Ok(()),
            _ = self.cancel[0].cancelled() => Ok(()),
            _ = self.cancel[1].cancelled() => Ok(()),
            _ = self.cancel[2].cancelled() => Ok(()),
            _ = tokio::time::sleep_until(self.deadline.into()) => Ok(()),
            result = self.client.delete_session(uri, session, self.credential.clone(), headers) => result,
        }
    }
}

pub(super) async fn execute(
    mut call: Call,
    #[cfg(feature = "test-support")] fixture: Option<HttpsFixture>,
) -> Result<McpResult, McpFailure> {
    let params = call.params();
    let approved = &call.execution.approved;
    let McpLaunch::Http { url, bearer_env } = &approved.server().launch else {
        return Err(McpFailure::Failed);
    };
    let uri = reqwest::Url::parse(url).map_err(|_| McpFailure::Failed)?;
    let host = uri.host_str().ok_or(McpFailure::Failed)?.to_owned();
    let credential = bearer(bearer_env.as_deref())?;
    let (failure, mut observed) = watch::channel(None);
    let report = failure.clone();
    let retry = reqwest::retry::for_host(host)
        .no_budget()
        .max_retries_per_request(1)
        .classify_fn(move |exchange| {
            if matches!(*exchange.method(), Method::POST | Method::GET) {
                match exchange.status() {
                    Some(StatusCode::UNAUTHORIZED) => signal(&report, McpFailure::AuthRequired),
                    Some(StatusCode::FORBIDDEN) => signal(&report, McpFailure::Failed),
                    _ => {}
                }
            }
            exchange.success()
        });
    let builder = Client::builder()
        .https_only(true)
        .no_proxy()
        .connection_verbose(false)
        .redirect(reqwest::redirect::Policy::none())
        .retry(retry);
    #[cfg(feature = "test-support")]
    let builder = if let Some(fixture) = fixture
        .as_ref()
        .filter(|fixture| fixture.uri.as_ref() == url)
    {
        builder.tls_certs_only([fixture.ca.clone()])
    } else {
        builder
    };
    let client = builder.build().map_err(|_| McpFailure::Failed)?;
    let (stop, stop_io) = McpCancel::channel();
    let (live, delegates) = watch::channel(());
    let state = Arc::new(Mutex::new(State::default()));
    let exchange = Exchange {
        client,
        uri: Arc::from(url.as_str()),
        name: bearer_env.clone(),
        credential,
        tool: approved.tool().tool().to_owned(),
        grant: approved.grant().clone(),
        cancel: [
            call.execution.cancel.clone(),
            call.stop.clone(),
            call.abandoned.clone(),
        ],
        deadline: call.execution.deadline,
        stop_io: stop_io.clone(),
        failure,
        state: Arc::clone(&state),
        _live: Arc::new(live),
    };
    let mut config = StreamableHttpClientTransportConfig::with_uri(Arc::clone(&exchange.uri))
        .max_concurrent_requests(1);
    config.retry_config = Arc::new(NeverRetry::default());
    config.reinit_on_expired_session = false;
    config.allow_stateless = true;
    config.channel_buffer_capacity = 2;
    config.max_sse_event_size = MESSAGE_MAX;
    config.max_json_response_size = MESSAGE_MAX;
    config.max_error_response_size = DIAGNOSTICS_MAX;

    approved
        .grant()
        .try_admit_start(|| call.check())
        .ok_or(McpFailure::NotApproved)??;
    let transport = StreamableHttpClientTransport::with_client(exchange, config);
    let (to_worker, requests) = mpsc::channel(2);
    let (to_service, responses) = mpsc::channel(2);
    #[cfg(feature = "test-support")]
    let probe = fixture.and_then(|fixture| fixture.probe);
    let owner = tokio::spawn(supervise(
        transport,
        requests,
        to_service,
        stop_io,
        delegates,
        #[cfg(feature = "test-support")]
        probe.clone(),
    ));

    let mut service = None;
    let result = tokio::select! {
        biased;
        why = call.interrupted() => Err(why),
        why = observed.wait_for(Option::is_some) => Err(why.ok().and_then(|why| *why).unwrap_or(McpFailure::Failed)),
        result = async {
            let running = serve_client_with_ct((), Proxy { to_worker, responses }, Default::default())
                .await.map_err(|_| McpFailure::Failed)?;
            let peer = running.peer().clone();
            service = Some(running);
            project(peer.call_tool(params).await.map_err(|_| McpFailure::Failed)?)
        } => call.check().and(result),
    };
    // Only the owner of a successful, still authorized call can opt in to a DELETE.
    state.lock().unwrap().normal_close = result.is_ok();
    stop.cancel();
    let _ = owner.await;
    if let Some(mut service) = service {
        let _ = service.close().await;
    }
    #[cfg(feature = "test-support")]
    if let Some(probe) = probe {
        probe.completed.send_replace(true);
    }
    result
}

struct Proxy {
    to_worker: mpsc::Sender<SendMessage>,
    responses: mpsc::Receiver<ServerJsonRpcMessage>,
}

type SendMessage = (ClientJsonRpcMessage, oneshot::Sender<io::Result<()>>);

impl Transport<RoleClient> for Proxy {
    type Error = io::Error;

    fn send(
        &mut self,
        message: ClientJsonRpcMessage,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        let to_worker = self.to_worker.clone();
        async move {
            let (sent, reply) = oneshot::channel();
            to_worker
                .send((message, sent))
                .await
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
            reply.await.map_err(|_| io::ErrorKind::BrokenPipe)?
        }
    }

    async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
        self.responses.recv().await
    }

    async fn close(&mut self) -> io::Result<()> {
        self.responses.close();
        Ok(())
    }
}

async fn supervise(
    mut worker: StreamableHttpClientTransport<Exchange>,
    mut requests: mpsc::Receiver<SendMessage>,
    responses: mpsc::Sender<ServerJsonRpcMessage>,
    stop: McpCancel,
    mut delegates: watch::Receiver<()>,
    #[cfg(feature = "test-support")] probe: Option<Arc<JoinProbe>>,
) {
    let mut sends = futures::stream::FuturesUnordered::new();
    loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            _ = sends.next(), if !sends.is_empty() => {}
            request = requests.recv(), if sends.len() < 2 => {
                let Some((message, ack)) = request else { break };
                let send = worker.send(message);
                sends.push(async move {
                    let _ = ack.send(send.await.map_err(|_| io::ErrorKind::BrokenPipe.into()));
                });
            }
            response = worker.receive() => {
                let Some(response) = response else { break };
                if matches!(response, ServerJsonRpcMessage::Response(_) | ServerJsonRpcMessage::Error(_)) {
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        r = responses.send(response) => if r.is_err() { break; },
                    }
                }
            }
        }
    }
    drop(sends);
    drop(responses);
    requests.close();
    while requests.try_recv().is_ok() {}
    // A proxy may drop on failed startup before the owner has set close intent.
    stop.cancelled().await;
    #[cfg(feature = "test-support")]
    if let Some(probe) = &probe {
        probe.before_close.reach().await;
    }
    let _ = worker.close().await;
    drop(worker);
    // The pinned worker aborts its SSE tasks instead of joining them. Wait for those
    // tasks to drop the delegate and its credentials as well as for the worker itself.
    let _ = delegates.changed().await;
    #[cfg(feature = "test-support")]
    if let Some(probe) = probe {
        probe.after_join.reach().await;
    }
}

#[cfg(feature = "test-support")]
#[derive(Clone)]
pub struct HttpsFixture {
    uri: Arc<str>,
    ca: reqwest::Certificate,
    probe: Option<Arc<JoinProbe>>,
}

#[cfg(feature = "test-support")]
impl HttpsFixture {
    pub fn accepts(uri: &str) -> bool {
        uri.strip_prefix("https://127.0.0.1:")
            .and_then(|rest| rest.strip_suffix("/mcp"))
            .and_then(|port| port.parse::<u16>().ok())
            .is_some_and(|port| port != 0 && uri == format!("https://127.0.0.1:{port}/mcp"))
    }

    pub fn new(uri: &str, ca_pem: &[u8]) -> Result<Self, McpFailure> {
        if !Self::accepts(uri) {
            return Err(McpFailure::Failed);
        }
        let ca = reqwest::Certificate::from_pem(ca_pem).map_err(|_| McpFailure::Failed)?;
        Ok(Self {
            uri: Arc::from(uri),
            ca,
            probe: None,
        })
    }

    pub fn observe_close(&mut self) -> HttpsCloseObservation {
        let (before_close, before) = Barrier::pair();
        let (after_join, joined) = Barrier::pair();
        let (completed, done) = watch::channel(false);
        self.probe = Some(Arc::new(JoinProbe {
            before_close,
            after_join,
            completed,
        }));
        HttpsCloseObservation {
            before,
            joined,
            done,
        }
    }
}

#[cfg(feature = "test-support")]
pub struct HttpsCloseObservation {
    pub before: HttpsCheckpoint,
    pub joined: HttpsCheckpoint,
    pub done: watch::Receiver<bool>,
}

#[cfg(feature = "test-support")]
pub struct HttpsCheckpoint {
    pub reached: watch::Receiver<bool>,
    release: Option<oneshot::Sender<()>>,
}

#[cfg(feature = "test-support")]
impl HttpsCheckpoint {
    pub fn release(&mut self) {
        self.release.take();
    }
}

#[cfg(feature = "test-support")]
struct JoinProbe {
    before_close: Barrier,
    after_join: Barrier,
    completed: watch::Sender<bool>,
}

#[cfg(feature = "test-support")]
struct Barrier {
    reached: watch::Sender<bool>,
    release: Mutex<Option<oneshot::Receiver<()>>>,
}

#[cfg(feature = "test-support")]
impl Barrier {
    fn pair() -> (Self, HttpsCheckpoint) {
        let (reached, observer) = watch::channel(false);
        let (release, wait) = oneshot::channel();
        (
            Self {
                reached,
                release: Mutex::new(Some(wait)),
            },
            HttpsCheckpoint {
                reached: observer,
                release: Some(release),
            },
        )
    }

    async fn reach(&self) {
        self.reached.send_replace(true);
        let release = self.release.lock().unwrap().take();
        if let Some(wait) = release {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(10), wait).await;
        }
    }
}
