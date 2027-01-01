//! The hosts service: owns one supervisor per host, keeps the registry and publishes a
//! snapshot after every change.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use combine_protocol::{
    Anchor, ClientMessage, ErrorCode, HostId, LayoutSnapshot, PanelResultAppend, PanelThreadAction,
    Panels, PluginOp, Questions, RequestId, SavePanelDraft, SendPanelRequest, SpaceManagementOp,
    SpacePlugins, TermId, ThreadAction, TrackerItem,
};

use super::app_urls::AppUrlTraffic;
use super::attachments::{Attachments, TerminalSink};
use super::config::{same_file, HostConfig, HostsStore, StoreError, Transport};
use super::link::Connector;
use super::local::{LocalSocketConnector, SocketGuardEnv};
use super::model::{
    BackendView, ConfigStatus, ConnectionState, DecimalU64, ExpectedSession, HostView,
    HostsSnapshot, SpaceView,
};
use super::outbound::{
    ManagementReply, ManagementSendError, Outbound, PluginReply, RequestKind, SendError,
};
use super::panels::PanelReply;
use super::registry::HostRegistry;
use super::session::{LayoutSink, LivePhase};
use super::spawn::{SpawnReply, SpawnSink};
use super::ssh::{SshConnector, SYSTEM_SSH};
use super::supervisor::{
    spawn_supervisor, Clock, HostEvents, PhaseFactory, SessionPhase, StopSignal, SupervisorDeps,
    SystemClock,
};
use super::terminal_actions::TerminalActionReply;
use super::this_mac::{self, Entries, ThisMac};
use super::web_pages::PageTraffic;

pub trait SnapshotSink: Send + Sync {
    fn publish(&self, snapshot: &HostsSnapshot);
}

pub trait SpaceManagementSink: Send + Sync {
    fn management_reply(&self, reply: ManagementReply);
}

pub trait PluginManagementSink: Send + Sync {
    fn plugin_reply(&self, reply: PluginReply);
}

pub type ConnectorFor = Box<dyn Fn(&HostConfig) -> Arc<dyn Connector> + Send + Sync>;

pub struct ServiceDeps {
    pub connector_for: ConnectorFor,
    pub clock: Arc<dyn Clock>,
    pub phase: PhaseFactory,
    pub outbound: Arc<Outbound>,
    pub layout_sink: Arc<dyn LayoutSink>,
    pub spawn_sink: Arc<dyn SpawnSink>,
    pub attachments: Arc<Attachments>,
    /// The home folder, to tell which host is this Mac. None where no host can be one.
    pub home: Option<PathBuf>,
}

impl ServiceDeps {
    /// The real thing: system `ssh`, the guarded local socket, the system clock and the live
    /// session phase, with layout traffic going to `layout_sink`, spawn replies to `spawn_sink`
    /// and terminal traffic to `terminal_sink`.
    pub fn system(
        layout_sink: Arc<dyn LayoutSink>,
        spawn_sink: Arc<dyn SpawnSink>,
        terminal_sink: Arc<dyn TerminalSink>,
    ) -> Self {
        let outbound = Arc::new(Outbound::default());
        let attachments = Arc::new(Attachments::new(terminal_sink));
        let live = Arc::clone(&outbound);
        let routed = Arc::clone(&attachments);
        ServiceDeps {
            connector_for: Box::new(|host| match &host.transport {
                Transport::Ssh {
                    destination,
                    combined_path,
                } => Arc::new(SshConnector::new(
                    SYSTEM_SSH,
                    destination.as_str(),
                    combined_path.as_str(),
                )),
                Transport::Local { socket } => Arc::new(LocalSocketConnector::new(
                    socket.clone(),
                    SocketGuardEnv::from_process(),
                )),
            }),
            clock: Arc::new(SystemClock),
            phase: Arc::new(move || {
                Box::new(LivePhase::new(Arc::clone(&live), Arc::clone(&routed)))
                    as Box<dyn SessionPhase>
            }),
            outbound,
            layout_sink,
            spawn_sink,
            attachments,
            home: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryError {
    UnknownHost(String),
}

impl fmt::Display for RetryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RetryError::UnknownHost(name) => write!(f, "no host named \"{name}\" in hosts.json"),
        }
    }
}

impl std::error::Error for RetryError {}

/// Why a send bound to a session wasn't queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionSendError {
    /// The host's connection or backend instance isn't the one the request was made for, or its
    /// list isn't a live one of this connection yet.
    SessionChanged,
    Send(SendError),
}

impl fmt::Display for SessionSendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionSendError::SessionChanged => f.write_str(
                "the host's connection changed since the terminal was listed; nothing was sent",
            ),
            SessionSendError::Send(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SessionSendError {}

/// Queues a request on the host's session only while that session is the one `expected` names.
///
/// The registry stays locked while the request is queued. A session's outbound slot is registered
/// before its host is published connected and is gone before the host is published dropped, both
/// from the host's one supervisor thread; so while the registry shows connection `n`, the slot is
/// that connection's or there is none, and the request can't reach a later session.
fn send_in_session(
    registry: &Mutex<HostRegistry>,
    outbound: &Outbound,
    host_id: &HostId,
    expected: &ExpectedSession,
    kind: RequestKind,
    build: impl FnOnce(RequestId) -> ClientMessage,
) -> Result<RequestId, SessionSendError> {
    let registry = registry.lock().unwrap_or_else(PoisonError::into_inner);
    if !registry.is_current_session(host_id, expected) {
        return Err(SessionSendError::SessionChanged);
    }
    outbound
        .send(host_id, kind, build)
        .map_err(SessionSendError::Send)
}

struct Inner {
    registry: Mutex<HostRegistry>,
    sink: Arc<dyn SnapshotSink>,
    store: Arc<HostsStore>,
    /// In the rail's order, without those that were taken out. Locked after the registry, never
    /// before it.
    hosts: Mutex<Vec<HostConfig>>,
    deps: ServiceDeps,
    management_sink: Option<Arc<dyn SpaceManagementSink>>,
    plugin_sink: Option<Arc<dyn PluginManagementSink>>,
}

impl Inner {
    fn registry(&self) -> MutexGuard<'_, HostRegistry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hosts(&self) -> MutexGuard<'_, Vec<HostConfig>> {
        self.hosts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the host of that name is this Mac, by what is installed here now.
    fn is_this_mac(&self, name: &str) -> bool {
        let Some(home) = &self.deps.home else {
            return false;
        };
        let id = (self.registry().host(name)).and_then(|host| host.host_id.clone());
        let host = self.hosts().iter().find(|host| host.name == name).cloned();
        host.is_some_and(|host| this_mac::is_own(home, &host, id.as_ref()))
    }

    /// Mutates the registry and publishes the result while still holding the lock, so
    /// snapshots reach the sink in revision order.
    fn mutate(&self, change: impl FnOnce(&mut HostRegistry)) {
        let mut registry = self.registry();
        change(&mut registry);
        self.sink.publish(&registry.snapshot());
    }
}

impl HostEvents for Inner {
    fn connection(&self, name: &str, state: ConnectionState) {
        let this_mac = self.is_this_mac(name);
        self.mutate(|r| {
            r.set_this_mac(name, this_mac);
            r.set_connection(name, state);
        });
    }

    fn host_id(&self, name: &str, host_id: &HostId) {
        self.mutate(|r| r.set_host_id(name, host_id));
    }

    fn spaces(&self, host_id: &HostId, spaces: Vec<SpaceView>, backend: BackendView) {
        self.mutate(|r| r.replace_spaces(host_id, spaces, backend));
    }

    /// Publishes only a change: most hosts have no items, and say so at each connect.
    fn tracker(&self, host_id: &HostId, items: Option<Vec<TrackerItem>>) {
        let mut registry = self.registry();
        if registry.replace_tracker(host_id, items) {
            self.sink.publish(&registry.snapshot());
        }
    }

    fn questions(&self, host_id: &HostId, questions: Questions) {
        let mut registry = self.registry();
        if registry.replace_questions(host_id, questions) {
            self.sink.publish(&registry.snapshot());
        }
    }

    fn layout(&self, host_id: &HostId, request: Option<RequestId>, snapshot: LayoutSnapshot) {
        self.deps.layout_sink.layout(host_id, request, snapshot);
    }

    fn layout_error(&self, host_id: &HostId, request: RequestId, code: ErrorCode, message: String) {
        self.deps
            .layout_sink
            .layout_error(host_id, request, code, message);
    }

    fn layout_disconnected(&self, host_id: &HostId) {
        self.deps.layout_sink.layout_disconnected(host_id);
    }

    fn spawn_reply(&self, host_id: &HostId, reply: SpawnReply) {
        self.deps.spawn_sink.spawn_reply(host_id, reply);
    }

    fn panels(&self, host_id: &HostId, panels: Panels) {
        self.deps.layout_sink.panels(host_id, panels);
    }

    fn session_panels(
        &self,
        host_id: &HostId,
        native_session: u64,
        event: super::panels::SessionPanels,
    ) {
        self.deps
            .layout_sink
            .session_panels(host_id, native_session, event);
    }

    fn space_plugins(&self, host_id: &HostId, plugins: SpacePlugins) {
        self.deps.layout_sink.space_plugins(host_id, plugins);
    }

    fn panel_reply(&self, host_id: &HostId, reply: PanelReply) {
        self.deps.layout_sink.panel_reply(host_id, reply);
    }

    fn page_traffic(&self, host_id: &HostId, native_session: u64, traffic: PageTraffic) {
        self.deps
            .layout_sink
            .page_traffic(host_id, native_session, traffic);
    }

    fn app_urls(&self, host_id: &HostId, native_session: u64, traffic: AppUrlTraffic) {
        self.deps
            .layout_sink
            .app_urls(host_id, native_session, traffic);
    }

    fn terminal_action_reply(&self, host_id: &HostId, reply: TerminalActionReply) {
        self.deps.layout_sink.terminal_action_reply(host_id, reply);
    }

    fn panel_result_append(&self, host_id: &HostId, append: &PanelResultAppend) {
        self.deps.layout_sink.panel_result_append(host_id, append);
    }

    fn management_reply(&self, reply: ManagementReply) {
        if let Some(sink) = &self.management_sink {
            sink.management_reply(reply);
        }
    }

    fn plugin_management_reply(&self, reply: PluginReply) {
        if let Some(sink) = &self.plugin_sink {
            sink.plugin_reply(reply);
        }
    }
}

/// A host nothing is known of yet but its entry.
fn new_view(host: &HostConfig) -> HostView {
    HostView {
        name: host.name.clone(),
        host_id: host.host_id.clone(),
        connection: ConnectionState::Connecting,
        this_mac: false,
        combine: None,
        spaces: Vec::new(),
        spaces_live: false,
        connection_number: DecimalU64(0),
        backend: None,
        tracker: Vec::new(),
        tracker_unsent: false,
        questions: Vec::new(),
        questions_total: 0,
    }
}

struct Running {
    name: String,
    stop: StopSignal,
    thread: JoinHandle<()>,
}

/// Stops these supervisors, closing their links, and waits for them to end.
fn end(all: Vec<Running>) {
    for r in &all {
        r.stop.stop();
    }
    for r in all {
        let _ = r.thread.join();
    }
}

fn quitting() -> StoreError {
    StoreError::Io("Combine is quitting".to_string())
}

pub struct HostsService {
    inner: Arc<Inner>,
    /// `None` once stopped: nothing is started after that.
    running: Mutex<Option<Vec<Running>>>,
    /// How many of the next supervisors can't be started.
    #[cfg(test)]
    failing_starts: std::sync::atomic::AtomicUsize,
}

impl HostsService {
    /// Loads `hosts.json` from `data_dir` and starts one supervisor per entry. An invalid file
    /// shows its error, adds no hosts and starts nothing.
    pub fn start(data_dir: &Path, deps: ServiceDeps, sink: Arc<dyn SnapshotSink>) -> HostsService {
        Self::start_with_space_management(data_dir, deps, sink, None)
    }

    pub fn start_with_space_management(
        data_dir: &Path,
        deps: ServiceDeps,
        sink: Arc<dyn SnapshotSink>,
        management_sink: Option<Arc<dyn SpaceManagementSink>>,
    ) -> HostsService {
        Self::start_with_management(data_dir, deps, sink, management_sink, None)
    }

    pub fn start_with_management(
        data_dir: &Path,
        deps: ServiceDeps,
        sink: Arc<dyn SnapshotSink>,
        management_sink: Option<Arc<dyn SpaceManagementSink>>,
        plugin_sink: Option<Arc<dyn PluginManagementSink>>,
    ) -> HostsService {
        let path = data_dir.join("hosts.json");
        let (store, loaded) = HostsStore::load(path.clone());
        let (error, hosts) = match loaded {
            Ok(config) => (None, config.hosts),
            Err(e) => (Some(e.to_string()), Vec::new()),
        };
        let views = hosts.iter().map(new_view).collect();
        let status = ConfigStatus {
            path: path.to_string_lossy().into_owned(),
            error,
        };
        let inner = Arc::new(Inner {
            registry: Mutex::new(HostRegistry::new(status, views)),
            sink,
            store: Arc::new(store),
            hosts: Mutex::new(hosts.clone()),
            deps,
            management_sink,
            plugin_sink,
        });
        let service = HostsService {
            inner,
            running: Mutex::new(Some(Vec::new())),
            #[cfg(test)]
            failing_starts: Default::default(),
        };
        if let Some(running) = service.running().as_mut() {
            for host in &hosts {
                service.run(running, host, host.host_id.clone());
            }
        }
        service
    }

    fn running(&self) -> MutexGuard<'_, Option<Vec<Running>>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the host's supervisor. If that fails the host shows it, and can be retried.
    fn run(&self, running: &mut Vec<Running>, host: &HostConfig, stored: Option<HostId>) {
        match self.spawn(host, stored) {
            Ok(started) => running.push(started),
            Err(e) => self.inner.connection(
                &host.name,
                ConnectionState::Failed {
                    message: "Combine could not start connecting to this host".to_string(),
                    detail: Some(e.to_string()),
                },
            ),
        }
    }

    fn spawn(&self, host: &HostConfig, stored: Option<HostId>) -> io::Result<Running> {
        #[cfg(test)]
        {
            use std::sync::atomic::Ordering::SeqCst;
            let one_less = |left: usize| left.checked_sub(1);
            if self
                .failing_starts
                .fetch_update(SeqCst, SeqCst, one_less)
                .is_ok()
            {
                return Err(io::Error::other("no more threads"));
            }
        }
        let inner = &self.inner;
        let stop = StopSignal::new();
        let ssh = match &host.transport {
            Transport::Ssh {
                destination,
                combined_path,
            } => Some((destination.clone(), combined_path.clone())),
            Transport::Local { .. } => None,
        };
        let deps = SupervisorDeps {
            connector: (inner.deps.connector_for)(host),
            store: inner.store.clone(),
            clock: Arc::clone(&inner.deps.clock),
            events: inner.clone(),
            phase: Arc::clone(&inner.deps.phase),
            outbound: Arc::clone(&inner.deps.outbound),
        };
        Ok(Running {
            name: host.name.clone(),
            thread: spawn_supervisor(host.name.clone(), stored, ssh, deps, stop.clone())?,
            stop,
        })
    }

    /// Adds a host at the end of the list and starts its supervisor, as if it had been in
    /// `hosts.json` from the start. Its name and host ID are no other host's. Once the service is
    /// stopped this does nothing.
    pub fn add(&self, host: HostConfig) {
        if let Some(running) = self.running().as_mut() {
            self.admit(running, &host, HostRegistry::add);
        }
    }

    fn admit(
        &self,
        running: &mut Vec<Running>,
        host: &HostConfig,
        add: fn(&mut HostRegistry, HostView),
    ) {
        self.inner.hosts().push(host.clone());
        self.inner.mutate(|r| add(r, new_view(host)));
        self.run(running, host, host.host_id.clone());
    }

    /// Adds this Mac, named after `computer`, to `hosts.json` and to the running list, by its daemon's
    /// socket and host ID. It connects at once. That it is added, or there already, doesn't say that
    /// it is connected: the snapshot does.
    pub fn add_this_mac(
        &self,
        computer: &str,
        socket: &str,
        host_id: &HostId,
    ) -> Result<ThisMac, StoreError> {
        let mut running = self.running();
        let Some(running) = running.as_mut() else {
            return Err(quitting());
        };
        let done = self.inner.store.add_this_mac(computer, socket, host_id)?;
        if let ThisMac::Added(host) = &done {
            self.admit(running, host, HostRegistry::add_this_mac);
        }
        Ok(done)
    }

    /// Why this Mac couldn't be added now, by what `hosts.json` is like. Writes nothing.
    pub fn may_add_this_mac(&self) -> Result<(), StoreError> {
        self.inner.store.may_write()
    }

    /// Whether the host is the Combine that is installed on this Mac, and not one that only a local
    /// socket leads to.
    pub fn is_this_mac(&self, name: &str) -> bool {
        self.inner.is_this_mac(name)
    }

    /// The name of the host that is this Mac, by its host ID or by its socket without one, whatever
    /// `hosts.json` is like by now.
    pub fn name_of_this_mac(&self, socket: &str, host_id: &HostId) -> Option<String> {
        let registry = self.inner.registry();
        let hosts = self.inner.hosts();
        let id_of = |host: &HostConfig| registry.host(&host.name)?.host_id.clone();
        let has_socket = |host: &&HostConfig| match &host.transport {
            Transport::Local { socket: other } => {
                id_of(host).is_none() && same_file(&other.to_string_lossy(), socket)
            }
            Transport::Ssh { .. } => false,
        };
        let by_id = hosts.iter().find(|h| id_of(h).as_ref() == Some(host_id));
        let host = by_id.or_else(|| hosts.iter().find(has_socket))?;
        Some(host.name.clone())
    }

    /// This Mac's entries in `hosts.json`. Writes nothing.
    pub fn this_macs_entries(
        &self,
        socket: &str,
        host_id: Option<&HostId>,
    ) -> Result<Entries, StoreError> {
        self.inner.store.this_macs_entries(socket, host_id)
    }

    /// Takes this Mac's entries out of `hosts.json`, if they still are `listed`, and ends their
    /// connections. Their rows stay as removed, until this Mac is added again or the app starts again.
    pub fn take_this_mac_out(
        &self,
        socket: &str,
        host_id: Option<&HostId>,
        listed: &[String],
    ) -> Result<(), StoreError> {
        let mut running = self.running();
        let Some(running) = running.as_mut() else {
            return Err(quitting());
        };
        let inner = &self.inner;
        inner.store.take_this_mac_out(socket, host_id, listed)?;
        inner.hosts().retain(|host| !listed.contains(&host.name));
        let (gone, rest): (Vec<_>, Vec<_>) =
            (std::mem::take(running).into_iter()).partition(|r| listed.contains(&r.name));
        *running = rest;
        end(gone);
        for name in listed {
            inner.mutate(|r| r.set_removed(name));
        }
        Ok(())
    }

    /// Tells whether a host is this Mac, reached through its own socket and not over SSH.
    pub fn is_local(&self) -> impl Fn(&HostId) -> bool + Send + Sync + 'static {
        let inner = Arc::clone(&self.inner);
        move |host_id| {
            let registry = inner
                .registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            registry.name_of(host_id).is_some_and(|name| {
                inner.hosts().iter().any(|host| {
                    host.name == name && matches!(host.transport, Transport::Local { .. })
                })
            })
        }
    }

    /// The channel that sends to each connected host's daemon.
    pub fn outbound(&self) -> Arc<Outbound> {
        Arc::clone(&self.inner.deps.outbound)
    }

    /// Sends a request the webview made for one session of a host, only while that session is
    /// still the host's: see [`send_in_session`].
    pub fn send_in_session(
        &self,
        host_id: &HostId,
        expected: &ExpectedSession,
        kind: RequestKind,
        build: impl FnOnce(RequestId) -> ClientMessage,
    ) -> Result<RequestId, SessionSendError> {
        send_in_session(
            &self.inner.registry,
            &self.inner.deps.outbound,
            host_id,
            expected,
            kind,
            build,
        )
    }

    /// Sends a new request on a panel, or with `reply_to` an answer, through the session
    /// `expected` names.
    #[allow(clippy::too_many_arguments)]
    pub fn send_panel_request(
        &self,
        host_id: &HostId,
        expected: &ExpectedSession,
        space: String,
        panel: String,
        text: String,
        terminal: Option<TermId>,
        reply_to: Option<u64>,
        key: Option<String>,
        worktree: Option<String>,
    ) -> Result<RequestId, SessionSendError> {
        self.send_in_session(host_id, expected, RequestKind::Panel, |request| {
            ClientMessage::SendPanelRequest(SendPanelRequest {
                request,
                space,
                panel,
                text,
                terminal,
                reply_to,
                key,
                worktree,
            })
        })
    }

    /// Saves a comment's draft on a panel, on the same terms as `send_panel_request`.
    #[allow(clippy::too_many_arguments)]
    pub fn save_panel_draft(
        &self,
        host_id: &HostId,
        expected: &ExpectedSession,
        space: String,
        panel: String,
        id: Option<u64>,
        anchor: Option<Anchor>,
        text: String,
        key: Option<String>,
    ) -> Result<RequestId, SessionSendError> {
        self.send_in_session(host_id, expected, RequestKind::Panel, |request| {
            ClientMessage::SavePanelDraft(SavePanelDraft {
                request,
                space,
                panel,
                id,
                anchor: anchor.map(Box::new),
                text,
                key,
            })
        })
    }

    /// Sends an action on a panel's thread, on the same terms as `send_panel_request`.
    pub fn act_on_panel_thread(
        &self,
        host_id: &HostId,
        expected: &ExpectedSession,
        space: String,
        panel: String,
        action: ThreadAction,
    ) -> Result<RequestId, SessionSendError> {
        self.send_in_session(host_id, expected, RequestKind::Panel, |request| {
            ClientMessage::PanelThreadAction(PanelThreadAction {
                request,
                space,
                panel,
                action,
            })
        })
    }

    /// Checks the public host/session under the same guard as enqueue. As in `send_in_session`,
    /// the registered writer belongs to that connection or is already gone.
    pub fn manage_spaces(
        &self,
        host_id: &HostId,
        expected: &ExpectedSession,
        op: SpaceManagementOp,
    ) -> Result<RequestId, ManagementSendError> {
        let registry = self.inner.registry();
        let backend = registry
            .current_backend(host_id, expected)
            .ok_or(ManagementSendError::SessionChanged)?;
        if backend.id != "herdr-core" {
            return Err(ManagementSendError::UnsupportedHost);
        }
        let instance = backend
            .instance
            .as_deref()
            .filter(|instance| !instance.trim().is_empty())
            .ok_or(ManagementSendError::InstanceUnavailable)?;
        self.inner.deps.outbound.send_management(
            host_id,
            expected.connection_number,
            instance.to_owned(),
            op,
        )
    }

    /// As [`Self::manage_spaces`], for any live session: a plugin request names no backend.
    pub fn manage_plugins(
        &self,
        host_id: &HostId,
        expected: &ExpectedSession,
        op: PluginOp,
    ) -> Result<RequestId, ManagementSendError> {
        let registry = self.inner.registry();
        if !registry.is_current_session(host_id, expected) {
            return Err(ManagementSendError::SessionChanged);
        }
        self.inner
            .deps
            .outbound
            .send_plugin_management(host_id, expected.connection_number, op)
    }

    /// The router for panel streams.
    pub fn attachments(&self) -> Arc<Attachments> {
        Arc::clone(&self.inner.deps.attachments)
    }

    pub fn snapshot(&self) -> HostsSnapshot {
        self.inner.registry().snapshot()
    }

    /// Starts a fresh supervisor for a failed host, with a fresh backoff and the host ID
    /// recorded so far. It does not reload `hosts.json`. Any other state is a no-op.
    pub fn retry(&self, name: &str) -> Result<(), RetryError> {
        let host = self
            .inner
            .hosts()
            .iter()
            .find(|h| h.name == name)
            .cloned()
            .ok_or_else(|| RetryError::UnknownHost(name.to_string()))?;
        let mut running = self.running();
        let Some(running) = running.as_mut() else {
            return Ok(());
        };
        let stored = {
            let registry = self.inner.registry();
            match registry.host(name) {
                Some(view) if matches!(view.connection, ConnectionState::Failed { .. }) => {
                    view.host_id.clone()
                }
                _ => return Ok(()),
            }
        };
        if let Some(index) = running.iter().position(|r| r.name == name) {
            let old = running.swap_remove(index);
            old.stop.stop();
            let _ = old.thread.join();
        }
        self.run(running, &host, stored);
        Ok(())
    }

    /// Stops every supervisor, closing its link, and waits for them to end.
    pub fn stop(&self) {
        end(self.running().take().unwrap_or_default());
    }
}

/// Stops the supervisors if `stop` wasn't called, so a test that fails before its `stop`
/// doesn't leave them retrying until the process exits. After `stop` it does nothing.
impl Drop for HostsService {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use combine_protocol::{ErrorCode, ErrorMessage, Spawned, TermId, MAX_FRAME_LEN};
    use std::collections::HashMap;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::Receiver;

    use super::super::config::parse_hosts;
    use super::super::identity::{duplicate_message, mismatch_message};
    use super::super::link::{ConnectError, FailureText};
    use super::super::supervisor::IdlePhase;
    use super::super::testing::{
        host_id, wait_for_snapshot, within, Double, FakeClock, Probe, RecordingLayoutSink,
        RecordingSink, RecordingSpawnSink, RecordingTerminalSink, ScriptedConnector, ShortTempDir,
        Step, HOST_A, HOST_B,
    };
    use super::*;

    const MINI_ENTRY: &str = r#"{"name":"mini","ssh":"example@mini"}"#;

    struct Fixture {
        dir: ShortTempDir,
        service: Arc<HostsService>,
        snapshots: Receiver<HostsSnapshot>,
        connectors: Arc<HashMap<String, Arc<ScriptedConnector>>>,
        built: Arc<AtomicUsize>,
    }

    impl Fixture {
        fn hosts_json(&self) -> PathBuf {
            self.dir.path().join("hosts.json")
        }

        fn bytes(&self) -> Vec<u8> {
            fs::read(self.hosts_json()).expect("read hosts.json")
        }
    }

    /// Stops the service, failing the test if its joins do not finish (#82).
    fn stop(service: &Arc<HostsService>) {
        let service = Arc::clone(service);
        within("HostsService::stop", move || service.stop());
    }

    /// Retries a host, failing the test if the call does not return (#82).
    fn retry(service: &Arc<HostsService>, name: &str) -> Result<(), RetryError> {
        let (service, name) = (Arc::clone(service), name.to_string());
        within("HostsService::retry", move || service.retry(&name))
    }

    fn file(entries: &[&str]) -> String {
        format!(r#"{{"version":1,"hosts":[{}]}}"#, entries.join(","))
    }

    fn start(contents: &str, scripts: Vec<(&str, Vec<Step>)>, clock: FakeClock) -> Fixture {
        let dir = ShortTempDir::new();
        fs::write(dir.path().join("hosts.json"), contents).expect("write hosts.json");
        let connectors: Arc<HashMap<String, Arc<ScriptedConnector>>> = Arc::new(
            scripts
                .into_iter()
                .map(|(name, steps)| (name.to_string(), Arc::new(ScriptedConnector::new(steps))))
                .collect(),
        );
        let built = Arc::new(AtomicUsize::new(0));
        let (lookup, counter) = (Arc::clone(&connectors), Arc::clone(&built));
        let deps = ServiceDeps {
            connector_for: Box::new(move |host| {
                counter.fetch_add(1, Ordering::SeqCst);
                match lookup.get(&host.name) {
                    Some(connector) => Arc::clone(connector) as Arc<dyn Connector>,
                    None => Arc::new(ScriptedConnector::new(Vec::new())),
                }
            }),
            clock: Arc::new(clock),
            phase: Arc::new(|| Box::new(IdlePhase) as Box<dyn SessionPhase>),
            outbound: Arc::new(Outbound::default()),
            layout_sink: RecordingLayoutSink::new().0,
            spawn_sink: RecordingSpawnSink::new().0,
            attachments: Arc::new(Attachments::new(RecordingTerminalSink::new())),
            home: Some(dir.path().join("home")),
        };
        let (sink, snapshots) = RecordingSink::new();
        let service = Arc::new(HostsService::start(dir.path(), deps, sink));
        Fixture {
            dir,
            service,
            snapshots,
            connectors,
            built,
        }
    }

    fn connection_of(snapshot: &HostsSnapshot, name: &str) -> Option<ConnectionState> {
        snapshot
            .hosts
            .iter()
            .find(|h| h.name == name)
            .map(|h| h.connection.clone())
    }

    fn wait_failed(f: &Fixture, name: &str) -> ConnectionState {
        let snapshot = wait_for_snapshot(&f.snapshots, |s| {
            matches!(connection_of(s, name), Some(ConnectionState::Failed { .. }))
        });
        connection_of(&snapshot, name).expect("the host is listed")
    }

    fn failed(message: &str, detail: Option<&str>) -> ConnectionState {
        ConnectionState::Failed {
            message: message.to_string(),
            detail: detail.map(str::to_string),
        }
    }

    fn refusal(message: String) -> ErrorMessage {
        ErrorMessage {
            code: ErrorCode::Internal,
            message,
            request: None,
            attachment: None,
        }
    }

    fn frame(json: &str) -> Vec<u8> {
        let mut bytes = ((json.len() + 1) as u32).to_be_bytes().to_vec();
        bytes.push(1u8);
        bytes.extend_from_slice(json.as_bytes());
        bytes
    }

    #[test]
    fn invalid_hosts_json_shows_error_and_starts_nothing() {
        let bad = r#"{"version":2,"hosts":[]}"#;
        let f = start(bad, Vec::new(), FakeClock::new());
        let snapshot = f.service.snapshot();
        assert_eq!(
            snapshot.config.error.as_deref(),
            Some("hosts.json has version 2; this Combine reads version 1")
        );
        assert!(snapshot.hosts.is_empty());
        assert_eq!(f.built.load(Ordering::SeqCst), 0);
        assert_eq!(f.bytes(), bad.as_bytes());
        stop(&f.service);
    }

    #[test]
    fn missing_hosts_json_means_no_hosts_and_no_error() {
        let dir = ShortTempDir::new();
        let (sink, _snapshots) = RecordingSink::new();
        let service = Arc::new(HostsService::start(
            dir.path(),
            ServiceDeps::system(
                RecordingLayoutSink::new().0,
                RecordingSpawnSink::new().0,
                RecordingTerminalSink::new(),
            ),
            sink,
        ));
        let snapshot = service.snapshot();
        assert_eq!(snapshot.config.error, None);
        assert!(snapshot.hosts.is_empty());
        assert_eq!(
            snapshot.config.path,
            dir.path().join("hosts.json").to_string_lossy()
        );
        stop(&service);
    }

    #[test]
    fn spawn_replies_reach_the_spawn_sink() {
        let dir = ShortTempDir::new();
        let (sink, _snapshots) = RecordingSink::new();
        let (spawn_sink, received) = RecordingSpawnSink::new();
        let service = Arc::new(HostsService::start(
            dir.path(),
            ServiceDeps::system(
                RecordingLayoutSink::new().0,
                spawn_sink,
                RecordingTerminalSink::new(),
            ),
            sink,
        ));
        let events: &dyn HostEvents = &*service.inner;
        let host = host_id(HOST_A);
        let spawned = Spawned {
            request: RequestId(4),
            space: "/work".to_string(),
            terminal: TermId("t1".to_string()),
            instance: None,
        };
        events.spawn_reply(&host, SpawnReply::Spawned(spawned.clone()));
        events.spawn_reply(&host, SpawnReply::Disconnected);
        let recv =
            |rx: &Receiver<(HostId, SpawnReply)>| rx.recv_timeout(super::super::testing::WAIT);
        assert_eq!(
            recv(&received),
            Ok((host.clone(), SpawnReply::Spawned(spawned)))
        );
        assert_eq!(recv(&received), Ok((host, SpawnReply::Disconnected)));
        stop(&service);
    }

    #[test]
    fn layout_events_reach_the_layout_sink() {
        use super::super::testing::LayoutEvent;
        use combine_protocol::{LayoutNode, LayoutSnapshot, LayoutTab};

        let dir = ShortTempDir::new();
        let (sink, snapshots) = RecordingSink::new();
        let (layout_sink, received) = RecordingLayoutSink::new();
        let service = Arc::new(HostsService::start(
            dir.path(),
            ServiceDeps::system(
                layout_sink,
                RecordingSpawnSink::new().0,
                RecordingTerminalSink::new(),
            ),
            sink,
        ));
        drop(snapshots);
        let events: &dyn HostEvents = &*service.inner;
        let host = host_id(HOST_A);
        let snapshot = LayoutSnapshot {
            space: "/work".to_string(),
            layout_revision: 2,
            tabs: vec![LayoutTab {
                id: "main".to_string(),
                name: None,
                root: LayoutNode::Tile {
                    id: "t1".to_string(),
                    panels: Vec::new(),
                    active: None,
                },
            }],
            read_only: false,
            error: None,
            dropped: None,
        };
        events.layout(&host, Some(RequestId(4)), snapshot.clone());
        events.layout_error(
            &host,
            RequestId(5),
            ErrorCode::StaleLayout,
            "stale".to_string(),
        );
        events.layout_disconnected(&host);
        let recv = |rx: &Receiver<LayoutEvent>| rx.recv_timeout(super::super::testing::WAIT);
        assert_eq!(
            recv(&received),
            Ok(LayoutEvent::Layout(
                host.clone(),
                Some(RequestId(4)),
                snapshot
            ))
        );
        assert_eq!(
            recv(&received),
            Ok(LayoutEvent::Error(
                host.clone(),
                RequestId(5),
                ErrorCode::StaleLayout,
                "stale".to_string()
            ))
        );
        assert_eq!(recv(&received), Ok(LayoutEvent::Disconnected(host)));
        stop(&service);
    }

    #[test]
    fn panel_events_reach_the_layout_sink() {
        use super::super::testing::LayoutEvent;
        use combine_protocol::{Panel, PanelState, Renderer, SettingsListing, SettingsState};

        let dir = ShortTempDir::new();
        let (sink, snapshots) = RecordingSink::new();
        let (layout_sink, received) = RecordingLayoutSink::new();
        let service = Arc::new(HostsService::start(
            dir.path(),
            ServiceDeps::system(
                layout_sink,
                RecordingSpawnSink::new().0,
                RecordingTerminalSink::new(),
            ),
            sink,
        ));
        drop(snapshots);
        let events: &dyn HostEvents = &*service.inner;
        let host = host_id(HOST_A);
        let list = Panels {
            request: None,
            space: "/work".to_string(),
            panels: Vec::new(),
            closed: Vec::new(),
            skipped: Vec::new(),
            error: None,
        };
        let panel = Panel {
            request: RequestId(3),
            space: "/work".to_string(),
            id: "notes".to_string(),
            revision: 1,
            renderer: Renderer::Markdown,
            source: String::new(),
            state: PanelState::Validated,
            error: None,
            descriptor: None,
            result: None,
            next: None,
        };
        let plugins = SpacePlugins {
            request: None,
            space: "/work".to_string(),
            plugins: Vec::new(),
            skipped: Vec::new(),
            settings: SettingsListing {
                state: SettingsState::Missing,
                values: Default::default(),
                reason: None,
            },
        };
        events.panels(&host, list.clone());
        events.space_plugins(&host, plugins.clone());
        events.panel_reply(&host, PanelReply::Panel(panel.clone()));
        events.panel_reply(&host, PanelReply::Disconnected);
        let recv = |rx: &Receiver<LayoutEvent>| rx.recv_timeout(super::super::testing::WAIT);
        assert_eq!(recv(&received), Ok(LayoutEvent::Panels(host.clone(), list)));
        assert_eq!(
            recv(&received),
            Ok(LayoutEvent::SpacePlugins(host.clone(), plugins))
        );
        assert_eq!(
            recv(&received),
            Ok(LayoutEvent::PanelReply(
                host.clone(),
                PanelReply::Panel(panel)
            ))
        );
        assert_eq!(
            recv(&received),
            Ok(LayoutEvent::PanelReply(host, PanelReply::Disconnected))
        );
        stop(&service);
    }

    #[test]
    fn terminal_action_replies_reach_the_layout_sink() {
        use super::super::testing::LayoutEvent;
        use combine_protocol::{RequestId, TermId, TerminalEnded};

        let dir = ShortTempDir::new();
        let (sink, snapshots) = RecordingSink::new();
        let (layout_sink, received) = RecordingLayoutSink::new();
        let service = Arc::new(HostsService::start(
            dir.path(),
            ServiceDeps::system(
                layout_sink,
                RecordingSpawnSink::new().0,
                RecordingTerminalSink::new(),
            ),
            sink,
        ));
        drop(snapshots);
        let events: &dyn HostEvents = &*service.inner;
        let host = host_id(HOST_A);
        let ended = TerminalEnded {
            request: RequestId(3),
            space: "/work".to_string(),
            terminal: TermId("hc:t1".to_string()),
        };
        events.terminal_action_reply(&host, TerminalActionReply::Ended(ended.clone()));
        events.terminal_action_reply(&host, TerminalActionReply::Disconnected);
        let recv = |rx: &Receiver<LayoutEvent>| rx.recv_timeout(super::super::testing::WAIT);
        assert_eq!(
            recv(&received),
            Ok(LayoutEvent::TerminalAction(
                host.clone(),
                TerminalActionReply::Ended(ended)
            ))
        );
        assert_eq!(
            recv(&received),
            Ok(LayoutEvent::TerminalAction(
                host,
                TerminalActionReply::Disconnected
            ))
        );
        stop(&service);
    }

    /// A request bound to a session reaches only that session: not before the connection's list
    /// is live, not for another backend instance, and not once the host has reconnected, even
    /// while the next session's slot is already registered and the registry still shows the
    /// old connection's list.
    #[test]
    fn a_session_bound_send_reaches_only_the_session_it_names() {
        use combine_protocol::WatchTerminals;
        use std::sync::mpsc;

        let host = host_id(HOST_A);
        let view = HostView {
            name: "mini".to_string(),
            host_id: Some(host.clone()),
            connection: ConnectionState::Connecting,
            this_mac: false,
            combine: None,
            spaces: Vec::new(),
            spaces_live: false,
            connection_number: DecimalU64(0),
            backend: None,
            tracker: Vec::new(),
            tracker_unsent: false,
            questions: Vec::new(),
            questions_total: 0,
        };
        let registry = Mutex::new(HostRegistry::new(
            ConfigStatus {
                path: "/data/hosts.json".to_string(),
                error: None,
            },
            vec![view],
        ));
        let change = |f: &dyn Fn(&mut HostRegistry)| {
            f(&mut registry.lock().unwrap_or_else(PoisonError::into_inner));
        };
        let outbound = Arc::new(Outbound::default());
        let expected = |connection: u64, instance: &str| ExpectedSession {
            connection_number: DecimalU64(connection),
            instance: Some(instance.to_string()),
        };
        let backend = |instance: &str| BackendView {
            id: "herdr-core".to_string(),
            instance: Some(instance.to_string()),
            version: None,
            daemon_version: None,
        };
        let send = |expected: &ExpectedSession| {
            send_in_session(
                &registry,
                &outbound,
                &host,
                expected,
                RequestKind::TerminalAction,
                |request| ClientMessage::WatchTerminals(WatchTerminals { request }),
            )
        };
        let changed = Err(SessionSendError::SessionChanged);

        // Connection 1: the slot is registered before the host is published connected.
        let (tx, first_rx) = mpsc::channel();
        let first = outbound.register(&host, tx);
        change(&|r| r.set_connection("mini", ConnectionState::Connected));
        assert_eq!(send(&expected(1, "core-a")), changed, "no live list yet");
        change(&|r| r.replace_spaces(&host, Vec::new(), backend("core-a")));
        assert_eq!(send(&expected(1, "core-a")), Ok(RequestId(1)));
        assert!(first_rx.try_recv().is_ok(), "queued on connection 1");
        assert_eq!(send(&expected(1, "core-b")), changed, "another instance");
        assert_eq!(send(&expected(0, "core-a")), changed, "another connection");

        // The session ends: its slot goes before the host is published dropped.
        drop(first);
        assert_eq!(
            send(&expected(1, "core-a")),
            Err(SessionSendError::Send(SendError::NotConnected))
        );
        change(&|r| {
            r.set_connection(
                "mini",
                ConnectionState::Dropped {
                    reason: "connection lost".to_string(),
                    detail: None,
                    retry_in_ms: 1000,
                },
            );
        });
        // Connection 2 registers its slot; the old list is still all the registry has.
        let (tx, second_rx) = mpsc::channel();
        let _second = outbound.register(&host, tx);
        assert_eq!(send(&expected(1, "core-a")), changed);
        change(&|r| r.set_connection("mini", ConnectionState::Connected));
        assert_eq!(
            send(&expected(1, "core-a")),
            changed,
            "the old connection's"
        );
        assert_eq!(send(&expected(2, "core-a")), changed, "the list isn't live");
        change(&|r| r.replace_spaces(&host, Vec::new(), backend("core-a")));
        assert_eq!(send(&expected(1, "core-a")), changed);
        assert!(
            second_rx.try_recv().is_err(),
            "nothing reached connection 2"
        );
        assert_eq!(send(&expected(2, "core-a")), Ok(RequestId(2)));
        assert!(second_rx.try_recv().is_ok());
        assert_eq!(
            SessionSendError::SessionChanged.to_string(),
            "the host's connection changed since the terminal was listed; nothing was sent"
        );
    }

    #[test]
    fn hosts_start_connecting_in_file_order() {
        let contents = file(&[
            r#"{"name":"zeta","ssh":"example@zeta"}"#,
            r#"{"name":"alpha","ssh":"example@alpha"}"#,
        ]);
        let f = start(&contents, Vec::new(), FakeClock::new());
        let snapshot = f.service.snapshot();
        let names: Vec<&str> = snapshot.hosts.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["zeta", "alpha"]);
        wait_for_snapshot(&f.snapshots, |s| {
            s.hosts
                .iter()
                .all(|h| matches!(h.connection, ConnectionState::Failed { .. }))
        });
        stop(&f.service);
    }

    #[test]
    fn first_contact_is_written_to_hosts_json() {
        let double = Double::welcome(host_id(HOST_A));
        let probe = double.probe();
        let f = start(
            &file(&[MINI_ENTRY]),
            vec![("mini", vec![Step::Serve(double)])],
            FakeClock::new(),
        );
        let snapshot = wait_for_snapshot(&f.snapshots, |s| {
            connection_of(s, "mini") == Some(ConnectionState::Connected)
        });
        assert_eq!(snapshot.hosts[0].host_id, Some(host_id(HOST_A)));
        let written = parse_hosts(&f.bytes()).expect("hosts.json stays valid");
        assert_eq!(written.hosts[0].host_id, Some(host_id(HOST_A)));
        stop(&f.service);
        assert!(probe.closed_by_client());
    }

    #[test]
    fn stored_id_mismatch_leaves_hosts_json_unchanged() {
        let entry = format!(r#"{{"name":"mini","ssh":"example@mini","host_id":"{HOST_A}"}}"#);
        let double = Double::welcome(host_id(HOST_B));
        let probe = double.probe();
        let f = start(
            &file(&[&entry]),
            vec![("mini", vec![Step::Serve(double)])],
            FakeClock::new(),
        );
        let before = f.bytes();
        let expected = mismatch_message("mini", &host_id(HOST_A), &host_id(HOST_B));
        assert_eq!(wait_failed(&f, "mini"), failed(&expected, None));
        assert_eq!(f.bytes(), before);
        assert_eq!(f.service.snapshot().hosts[0].host_id, Some(host_id(HOST_A)));
        stop(&f.service);
        assert!(probe.closed_by_client());
    }

    #[test]
    fn two_entries_reaching_one_machine_fail_the_second() {
        let first = format!(r#"{{"name":"first","ssh":"example@one","host_id":"{HOST_A}"}}"#);
        let second = r#"{"name":"second","ssh":"example@two"}"#;
        let (to_first, to_second) = (
            Double::welcome(host_id(HOST_A)),
            Double::welcome(host_id(HOST_A)),
        );
        let (probe_first, probe_second) = (to_first.probe(), to_second.probe());
        let f = start(
            &file(&[&first, second]),
            vec![
                ("first", vec![Step::Serve(to_first)]),
                ("second", vec![Step::Serve(to_second)]),
            ],
            FakeClock::new(),
        );
        let before = f.bytes();
        let expected = duplicate_message("second", "first", &host_id(HOST_A));
        let snapshot = wait_for_snapshot(&f.snapshots, |s| {
            connection_of(s, "first") == Some(ConnectionState::Connected)
                && matches!(
                    connection_of(s, "second"),
                    Some(ConnectionState::Failed { .. })
                )
        });
        assert_eq!(
            connection_of(&snapshot, "second"),
            Some(failed(&expected, None))
        );
        assert_eq!(snapshot.hosts[1].host_id, None);
        assert_eq!(f.bytes(), before);
        stop(&f.service);
        assert!(probe_first.closed_by_client());
        assert!(probe_second.closed_by_client());
    }

    #[test]
    fn one_mebibyte_refusal_is_published_trimmed() {
        let double = Double::refuse(refusal("x".repeat(MAX_FRAME_LEN as usize - 1024)));
        let f = start(
            &file(&[MINI_ENTRY]),
            vec![("mini", vec![Step::Serve(double)])],
            FakeClock::new(),
        );
        let expected_detail = format!("{}…", "x".repeat(256));
        assert_eq!(
            wait_failed(&f, "mini"),
            failed(
                "the daemon refused the connection (internal)",
                Some(&expected_detail)
            )
        );
        assert_eq!(expected_detail.chars().count(), 257);
        stop(&f.service);
    }

    #[test]
    fn session_decode_error_is_published_trimmed() {
        let json = format!(r#"{{"type":"{}"}}"#, r"a\u0007".repeat(300));
        let double = Double::welcome_then_frame(host_id(HOST_A), frame(&json));
        let f = start(
            &file(&[MINI_ENTRY]),
            vec![("mini", vec![Step::Serve(double)])],
            FakeClock::stop_after(1),
        );
        let snapshot = wait_for_snapshot(&f.snapshots, |s| {
            matches!(
                connection_of(s, "mini"),
                Some(ConnectionState::Dropped { .. })
            )
        });
        let Some(ConnectionState::Dropped {
            reason,
            detail: Some(detail),
            ..
        }) = connection_of(&snapshot, "mini")
        else {
            panic!("expected a dropped host with detail");
        };
        assert_eq!(reason, "the daemon sent a malformed frame");
        assert!(
            detail.starts_with(r#"unknown message type "a\u{7}a\u{7}"#),
            "{detail}"
        );
        assert_eq!(detail.chars().count(), 257);
        assert!(detail.ends_with('…'));
        stop(&f.service);
    }

    #[test]
    fn stderr_control_characters_are_stripped_from_detail() {
        let f = start(
            &file(&[MINI_ENTRY]),
            vec![(
                "mini",
                vec![Step::Exit {
                    stderr:
                        "ssh: \u{1b}[31mconnect to host mini port 22: Operation timed out\u{7}\r\n",
                    code: Some(255),
                }],
            )],
            FakeClock::stop_after(1),
        );
        let snapshot = wait_for_snapshot(&f.snapshots, |s| {
            matches!(
                connection_of(s, "mini"),
                Some(ConnectionState::Dropped { .. })
            )
        });
        assert_eq!(
            connection_of(&snapshot, "mini"),
            Some(ConnectionState::Dropped {
                reason: "ssh exited with status 255".to_string(),
                detail: Some(
                    "ssh: [31mconnect to host mini port 22: Operation timed out".to_string()
                ),
                retry_in_ms: 1000
            })
        );
        stop(&f.service);
    }

    #[test]
    fn retry_names_an_unknown_host() {
        let f = start(&file(&[MINI_ENTRY]), Vec::new(), FakeClock::new());
        let error = retry(&f.service, "nope").expect_err("unknown host");
        assert_eq!(error.to_string(), r#"no host named "nope" in hosts.json"#);
        stop(&f.service);
    }

    #[test]
    fn a_host_added_later_is_published_and_retried_like_another() {
        let f = start(&file(&[]), vec![("mini", vec![])], FakeClock::new());
        f.service.add(HostConfig {
            name: "mini".to_string(),
            host_id: Some(host_id(HOST_A)),
            transport: Transport::Local {
                socket: PathBuf::from("/nowhere/combined.sock"),
            },
        });
        let first = wait_for_snapshot(&f.snapshots, |s| !s.hosts.is_empty());
        assert_eq!(first.revision, DecimalU64(1));
        assert_eq!(first.hosts[0].connection, ConnectionState::Connecting);
        assert_eq!(first.hosts[0].host_id, Some(host_id(HOST_A)));
        wait_failed(&f, "mini");
        retry(&f.service, "mini").expect("it is in the list");
        wait_failed(&f, "mini");
        assert_eq!(f.connectors["mini"].connect_count(), 2);
        assert_eq!(f.built.load(Ordering::SeqCst), 2);
        stop(&f.service);
    }

    #[test]
    fn a_host_whose_supervisor_cannot_be_started_fails_and_can_be_retried() {
        let double = Double::welcome(host_id(HOST_A));
        let f = start(
            &file(&[]),
            vec![("mini", vec![Step::Serve(double)])],
            FakeClock::new(),
        );
        f.service.failing_starts.store(2, Ordering::SeqCst);
        f.service.add(HostConfig {
            name: "mini".to_string(),
            host_id: Some(host_id(HOST_A)),
            transport: Transport::Local {
                socket: PathBuf::from("/nowhere/combined.sock"),
            },
        });
        let expected = failed(
            "Combine could not start connecting to this host",
            Some("no more threads"),
        );
        assert_eq!(wait_failed(&f, "mini"), expected);
        retry(&f.service, "mini").expect("in the list");
        assert_eq!(wait_failed(&f, "mini"), expected);
        retry(&f.service, "mini").expect("in the list");
        wait_for_snapshot(&f.snapshots, |s| {
            connection_of(s, "mini") == Some(ConnectionState::Connected)
        });
        stop(&f.service);
    }

    #[test]
    fn nothing_joins_or_starts_after_the_stop() {
        let f = start(&file(&[MINI_ENTRY]), Vec::new(), FakeClock::new());
        wait_failed(&f, "mini");
        stop(&f.service);
        let before = f.service.snapshot();
        f.service.add(HostConfig {
            name: "late".to_string(),
            host_id: None,
            transport: Transport::Local {
                socket: PathBuf::from("/nowhere/combined.sock"),
            },
        });
        retry(&f.service, "mini").expect("in the list");
        assert_eq!(f.service.snapshot(), before);
        assert_eq!(f.built.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn add_this_mac_writes_the_entry_and_starts_it_once() {
        let double = Double::welcome(host_id(HOST_A));
        let f = start(
            &file(&[]),
            vec![("Studio", vec![Step::Serve(double)])],
            FakeClock::new(),
        );
        let add = || {
            f.service
                .add_this_mac("Studio", "/nowhere/combined.sock", &host_id(HOST_A))
        };
        let Ok(ThisMac::Added(added)) = add() else {
            panic!("this Mac is new");
        };
        assert_eq!(parse_hosts(&f.bytes()).expect("valid").hosts, [added]);
        wait_for_snapshot(&f.snapshots, |s| {
            connection_of(s, "Studio") == Some(ConnectionState::Connected)
        });
        let name = "Studio".to_string();
        assert_eq!(add(), Ok(ThisMac::Listed { name }));
        assert_eq!(f.service.snapshot().hosts.len(), 1);
        assert_eq!(f.built.load(Ordering::SeqCst), 1);

        assert_eq!(f.service.may_add_this_mac(), Ok(()));
        fs::write(f.hosts_json(), file(&[])).expect("changed meanwhile");
        assert_eq!(f.service.may_add_this_mac(), Err(StoreError::ChangedOnDisk));
        assert_eq!(add(), Err(StoreError::ChangedOnDisk));
        assert_eq!(f.service.snapshot().hosts.len(), 1);
        stop(&f.service);

        // After the stop nothing is written either.
        let f = start(&file(&[]), Vec::new(), FakeClock::new());
        stop(&f.service);
        let late = f
            .service
            .add_this_mac("Studio", "/nowhere/combined.sock", &host_id(HOST_A));
        assert_eq!(late, Err(StoreError::Io("Combine is quitting".to_string())));
        assert_eq!(f.bytes(), file(&[]).as_bytes());
    }

    /// Each failed by its version: only the one that is installed here is this Mac.
    #[test]
    fn a_forwarded_socket_isnt_this_mac() {
        let old = || {
            Step::ConnectError(ConnectError::Permanent(FailureText {
                text: "protocol version mismatch: client 2, daemon 1".to_string(),
                detail: None,
            }))
        };
        let forwarded = r#"{"name":"far","socket":"/nowhere/forwarded.sock"}"#;
        let ours = format!(r#"{{"name":"here","ssh":"example@here","host_id":"{HOST_A}"}}"#);
        let f = start(
            &file(&[forwarded, &ours]),
            vec![("far", vec![old(), old()]), ("here", vec![old(), old()])],
            FakeClock::new(),
        );
        let this_mac =
            |s: &HostsSnapshot| -> Vec<bool> { s.hosts.iter().map(|h| h.this_mac).collect() };
        let failed = |s: &HostsSnapshot| {
            (s.hosts.iter()).all(|h| matches!(h.connection, ConnectionState::Failed { .. }))
        };
        let shown = wait_for_snapshot(&f.snapshots, failed);
        assert_eq!(this_mac(&shown), [false, false], "nothing is installed");
        let data = (f.dir.path()).join("home/Library/Application Support/com.squashmerge.combined");
        fs::create_dir_all(&data).unwrap();
        fs::write(
            data.join("host.json"),
            format!(r#"{{"host_id":"{HOST_A}"}}"#),
        )
        .unwrap();
        for name in ["far", "here"] {
            retry(&f.service, name).expect("it had failed");
        }
        let shown = wait_for_snapshot(&f.snapshots, |s| failed(s) && this_mac(s) != [false, false]);
        assert_eq!(this_mac(&shown), [false, true]);
        stop(&f.service);
    }

    #[test]
    fn this_mac_is_taken_out_and_comes_back() {
        let double = Double::welcome(host_id(HOST_A));
        let again = Double::welcome(host_id(HOST_A));
        let alias = Double::welcome(host_id(HOST_A));
        let probe: Probe = double.probe();
        let mine =
            format!(r#"{{"name":"mine","socket":"/nowhere/combined.sock","host_id":"{HOST_A}"}}"#);
        let permanent = Step::ConnectError(ConnectError::Permanent(FailureText {
            text: "cannot run /usr/bin/ssh".to_string(),
            detail: None,
        }));
        let f = start(
            &file(&[&mine, MINI_ENTRY]),
            vec![
                ("mine", vec![Step::Serve(double), Step::Serve(again)]),
                ("mini", vec![permanent, Step::Serve(alias)]),
            ],
            FakeClock::new(),
        );
        wait_for_snapshot(&f.snapshots, |s| {
            connection_of(s, "mine") == Some(ConnectionState::Connected)
                && matches!(
                    connection_of(s, "mini"),
                    Some(ConnectionState::Failed { .. })
                )
        });
        let (socket, id) = ("/nowhere/combined.sock", host_id(HOST_A));
        let name = || f.service.name_of_this_mac(socket, &id);
        assert_eq!(name().as_deref(), Some("mine"));
        assert_eq!(f.service.name_of_this_mac(socket, &host_id(HOST_B)), None);
        assert!(f.service.is_local()(&id));
        let take = |listed: &str| {
            let listed = [listed.to_string()];
            f.service.take_this_mac_out(socket, Some(&id), &listed)
        };
        assert_eq!(take("mini"), Err(StoreError::OtherEntries));
        let connection = connection_of(&f.service.snapshot(), "mine");
        assert_eq!(connection, Some(ConnectionState::Connected));

        assert_eq!(take("mine"), Ok(()));
        assert!(probe.closed_by_client());
        let left = parse_hosts(&f.bytes()).expect("valid").hosts;
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].name, "mini");
        let shown = f.service.snapshot();
        assert_eq!(
            connection_of(&shown, "mine"),
            Some(ConnectionState::Removed)
        );
        assert_eq!(shown.hosts.len(), 2);
        assert_eq!(name(), None);
        assert!(!f.service.is_local()(&id));
        assert!(retry(&f.service, "mine").is_err());
        assert_eq!(f.service.snapshot(), shown);
        // The other entry is this Mac too, as shows only now. The row still has the ID.
        retry(&f.service, "mini").expect("it had failed");
        wait_for_snapshot(&f.snapshots, |s| {
            matches!(connection_of(s, "mini"), Some(ConnectionState::Failed { message, .. })
                if message.contains("removed from Combine"))
        });
        assert_eq!(parse_hosts(&f.bytes()).expect("valid").hosts, left);

        // It comes back, also under the name of its row, which goes. Its connections count on.
        assert_eq!(f.service.may_add_this_mac(), Ok(()));
        let added = f.service.add_this_mac("mine", socket, &id);
        assert!(matches!(added, Ok(ThisMac::Added(_))), "{added:?}");
        let shown = wait_for_snapshot(&f.snapshots, |s| {
            connection_of(s, "mine") == Some(ConnectionState::Connected)
        });
        let rows: Vec<_> = shown.hosts.iter().map(|host| &*host.name).collect();
        assert_eq!(rows, ["mini", "mine"]);
        assert_eq!(shown.hosts[1].connection_number, DecimalU64(2));
        assert_eq!(name().as_deref(), Some("mine"));
        stop(&f.service);
    }

    #[test]
    fn retry_restarts_only_a_failed_host() {
        let double = Double::welcome(host_id(HOST_A));
        let probe: Probe = double.probe();
        let permanent = Step::ConnectError(ConnectError::Permanent(FailureText {
            text: "cannot run /usr/bin/ssh".to_string(),
            detail: None,
        }));
        let f = start(
            &file(&[MINI_ENTRY]),
            vec![("mini", vec![permanent, Step::Serve(double)])],
            FakeClock::new(),
        );
        wait_failed(&f, "mini");
        let connector = f.connectors.get("mini").expect("scripted").clone();
        assert_eq!(connector.connect_count(), 1);

        retry(&f.service, "mini").expect("retry a failed host");
        wait_for_snapshot(&f.snapshots, |s| {
            connection_of(s, "mini") == Some(ConnectionState::Connected)
        });
        assert_eq!(connector.connect_count(), 2);

        retry(&f.service, "mini").expect("a connected host is a no-op");
        assert_eq!(connector.connect_count(), 2);
        assert_eq!(f.built.load(Ordering::SeqCst), 2);
        stop(&f.service);
        assert!(probe.closed_by_client());
    }
}
