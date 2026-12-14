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
    ClientJsonRpcMessage, ClientNotification, ClientRequest, InitializedNotification, RequestId,
    ServerJsonRpcMessage,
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

use super::mcp_cancel::McpCancel;
use super::mcp_runner::{project, Call, MESSAGE_MAX};
use crate::model::McpLaunch;
use crate::ports::{McpFailure, McpGrant, McpResult};

const DIAGNOSTICS_MAX: usize = 65_536;
// rmcp 3.13.0 does not drain its handler receiver in WorkerTransport::close.
// Upstream of that receiver we admit at most one initialize reply, one tool
// reply (direct OR SSE), and allow room for the worker's stream-ended error
// for the single pending tool ID. Discovery, recovery and control POSTs are
// disabled; initialized is a notification and cannot forward a reply.
const WORKER_CHANNEL_CAPACITY: usize = 4;
type Headers = HashMap<HeaderName, HeaderValue>;
type HttpResult<T> = Result<T, StreamableHttpError<reqwest::Error>>;

pub(super) fn bearer(name: Option<&str>) -> Result<String, McpFailure> {
    let name = name.ok_or(McpFailure::AuthRequired)?;
    let value = std::env::var(name).map_err(|_| McpFailure::AuthRequired)?;
    if value.is_empty() || HeaderValue::from_str(&format!("Bearer {value}")).is_err() {
        return Err(McpFailure::AuthRequired);
    }
    Ok(value)
}

#[derive(Clone)]
struct Exchange {
    client: Client,
    uri: Arc<str>,
    name: Option<String>,
    credential: String,
    tool: String,
    grant: McpGrant,
    cancel: [McpCancel; 3],
    deadline: Instant,
    stop_io: McpCancel,
    decision: Arc<Decision>,
    _live: Arc<watch::Sender<()>>,
}

#[derive(Default)]
struct State {
    posts: u8,
    init_id: Option<RequestId>,
    init_replied: bool,
    tool_id: Option<RequestId>,
    mode: Option<PostMode>,
    get_started: bool,
    get_ended: bool,
    tool_replied: bool,
    failure: Option<McpFailure>,
    settled: Option<bool>,
    delete_started: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PostMode {
    Direct,
    Associated,
    Accepted,
    Failed,
}

struct Decision {
    state: Mutex<State>,
    changed: watch::Sender<()>,
    #[cfg(feature = "test-support")]
    probe: Option<Arc<ExchangeProbe>>,
}

impl Decision {
    fn fail(&self, state: &mut State, error: McpFailure) {
        if state.settled.is_none() && state.failure.is_none() {
            state.failure = Some(error);
            self.changed.send_replace(());
        }
    }

    fn check_get(&self, state: &mut State) {
        if state.mode == Some(PostMode::Accepted) && state.get_ended && !state.tool_replied {
            self.fail(state, McpFailure::Failed);
        }
    }

    fn end_stream(&self, origin: Origin) {
        let mut state = self.state.lock().unwrap();
        if origin == Origin::Get {
            state.get_ended = true;
            self.check_get(&mut state);
        } else if origin == Origin::Associated && !state.tool_replied {
            self.fail(&mut state, McpFailure::Failed);
        }
    }

    async fn failure(&self) -> McpFailure {
        let mut changed = self.changed.subscribe();
        loop {
            if let Some(error) = self.state.lock().unwrap().failure {
                return error;
            }
            let _ = changed.changed().await;
        }
    }

    fn resolve(
        &self,
        call: &Call,
        candidate: Result<McpResult, McpFailure>,
    ) -> Result<McpResult, McpFailure> {
        let mut state = self.state.lock().unwrap();
        // This is also the service-completion path. A ready service future
        // cannot mask a typed refusal recorded after failure() was polled.
        let refusal = call
            .execution
            .approved
            .grant()
            .try_admit_start(|| {
                let refusal = call.check().err().or(state.failure);
                state.settled = Some(refusal.is_none() && candidate.is_ok());
                refusal
            })
            .unwrap_or_else(|| {
                state.settled = Some(false);
                Some(McpFailure::NotApproved)
            });
        refusal.map_or(candidate, Err)
    }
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
                let mut state = self.decision.state.lock().unwrap();
                self.decision.fail(&mut state, McpFailure::AuthRequired);
                return false;
            }
        }
        let mut state = self.decision.state.lock().unwrap();
        self.grant.try_admit_start(|| {
            Instant::now() < self.deadline
                && !self.cancel.iter().any(McpCancel::is_cancelled)
                && transition(&mut state)
        }) == Some(true)
    }

    fn bounded_replies(&self, stream: BoxedSseResponse, origin: Origin) -> BoxedSseResponse {
        let exchange = self.clone();
        Box::pin(futures::stream::unfold(
            Some((stream, exchange, origin)),
            |pending| async move {
                let (mut stream, exchange, origin) = pending?;
                loop {
                    tokio::task::consume_budget().await;
                    let item = tokio::select! {
                        biased;
                        _ = exchange.stop_io.cancelled() => return None,
                        item = stream.next() => item,
                    };
                    let event = match item {
                        Some(Ok(event)) => event,
                        Some(Err(error)) => {
                            exchange.decision.end_stream(origin);
                            return Some((Err(error), None));
                        }
                        None => {
                            exchange.decision.end_stream(origin);
                            return None;
                        }
                    };
                    // Match the pinned SSE worker: these cannot carry JSON-RPC replies.
                    if !matches!(event.event.as_deref(), None | Some("") | Some("message")) {
                        continue;
                    }
                    let Some(message) = event
                        .data
                        .as_deref()
                        .and_then(|data| serde_json::from_str::<ServerJsonRpcMessage>(data).ok())
                    else {
                        continue;
                    };
                    match exchange.admit_reply(origin, &message).await {
                        ReplyAdmission::Forward => return Some((Ok(event), None)),
                        ReplyAdmission::Ignore => {}
                        ReplyAdmission::Close => return None,
                    }
                }
            },
        ))
    }

    async fn admit_reply(&self, origin: Origin, message: &ServerJsonRpcMessage) -> ReplyAdmission {
        let mut changed = self.decision.changed.subscribe();
        loop {
            {
                let mut state = self.decision.state.lock().unwrap();
                if state.settled.is_some() {
                    return ReplyAdmission::Close;
                }
                let id = if origin == Origin::Init {
                    &state.init_id
                } else {
                    &state.tool_id
                };
                if !id.as_ref().is_some_and(|id| is_reply(message, id)) {
                    return ReplyAdmission::Ignore;
                }
                if origin == Origin::Get {
                    #[cfg(feature = "test-support")]
                    if let Some(probe) = &self.decision.probe {
                        probe.get_candidate.send_replace(true);
                    }
                    if state.mode.is_some_and(|mode| mode != PostMode::Accepted) {
                        return ReplyAdmission::Close;
                    }
                }
                if origin != Origin::Get || state.mode.is_some() {
                    let replied = if origin == Origin::Init {
                        &mut state.init_replied
                    } else {
                        &mut state.tool_replied
                    };
                    if *replied {
                        return ReplyAdmission::Close;
                    }
                    *replied = true;
                    return ReplyAdmission::Forward;
                }
            }
            // Do not release a common GET reply into rmcp's shared queue until
            // the tool POST has assigned reply ownership.
            tokio::select! {
                _ = self.stop_io.cancelled() => return ReplyAdmission::Close,
                _ = changed.changed() => {}
            }
        }
    }
}

enum ReplyAdmission {
    Forward,
    Ignore,
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Init,
    Associated,
    Get,
}

fn is_reply(message: &ServerJsonRpcMessage, id: &RequestId) -> bool {
    let got = match message {
        ServerJsonRpcMessage::Response(reply) => Some(&reply.id),
        ServerJsonRpcMessage::Error(reply) => reply.id.as_ref(),
        _ => None,
    };
    got.is_some_and(|got| {
        got == id
            || matches!((id, got),
                (RequestId::Number(expected), RequestId::String(value))
                    if value.parse::<i64>().ok() == Some(*expected)
            )
    })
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
        let mut origin = None;
        if !self.admit(&uri, |state| {
            if state.settled.is_some() || self.stop_io.is_cancelled() {
                return false;
            }
            match (&message, state.posts) {
                (ClientJsonRpcMessage::Request(request), 0)
                    if matches!(request.request, ClientRequest::InitializeRequest(_)) =>
                {
                    state.init_id = Some(request.id.clone());
                    origin = Some(Origin::Init);
                }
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
                    origin = Some(Origin::Associated);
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
                uri, message, session, Some(self.credential.clone()), headers, limits(bounds.max_sse_event_size),
            ) => result,
        };
        if origin == Some(Origin::Associated) {
            let mut state = self.decision.state.lock().unwrap();
            state.mode = Some(match &result {
                Ok(StreamableHttpPostResponse::Accepted) => PostMode::Accepted,
                Ok(StreamableHttpPostResponse::Json(..)) => PostMode::Direct,
                Ok(StreamableHttpPostResponse::Sse(..)) => PostMode::Associated,
                _ => PostMode::Failed,
            });
            self.decision.check_get(&mut state);
            self.decision.changed.send_replace(());
        }
        match (result?, origin) {
            (StreamableHttpPostResponse::Json(..), None) => {
                Ok(StreamableHttpPostResponse::Accepted)
            }
            (StreamableHttpPostResponse::Json(reply, session), Some(origin)) => {
                match self.admit_reply(origin, &reply).await {
                    ReplyAdmission::Forward => Ok(StreamableHttpPostResponse::Json(reply, session)),
                    _ => closed(),
                }
            }
            (StreamableHttpPostResponse::Sse(stream, session), Some(origin)) => Ok(
                StreamableHttpPostResponse::Sse(self.bounded_replies(stream, origin), session),
            ),
            (StreamableHttpPostResponse::Accepted, _) => Ok(StreamableHttpPostResponse::Accepted),
            _ => closed(),
        }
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
                || state.settled.is_some()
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
                uri, session, None, Some(self.credential.clone()), headers, sse.min(MESSAGE_MAX),
            ) => result,
        };
        match result {
            Ok(stream) => Ok(self.bounded_replies(stream, Origin::Get)),
            Err(error) => {
                self.decision.end_stream(Origin::Get);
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
            if state.settled != Some(true) || state.delete_started {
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
            result = self.client.delete_session(uri, session, Some(self.credential.clone()), headers) => result,
        }
    }
}

pub(super) async fn execute(
    call: Call,
    #[cfg(feature = "test-support")] fixture: Option<HttpsFixture>,
) -> Result<McpResult, McpFailure> {
    let params = call.params();
    let approved = &call.execution.approved;
    let McpLaunch::Http { url, bearer_env } = &approved.server().launch else {
        return Err(McpFailure::Failed);
    };
    #[cfg(feature = "test-support")]
    let fixture = fixture.filter(|fixture| fixture.uri.as_ref() == url);
    let uri = reqwest::Url::parse(url).map_err(|_| McpFailure::Failed)?;
    let host = uri.host_str().ok_or(McpFailure::Failed)?.to_owned();
    let credential = bearer(bearer_env.as_deref())?;
    let decision = Arc::new(Decision {
        state: Mutex::new(State::default()),
        changed: watch::Sender::new(()),
        #[cfg(feature = "test-support")]
        probe: fixture
            .as_ref()
            .and_then(|fixture| fixture.exchange.clone()),
    });
    let report = Arc::clone(&decision);
    let retry = reqwest::retry::for_host(host)
        .no_budget()
        .max_retries_per_request(1)
        .classify_fn(move |exchange| {
            if matches!(*exchange.method(), Method::POST | Method::GET) {
                let error = match exchange.status() {
                    Some(StatusCode::UNAUTHORIZED) => Some(McpFailure::AuthRequired),
                    Some(StatusCode::FORBIDDEN) => Some(McpFailure::Failed),
                    _ => None,
                };
                if let Some(error) = error {
                    let mut state = report.state.lock().unwrap();
                    report.fail(&mut state, error);
                    #[cfg(feature = "test-support")]
                    if let Some(probe) = &report.probe {
                        probe.headers.send_replace(true);
                    }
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
    let builder = if let Some(fixture) = fixture.as_ref() {
        builder.tls_certs_only([fixture.ca.clone()])
    } else {
        builder
    };
    let client = builder.build().map_err(|_| McpFailure::Failed)?;
    let (stop, stop_io) = McpCancel::channel();
    let (live, delegates) = watch::channel(());
    let exchange = Exchange {
        client,
        uri: Arc::from(url.as_str()),
        name: bearer_env.clone(),
        credential,
        tool: approved.tool().tool().to_owned(),
        grant: approved.grant().clone(),
        cancel: [
            call.cancel.clone(),
            call.stop.clone(),
            call.abandoned.clone(),
        ],
        deadline: call.deadline,
        stop_io: stop_io.clone(),
        decision: Arc::clone(&decision),
        _live: Arc::new(live),
    };
    let mut config = StreamableHttpClientTransportConfig::with_uri(Arc::clone(&exchange.uri))
        .max_concurrent_requests(1);
    config.retry_config = Arc::new(NeverRetry::default());
    config.reinit_on_expired_session = false;
    config.allow_stateless = true;
    config.channel_buffer_capacity = WORKER_CHANNEL_CAPACITY;
    config.max_sse_event_size = MESSAGE_MAX;
    config.max_json_response_size = MESSAGE_MAX;
    config.max_error_response_size = DIAGNOSTICS_MAX;

    approved
        .grant()
        .try_admit_start(|| call.check())
        .ok_or(McpFailure::NotApproved)??;
    let transport = StreamableHttpClientTransport::with_client(exchange, config);
    let (to_worker, requests) = mpsc::channel(2);
    let (to_service, responses) = mpsc::channel(1);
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
        #[cfg(feature = "test-support")]
        Arc::clone(&decision),
    ));

    let mut service = None;
    let candidate = tokio::select! {
        biased;
        why = call.interrupted() => Err(why),
        why = decision.failure() => Err(why),
        result = async {
            let running = serve_client_with_ct((), Proxy {
                to_worker, responses,
                #[cfg(feature = "test-support")]
                delivery_pause: decision.probe.as_ref().map(|probe| probe.delivery.clone()),
                #[cfg(feature = "test-support")]
                init_delivered: false,
            }, Default::default())
                .await.map_err(|_| McpFailure::Failed)?;
            let peer = running.peer().clone();
            service = Some(running);
            project(peer.call_tool(params).await.map_err(|_| McpFailure::Failed)?)
        } => result,
    };
    #[cfg(feature = "test-support")]
    if let Some(probe) = &decision.probe {
        probe.resolution.reach().await;
    }
    let result = decision.resolve(&call, candidate);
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
    #[cfg(feature = "test-support")]
    delivery_pause: Option<watch::Receiver<()>>,
    #[cfg(feature = "test-support")]
    init_delivered: bool,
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
            let allowed = match &message {
                ClientJsonRpcMessage::Request(request) => matches!(
                    request.request,
                    ClientRequest::InitializeRequest(_) | ClientRequest::CallToolRequest(_)
                ),
                ClientJsonRpcMessage::Notification(note) => matches!(
                    note.notification,
                    ClientNotification::InitializedNotification(_)
                ),
                _ => false,
            };
            if !allowed {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let (sent, reply) = oneshot::channel();
            to_worker
                .send((message, sent))
                .await
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
            reply.await.map_err(|_| io::ErrorKind::BrokenPipe)?
        }
    }

    async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
        #[cfg(feature = "test-support")]
        if self.init_delivered {
            if let Some(pause) = self.delivery_pause.as_mut() {
                let _ = pause.changed().await;
            }
            self.delivery_pause = None;
        }
        let reply = self.responses.recv().await?;
        #[cfg(feature = "test-support")]
        {
            self.init_delivered = true;
        }
        Some(reply)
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
    #[cfg(feature = "test-support")] decision: Arc<Decision>,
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
                    #[cfg(feature = "test-support")]
                    let tool_reply = decision.probe.is_some()
                        && decision.state.lock().unwrap().tool_id.as_ref().is_some_and(|id| is_reply(&response, id));
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        r = responses.send(response) => if r.is_err() { break; },
                    }
                    #[cfg(feature = "test-support")]
                    if tool_reply && responses.capacity() == 0 {
                        if let Some(probe) = &decision.probe {
                            probe.buffered.send_replace(true);
                        }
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
    // The pin's two startup receives also await their channel without selecting
    // on close. Wake either receive with a local notification: stop is already
    // set, so the delegate refuses it before any HTTP dispatch. The send future
    // is owned and does not borrow worker while close joins it.
    let wake = worker.send(ClientJsonRpcMessage::notification(
        ClientNotification::InitializedNotification(InitializedNotification::default()),
    ));
    let _ = tokio::join!(worker.close(), wake);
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
    exchange: Option<Arc<ExchangeProbe>>,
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
            exchange: None,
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

    pub fn observe_exchange(&mut self) -> HttpsExchangeObservation {
        let (delivery_release, delivery) = watch::channel(());
        let (resolution, resolving) = Barrier::pair();
        let (buffered, proxy_full) = watch::channel(false);
        let (get_candidate, matching_get) = watch::channel(false);
        let (headers, refused_headers) = watch::channel(false);
        self.exchange = Some(Arc::new(ExchangeProbe {
            delivery,
            resolution,
            buffered,
            get_candidate,
            headers,
        }));
        HttpsExchangeObservation {
            delivery_release: Some(delivery_release),
            resolving,
            proxy_full,
            matching_get,
            refused_headers,
        }
    }
}

#[cfg(feature = "test-support")]
pub struct HttpsExchangeObservation {
    delivery_release: Option<watch::Sender<()>>,
    pub resolving: HttpsCheckpoint,
    pub proxy_full: watch::Receiver<bool>,
    pub matching_get: watch::Receiver<bool>,
    pub refused_headers: watch::Receiver<bool>,
}

#[cfg(feature = "test-support")]
impl HttpsExchangeObservation {
    pub fn allow_delivery(&mut self) {
        self.delivery_release.take();
    }
}

#[cfg(feature = "test-support")]
struct ExchangeProbe {
    delivery: watch::Receiver<()>,
    resolution: Barrier,
    buffered: watch::Sender<bool>,
    get_candidate: watch::Sender<bool>,
    headers: watch::Sender<bool>,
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
