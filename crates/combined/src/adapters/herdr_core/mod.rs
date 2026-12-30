//! The herdr-core adapter: [`TerminalBackend`] over herdr-core's framed protocol on a Unix
//! socket the caller names. It is the only code that speaks that protocol (SPEC.md, "Terminal
//! backends").
//!
//! A `TermId` is `hc:<address>`. Each attachment is a pair of viewers (see `pair.rs`), and the
//! adapter keeps the pair alive across a dropped half or a restarted core.

mod adopted_tab;
mod attachment;
mod caller;
mod connection;
#[cfg(feature = "test-support")]
mod control;
mod events;
mod fencing;
mod frame;
mod jsonrpc;
mod look;
mod pair;
mod put;
mod send;
mod space_management;
pub mod start;
mod status;
mod watch;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use combine_protocol::TermId;
use futures::stream::BoxStream;
use serde_json::{json, Value};
use tokio::task::JoinSet;
use tokio::time::Instant;

use self::attachment::Fidelities;
use self::connection::{CallError, Connection, Opened};
use self::jsonrpc::{address_of, is_remote, term_id, Hello};
use self::pair::{OpenError, OpenParams};
use crate::model::{Foreground, SpawnSpec, TermEvent, TermInfo, NAME_LABEL};
use crate::ports::{
    AttachOptions, Attachment, BackendError, BackendResult, Capabilities, CursorRow, PromptOutcome,
    PutResult, ReadHostDirectory, SpaceManagementAnswer, SpaceManagementWork, TerminalBackend,
};

pub use self::caller::HerdrCoreCallerIdentity;
#[cfg(feature = "test-support")]
pub use self::control::{DeliveryWait, HerdrCoreControl, PairStatus};

/// The backend's `id()`.
pub const ID: &str = "herdr-core";
/// The prefix of every `TermId` it makes.
pub const PREFIX: &str = "hc";

/// Data bytes a new display stream may send before any credit (herdr-core's own allowance).
const INITIAL_CREDIT: u32 = 262_144;

/// The longest `foreground` takes, connecting included: a subscribe and a send wait for it.
const FOREGROUND_TIMEOUT: Duration = Duration::from_secs(2);

/// Where the daemon finds herdr-core, and how hard the adapter tries to keep a pair.
#[derive(Debug, Clone)]
pub struct HerdrCoreConfig {
    /// The core's socket. Always explicit: the adapter never looks one up.
    pub socket: PathBuf,
    /// Reopen attempts before an attachment, or the watcher, gives up.
    pub reopen_attempts: u32,
    pub reopen_interval: Duration,
    /// How long a control call keeps retrying to connect.
    pub control_connect_window: Duration,
    /// How long `send_prompt` waits for the core's reply.
    pub send_timeout: Duration,
    /// How long `put_file` waits for the core's reply.
    pub put_timeout: Duration,
}

impl HerdrCoreConfig {
    /// 40 attempts 250 ms apart, control calls retry to connect for 2 s, a send waits 90 s and a put 30 s.
    pub fn new(socket: PathBuf) -> Self {
        HerdrCoreConfig {
            socket,
            reopen_attempts: 40,
            reopen_interval: Duration::from_millis(250),
            control_connect_window: Duration::from_secs(2),
            send_timeout: send::SEND_TIMEOUT,
            put_timeout: put::PUT_TIMEOUT,
        }
    }
}

/// What every task of one backend shares.
struct Env {
    pub(super) config: HerdrCoreConfig,
    /// The highest ownership generation any request for each terminal has carried.
    pub(super) highest_ownership: Mutex<HashMap<String, u64>>,
    pub(super) fidelities: Mutex<Fidelities>,
    /// The core lists `automatic_input` among its features.
    pub(super) automatic_feature: bool,
    /// The core lists `terminal.send` among its methods.
    pub(super) prompt_delivery: bool,
    /// The core lists `terminal.put` among its methods.
    pub(super) file_put: bool,
    /// The core lists the submit guard among its features.
    pub(super) submit_guard: bool,
    /// The core's id when the backend started, if `hello` carried a usable one.
    pub(super) core_id: Option<String>,
    /// The core's version, from the last `hello`: a core that restarts may be another release.
    pub(super) version: Mutex<String>,
    #[cfg(feature = "test-support")]
    pub(super) control: Arc<control::Shared>,
}

/// Why a connection to the core didn't open.
pub(super) enum OpenFailure {
    Backend(BackendError),
    /// The core answered, but it isn't the core this backend started with.
    CoreChanged,
}

impl Env {
    /// Opens a connection and checks that the core behind it is the one the backend started
    /// with. A core whose state was wiped has a new id, and would hand out terminal IDs again.
    async fn open(&self) -> Result<Opened, OpenFailure> {
        let opened = Connection::open(&self.config.socket)
            .await
            .map_err(OpenFailure::Backend)?;
        if opened.0.hello().core_id != self.core_id {
            return Err(OpenFailure::CoreChanged);
        }
        let version = opened.0.hello().version.clone();
        *self.version.lock().unwrap_or_else(PoisonError::into_inner) = version;
        Ok(opened)
    }

    /// The failure a caller of the backend sees. Nothing matches on its text.
    fn core_changed(&self) -> BackendError {
        BackendError::Failed(format!(
            "herdr-core on {} is another core now",
            self.config.socket.display()
        ))
    }

    fn refusal(&self, failure: OpenFailure) -> BackendError {
        match failure {
            OpenFailure::Backend(error) => error,
            OpenFailure::CoreChanged => self.core_changed(),
        }
    }

    fn watch_credit_stalled(&self) -> bool {
        #[cfg(feature = "test-support")]
        return self.control.watch_credit_stalled();
        #[cfg(not(feature = "test-support"))]
        false
    }

    fn record_subscribe(&self, result: &Value) {
        #[cfg(feature = "test-support")]
        self.control.record_subscribe(result);
        #[cfg(not(feature = "test-support"))]
        let _ = result;
    }

    fn record_raw(&self, line: &str) {
        #[cfg(feature = "test-support")]
        self.control.record_raw(line);
        #[cfg(not(feature = "test-support"))]
        let _ = line;
    }
}

pub struct HerdrCoreBackend {
    env: Arc<Env>,
    naming: Mutex<JoinSet<()>>,
}

impl HerdrCoreBackend {
    /// Checks the core with `hello` and returns the backend. The socket is not looked up and
    /// not created: a core that isn't there is an error.
    pub async fn connect(config: HerdrCoreConfig) -> BackendResult<HerdrCoreBackend> {
        let (connection, _frames) = Connection::open(&config.socket).await?;
        let hello = connection.hello().clone();
        Ok(HerdrCoreBackend::with_hello(config, hello))
    }

    /// Like `connect`, with the handle that drives and observes the backend.
    #[cfg(feature = "test-support")]
    pub async fn connect_with_control(
        config: HerdrCoreConfig,
    ) -> BackendResult<(HerdrCoreBackend, HerdrCoreControl)> {
        let backend = HerdrCoreBackend::connect(config).await?;
        let control = HerdrCoreControl::new(Arc::clone(&backend.env.control));
        Ok((backend, control))
    }

    fn with_hello(config: HerdrCoreConfig, hello: Hello) -> HerdrCoreBackend {
        HerdrCoreBackend {
            env: Arc::new(Env {
                config,
                highest_ownership: Mutex::new(HashMap::new()),
                fidelities: Mutex::new(Fidelities::default()),
                automatic_feature: hello.has_feature("automatic_input"),
                prompt_delivery: hello.has_method("terminal.send"),
                file_put: hello.has_method("terminal.put"),
                submit_guard: hello.has_feature(send::SUBMIT_GUARD_FEATURE),
                core_id: hello.core_id,
                version: Mutex::new(hello.version),
                #[cfg(feature = "test-support")]
                control: Arc::new(control::Shared::default()),
            }),
            naming: Mutex::new(JoinSet::new()),
        }
    }

    /// The core's version, from the last `hello`.
    pub fn version(&self) -> String {
        let version = self.env.version.lock();
        version.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The address of a terminal on this machine, before any call goes out.
    fn resolve(&self, id: &TermId) -> BackendResult<String> {
        let address = address_of(id).ok_or_else(|| BackendError::UnknownTerminal(id.clone()))?;
        if is_remote(address) {
            return Err(BackendError::RemoteTerminal(id.clone()));
        }
        Ok(address.to_string())
    }

    /// One call on its own connection. Connecting is retried for the configured window, so a
    /// call made while the core restarts waits for it.
    async fn call(&self, method: &str, params: Value) -> Result<Value, CallError> {
        self.call_within(method, params, connection::CALL_TIMEOUT)
            .await
    }

    /// `call` with its own limit on the wait for the reply.
    async fn call_within(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CallError> {
        let config = &self.env.config;
        let started = tokio::time::Instant::now();
        let (connection, _frames) = loop {
            match self.env.open().await {
                Ok(opened) => break opened,
                Err(OpenFailure::CoreChanged) => {
                    return Err(CallError::Failed(self.env.core_changed().to_string()));
                }
                Err(OpenFailure::Backend(error)) => {
                    if started.elapsed() >= config.control_connect_window {
                        return Err(CallError::Failed(error.to_string()));
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        };
        connection.call_within(method, params, timeout).await
    }
}

fn capabilities(env: &Env) -> Capabilities {
    Capabilities {
        ordered_attach: true,
        byte_credit: true,
        initial_credit: INITIAL_CREDIT,
        display_queries: true,
        automatic_replies: env.automatic_feature,
        resync_signal: false,
        agent_state: true,
        prompt_delivery: env.prompt_delivery,
        submit_guard: env.submit_guard,
        file_put: env.file_put,
    }
}

/// The answer to `terminal.kill`: a terminal that already finished is as good as ended.
fn killed(reply: Result<Value, CallError>, id: &TermId) -> BackendResult<()> {
    match reply {
        Ok(_) => Ok(()),
        Err(CallError::Rpc(error)) if error.kind.as_deref() == Some("finished") => Ok(()),
        Err(CallError::Rpc(error)) => Err(error.to_backend_error(id)),
        Err(error) => Err(error.to_failure()),
    }
}

/// The answer to `terminal.rm`: a terminal the core no longer has is already gone, and one
/// whose program still runs (`live`) is refused.
fn removed(reply: Result<Value, CallError>, id: &TermId) -> BackendResult<()> {
    match reply {
        Ok(_) => Ok(()),
        Err(CallError::Rpc(error)) => match error.kind.as_deref() {
            Some("not_found") => Ok(()),
            Some("live") => Err(BackendError::StillRunning(id.clone())),
            _ => Err(error.to_backend_error(id)),
        },
        Err(error) => Err(error.to_failure()),
    }
}

#[async_trait]
impl TerminalBackend for HerdrCoreBackend {
    fn id(&self) -> &'static str {
        ID
    }

    fn instance(&self) -> Option<String> {
        self.env.core_id.clone()
    }

    fn core_version(&self) -> Option<String> {
        Some(self.version())
    }

    fn supports_space_management(&self) -> bool {
        true
    }

    async fn manage_spaces(
        &self,
        work: SpaceManagementWork,
        directories: &ReadHostDirectory,
    ) -> SpaceManagementAnswer {
        space_management::manage(&self.env, work, directories).await
    }

    fn capabilities(&self) -> Capabilities {
        capabilities(&self.env)
    }

    async fn list(&self) -> BackendResult<Vec<TermInfo>> {
        let result = self
            .call("terminal.list", json!({}))
            .await
            .map_err(|error| error.to_failure())?;
        jsonrpc::list_result(&result)
    }

    async fn watch(&self) -> BackendResult<BoxStream<'static, TermEvent>> {
        watch::start(Arc::clone(&self.env)).await
    }

    async fn spawn(&self, spec: SpawnSpec) -> BackendResult<TermId> {
        if spec.cols == 0 || spec.rows == 0 {
            return Err(BackendError::InvalidRequest(
                "a terminal needs at least one column and one row".to_string(),
            ));
        }
        let params = jsonrpc::run_params(&spec);
        let space = jsonrpc::naming_space(&params).map(str::to_owned);
        let result = self
            .call("terminal.run", params)
            .await
            .map_err(|error| error.to_failure())?;
        let started = Instant::now();
        let address = jsonrpc::run_result(&result)?;
        if let Some(space) = space {
            if let Some(job) =
                adopted_tab::Job::after_spawn(&self.env, &result, &address, space, started)
            {
                let mut naming = self
                    .naming
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                while naming.try_join_next().is_some() {}
                naming.spawn(job.run());
            }
        }
        Ok(term_id(&address))
    }

    async fn attach(&self, id: &TermId, opts: AttachOptions) -> BackendResult<Box<dyn Attachment>> {
        let address = self.resolve(id)?;
        #[cfg(feature = "test-support")]
        let _opening = self.env.control.opening();
        let params = OpenParams {
            address: &address,
            size: (opts.cols, opts.rows),
            display: &opts.display,
            history: opts.history,
            resumed: opts.resumed,
            watch_only: opts.observe,
        };
        let halves = pair::open(&self.env, &params)
            .await
            .map_err(|error| match error {
                OpenError::Finished | OpenError::NotFound => {
                    BackendError::UnknownTerminal(id.clone())
                }
                OpenError::Failed(error) => error,
            })?;
        Ok(Box::new(attachment::start(
            Arc::clone(&self.env),
            &address,
            &opts,
            halves,
        )))
    }

    async fn kill(&self, id: &TermId) -> BackendResult<()> {
        let address = self.resolve(id)?;
        killed(
            self.call("terminal.kill", json!({"terminal": address}))
                .await,
            id,
        )
    }

    async fn remove(&self, id: &TermId) -> BackendResult<()> {
        let address = self.resolve(id)?;
        removed(
            self.call("terminal.rm", json!({"terminal": address})).await,
            id,
        )
    }

    async fn rename(&self, id: &TermId, name: Option<&str>) -> BackendResult<()> {
        let address = self.resolve(id)?;
        // An empty value removes the label.
        let labels = json!({ NAME_LABEL: name.unwrap_or_default() });
        match self
            .call(
                "terminal.label",
                json!({"terminal": address, "labels": labels}),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(CallError::Rpc(error)) => Err(error.to_backend_error(id)),
            Err(error) => Err(error.to_failure()),
        }
    }

    async fn send_prompt(&self, id: &TermId, text: &str) -> BackendResult<PromptOutcome> {
        if !self.env.prompt_delivery {
            return Err(BackendError::InvalidRequest(
                "this herdr-core has no terminal.send".to_string(),
            ));
        }
        let address = self.resolve(id)?;
        send::outcome(
            self.call_within(
                "terminal.send",
                send::params(&address, text),
                self.env.config.send_timeout,
            )
            .await,
            id,
        )
    }

    async fn cursor_row(&self, id: &TermId) -> BackendResult<Option<CursorRow>> {
        let address = self.resolve(id)?;
        look::cursor_row(&self.env, &address, id).await
    }

    async fn foreground(&self, id: &TermId) -> BackendResult<Option<Foreground>> {
        let address = self.resolve(id)?;
        let listed =
            tokio::time::timeout(FOREGROUND_TIMEOUT, self.call("terminal.list", json!({})))
                .await
                .map_err(|_| BackendError::Failed("terminal.list timed out".to_string()))?
                .map_err(|error| error.to_failure())?;
        jsonrpc::foreground_result(&listed, &address)
    }

    async fn put_file(&self, id: &TermId, name: &str, bytes: &[u8]) -> BackendResult<PutResult> {
        if !self.env.file_put {
            return Err(BackendError::InvalidRequest(
                "this herdr-core has no terminal.put".to_string(),
            ));
        }
        let address = self.resolve(id)?;
        put::outcome(
            self.call_within(
                "terminal.put",
                put::params(&address, name, bytes),
                self.env.config.put_timeout,
            )
            .await,
            id,
            bytes.len() as u64,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::Instant;

    use combine_protocol::Display;
    use futures::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{UnixListener, UnixStream};
    use tokio::task::JoinHandle;

    use super::*;

    fn backend(features: &[&str]) -> HerdrCoreBackend {
        backend_with(features, &[])
    }

    fn backend_with(features: &[&str], methods: &[&str]) -> HerdrCoreBackend {
        let hello = Hello {
            version: "0.1.21".to_string(),
            features: features.iter().map(|f| f.to_string()).collect(),
            methods: methods.iter().map(|m| m.to_string()).collect(),
            core_id: Some("core-a".to_string()),
        };
        HerdrCoreBackend::with_hello(HerdrCoreConfig::new("/nonexistent.sock".into()), hello)
    }

    #[test]
    fn id_is_herdr_core() {
        let backend = backend(&[]);
        assert_eq!(backend.id(), "herdr-core");
        assert_eq!(term_id("t7"), TermId("hc:t7".to_string()));
        assert_eq!(backend.version(), "0.1.21");
    }

    #[test]
    fn capabilities_follow_hello_features() {
        let with = backend(&["automatic_input"]).capabilities();
        assert!(with.automatic_replies);
        assert!(with.ordered_attach && with.byte_credit && with.display_queries);
        assert_eq!(with.initial_credit, 262_144);
        assert!(with.agent_state && !with.resync_signal);
        let without = backend(&["framed"]).capabilities();
        assert!(!without.automatic_replies);
        assert!(without.agent_state && !without.resync_signal);

        let bare = backend_with(&[], &[]).capabilities();
        assert!(!bare.prompt_delivery && !bare.submit_guard);
        let sends = backend_with(&["automatic_input"], &["terminal.send"]).capabilities();
        assert!(sends.prompt_delivery && !sends.submit_guard);
        let other = backend_with(&["submit_guard"], &["terminal.list"]).capabilities();
        assert!(!other.prompt_delivery && other.submit_guard);
        let both = backend_with(&["submit_guard"], &["terminal.send"]).capabilities();
        assert!(both.prompt_delivery && both.submit_guard);

        assert!(!bare.file_put);
        assert!(backend_with(&[], &["terminal.put"]).capabilities().file_put);
        assert!(!sends.file_put);
    }

    #[test]
    fn resolve_accepts_a_local_address() {
        let backend = backend(&[]);
        assert_eq!(
            backend.resolve(&TermId("hc:t7".to_string())),
            Ok("t7".to_string())
        );
    }

    #[test]
    fn resolve_rejects_a_foreign_prefix_and_an_empty_address() {
        let backend = backend(&[]);
        for id in ["fake:t7", "hc:", "t7", ""] {
            let id = TermId(id.to_string());
            assert_eq!(
                backend.resolve(&id),
                Err(BackendError::UnknownTerminal(id.clone()))
            );
        }
    }

    #[test]
    fn resolve_rejects_machine_qualified_ids() {
        let backend = backend(&[]);
        let id = TermId("hc:work/t7".to_string());
        assert_eq!(
            backend.resolve(&id),
            Err(BackendError::RemoteTerminal(id.clone()))
        );
    }

    fn rpc_error(kind: Option<&str>) -> CallError {
        CallError::Rpc(jsonrpc::RpcError {
            code: -32000,
            message: "no".to_string(),
            kind: kind.map(str::to_string),
        })
    }

    #[test]
    fn kill_answers_map_to_backend_results() {
        let id = TermId("hc:t1".to_string());
        assert_eq!(killed(Ok(json!({})), &id), Ok(()));
        assert_eq!(killed(Err(rpc_error(Some("finished"))), &id), Ok(()));
        assert_eq!(
            killed(Err(rpc_error(Some("not_found"))), &id),
            Err(BackendError::UnknownTerminal(id.clone()))
        );
        assert_eq!(
            killed(Err(rpc_error(Some("machine_unknown"))), &id),
            Err(BackendError::RemoteTerminal(id.clone()))
        );
        assert!(matches!(
            killed(Err(rpc_error(None)), &id),
            Err(BackendError::Failed(_))
        ));
        assert!(matches!(
            killed(Err(CallError::Failed("gone".to_string())), &id),
            Err(BackendError::Failed(_))
        ));
    }

    #[test]
    fn remove_answers_map_to_backend_results() {
        let id = TermId("hc:t1".to_string());
        assert_eq!(removed(Ok(json!({})), &id), Ok(()));
        assert_eq!(removed(Err(rpc_error(Some("not_found"))), &id), Ok(()));
        assert_eq!(
            removed(Err(rpc_error(Some("live"))), &id),
            Err(BackendError::StillRunning(id.clone()))
        );
        assert_eq!(
            removed(Err(rpc_error(Some("machine_unknown"))), &id),
            Err(BackendError::RemoteTerminal(id.clone()))
        );
        assert!(matches!(
            removed(Err(rpc_error(Some("unavailable"))), &id),
            Err(BackendError::Failed(_))
        ));
        assert!(matches!(
            removed(Err(rpc_error(None)), &id),
            Err(BackendError::Failed(_))
        ));
        assert!(matches!(
            removed(Err(CallError::Failed("gone".to_string())), &id),
            Err(BackendError::Failed(_))
        ));
    }

    static NEXT_DIR: AtomicU32 = AtomicU32::new(0);

    /// `/tmp/cc-core-<pid>-<n>`, short enough for a socket path, removed on drop.
    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Dir {
            let n = NEXT_DIR.fetch_add(1, Ordering::SeqCst);
            let path = PathBuf::from(format!("/tmp/cc-core-{}-{n}", std::process::id()));
            std::fs::create_dir(&path).expect("scratch directory");
            Dir(path)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A core that answers `hello` with a core id the test can change, and the one call each
    /// test needs. Its connections stay open until `drop_connections`.
    struct ScriptedCore {
        _dir: Dir,
        socket: PathBuf,
        core_id: Arc<Mutex<String>>,
        version: Arc<Mutex<String>>,
        connections: Arc<Mutex<Vec<JoinHandle<()>>>>,
        accept: JoinHandle<()>,
        /// Every request body the core was sent, in arrival order.
        requests: Arc<Mutex<Vec<Value>>>,
        /// `terminal.send` is never answered.
        silent_send: Arc<AtomicBool>,
        /// `terminal.list` is never answered.
        silent_list: Arc<AtomicBool>,
    }

    impl ScriptedCore {
        fn start(core_id: &str) -> ScriptedCore {
            let dir = Dir::new();
            let socket = dir.0.join("core.sock");
            let listener = UnixListener::bind(&socket).expect("bind");
            let core_id = Arc::new(Mutex::new(core_id.to_string()));
            let version = Arc::new(Mutex::new("0.1.21".to_string()));
            let connections = Arc::new(Mutex::new(Vec::new()));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let silent_send = Arc::new(AtomicBool::new(false));
            let silent_list = Arc::new(AtomicBool::new(false));
            let accept = tokio::spawn({
                let core_id = Arc::clone(&core_id);
                let version = Arc::clone(&version);
                let connections = Arc::clone(&connections);
                let requests = Arc::clone(&requests);
                let silent_send = Arc::clone(&silent_send);
                let silent_list = Arc::clone(&silent_list);
                async move {
                    while let Ok((stream, _)) = listener.accept().await {
                        let id = core_id.lock().expect("core id").clone();
                        let connection = tokio::spawn(serve(
                            stream,
                            id,
                            version.lock().expect("version").clone(),
                            Arc::clone(&requests),
                            Arc::clone(&silent_send),
                            Arc::clone(&silent_list),
                        ));
                        connections.lock().expect("connections").push(connection);
                    }
                }
            });
            ScriptedCore {
                _dir: dir,
                socket,
                core_id,
                version,
                connections,
                accept,
                requests,
                silent_send,
                silent_list,
            }
        }

        fn config(&self) -> HerdrCoreConfig {
            let mut config = HerdrCoreConfig::new(self.socket.clone());
            config.reopen_attempts = 3;
            config.reopen_interval = Duration::from_millis(20);
            config
        }

        fn become_core(&self, id: &str) {
            *self.core_id.lock().expect("core id") = id.to_string();
        }

        fn drop_connections(&self) {
            for connection in self.connections.lock().expect("connections").drain(..) {
                connection.abort();
            }
        }
    }

    impl Drop for ScriptedCore {
        fn drop(&mut self) {
            self.accept.abort();
            self.drop_connections();
        }
    }

    async fn serve(
        mut stream: UnixStream,
        core_id: String,
        version: String,
        requests: Arc<Mutex<Vec<Value>>>,
        silent_send: Arc<AtomicBool>,
        silent_list: Arc<AtomicBool>,
    ) {
        let mut byte = [0u8; 1];
        while stream.read_exact(&mut byte).await.is_ok() && byte[0] != b'\n' {}
        let hello = json!({
            "jsonrpc": "2.0",
            "id": 0,
            "result": {
                "generation": 1,
                "version": version,
                "framed": true,
                "core": {"id": core_id, "name": "scripted"},
                "methods": [
                    "terminal.attach", "terminal.list", "terminal.run", "terminal.kill",
                    "events.subscribe", "terminal.send"
                ],
                "features": [],
            }
        });
        let mut line = hello.to_string().into_bytes();
        line.push(b'\n');
        if stream.write_all(&line).await.is_err() {
            return;
        }
        loop {
            let mut header = [0u8; frame::HEADER_LEN];
            if stream.read_exact(&mut header).await.is_err() {
                return;
            }
            let length = u32::from_le_bytes([header[5], header[6], header[7], header[8]]);
            let mut body = vec![0u8; length as usize];
            if stream.read_exact(&mut body).await.is_err() {
                return;
            }
            let Ok(request) = serde_json::from_slice::<Value>(&body) else {
                return;
            };
            requests.lock().expect("requests").push(request.clone());
            let result = match request["method"].as_str() {
                Some("terminal.send") if silent_send.load(Ordering::SeqCst) => continue,
                Some("terminal.list") if silent_list.load(Ordering::SeqCst) => continue,
                Some("terminal.send") => json!({"turn": 4, "status": "idle", "started": true}),
                Some("terminal.put") => json!({"path": "/scratch/files/t7/a.png", "bytes": 3}),
                Some("terminal.list") => json!({"terminals": []}),
                _ => json!({"seq": 0, "terminals": []}),
            };
            let reply = json!({"jsonrpc": "2.0", "id": request["id"], "result": result});
            if stream
                .write_all(&frame::rpc(reply.to_string().as_bytes()))
                .await
                .is_err()
            {
                return;
            }
        }
    }

    fn display() -> Display {
        Display {
            foreground: "#ffffff".to_string(),
            background: "#000000".to_string(),
            cursor_color: "#ffffff".to_string(),
            cell_width: 9,
            cell_height: 18,
        }
    }

    async fn connected(core: &ScriptedCore) -> HerdrCoreBackend {
        HerdrCoreBackend::connect(core.config())
            .await
            .expect("connect")
    }

    /// The list of terminals is empty before and after, so nothing else is told.
    #[tokio::test]
    async fn a_core_that_comes_back_as_another_release_is_told_of() {
        let core = ScriptedCore::start("core-a");
        let backend = connected(&core).await;
        let mut watch = backend.watch().await.expect("watch");
        *core.version.lock().expect("version") = "0.1.22".to_string();
        // Another connection may see the new release before the watch does.
        backend.list().await.expect("list");
        core.drop_connections();
        let told = tokio::time::timeout(Duration::from_secs(10), watch.next()).await;
        assert_eq!(told.expect("told in time"), Some(TermEvent::OtherRelease));
        assert_eq!(backend.core_version().as_deref(), Some("0.1.22"));

        // The same release again is no news.
        core.drop_connections();
        let told = tokio::time::timeout(Duration::from_millis(300), watch.next()).await;
        assert!(told.is_err(), "{told:?}");
    }

    #[tokio::test]
    async fn remove_and_kill_reject_remote_and_foreign_ids_before_any_call() {
        let core = ScriptedCore::start("core-a");
        let hello = Hello {
            version: "0.1.21".to_string(),
            features: Vec::new(),
            methods: Vec::new(),
            core_id: Some("core-a".to_string()),
        };
        let backend = HerdrCoreBackend::with_hello(core.config(), hello);
        let remote = TermId("hc:work/t7".to_string());
        let foreign = TermId("fake:t7".to_string());
        assert_eq!(
            backend.remove(&remote).await,
            Err(BackendError::RemoteTerminal(remote.clone()))
        );
        assert_eq!(
            backend.kill(&remote).await,
            Err(BackendError::RemoteTerminal(remote.clone()))
        );
        assert_eq!(
            backend.remove(&foreign).await,
            Err(BackendError::UnknownTerminal(foreign.clone()))
        );
        assert_eq!(
            backend.kill(&foreign).await,
            Err(BackendError::UnknownTerminal(foreign.clone()))
        );
        assert!(core.connections.lock().expect("connections").is_empty());
        assert_eq!(backend.remove(&TermId("hc:t7".to_string())).await, Ok(()));
        assert_eq!(core.connections.lock().expect("connections").len(), 1);
    }

    fn sending_backend(core: &ScriptedCore) -> HerdrCoreBackend {
        let hello = Hello {
            version: "0.1.21".to_string(),
            features: Vec::new(),
            methods: vec!["terminal.send".to_string()],
            core_id: Some("core-a".to_string()),
        };
        HerdrCoreBackend::with_hello(core.config(), hello)
    }

    #[tokio::test]
    async fn send_prompt_sends_terminal_send_with_text_only_on_its_own_connection() {
        let core = ScriptedCore::start("core-a");
        let backend = sending_backend(&core);
        let id = TermId("hc:t7".to_string());
        assert_eq!(
            backend.send_prompt(&id, "one\ntwo").await,
            Ok(PromptOutcome::Sent { turn: 4 })
        );
        assert_eq!(core.connections.lock().expect("connections").len(), 1);
        let requests = core.requests.lock().expect("requests");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["method"], "terminal.send");
        assert_eq!(
            requests[0]["params"],
            json!({"terminal": "t7", "text": "one\ntwo"})
        );
    }

    #[tokio::test]
    async fn send_prompt_rejects_remote_and_foreign_ids_before_any_call() {
        let core = ScriptedCore::start("core-a");
        let backend = sending_backend(&core);
        let remote = TermId("hc:work/t7".to_string());
        let foreign = TermId("fake:t7".to_string());
        assert_eq!(
            backend.send_prompt(&remote, "hi").await,
            Err(BackendError::RemoteTerminal(remote.clone()))
        );
        assert_eq!(
            backend.send_prompt(&foreign, "hi").await,
            Err(BackendError::UnknownTerminal(foreign.clone()))
        );
        assert!(core.connections.lock().expect("connections").is_empty());
    }

    #[tokio::test]
    async fn send_prompt_without_terminal_send_is_invalid_request_and_calls_nothing() {
        let core = ScriptedCore::start("core-a");
        let hello = Hello {
            version: "0.1.21".to_string(),
            features: Vec::new(),
            methods: Vec::new(),
            core_id: Some("core-a".to_string()),
        };
        let backend = HerdrCoreBackend::with_hello(core.config(), hello);
        let result = backend
            .send_prompt(&TermId("hc:t7".to_string()), "hi")
            .await;
        assert!(
            matches!(result, Err(BackendError::InvalidRequest(_))),
            "{result:?}"
        );
        assert!(core.connections.lock().expect("connections").is_empty());
    }

    fn putting_backend(core: &ScriptedCore, methods: &[&str]) -> HerdrCoreBackend {
        let hello = Hello {
            version: "0.1.23".to_string(),
            features: Vec::new(),
            methods: methods.iter().map(|m| m.to_string()).collect(),
            core_id: Some("core-a".to_string()),
        };
        HerdrCoreBackend::with_hello(core.config(), hello)
    }

    #[tokio::test]
    async fn put_file_sends_terminal_put_on_its_own_connection() {
        let core = ScriptedCore::start("core-a");
        let backend = putting_backend(&core, &["terminal.put"]);
        let id = TermId("hc:t7".to_string());
        assert_eq!(
            backend.put_file(&id, "combine-paste-1.png", b"foo").await,
            Ok(PutResult {
                path: "/scratch/files/t7/a.png".to_string(),
                bytes: 3
            })
        );
        assert_eq!(core.connections.lock().expect("connections").len(), 1);
        let requests = core.requests.lock().expect("requests");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["method"], "terminal.put");
        assert_eq!(
            requests[0]["params"],
            json!({"terminal": "t7", "name": "combine-paste-1.png", "data": "Zm9v"})
        );
    }

    #[tokio::test]
    async fn put_file_without_the_capability_or_for_a_remote_id_calls_nothing() {
        let core = ScriptedCore::start("core-a");
        let without = putting_backend(&core, &["terminal.send"]);
        let result = without
            .put_file(&TermId("hc:t7".to_string()), "a.png", b"x")
            .await;
        assert!(
            matches!(result, Err(BackendError::InvalidRequest(_))),
            "{result:?}"
        );
        let with = putting_backend(&core, &["terminal.put"]);
        let remote = TermId("hc:work/t7".to_string());
        assert_eq!(
            with.put_file(&remote, "a.png", b"x").await,
            Err(BackendError::RemoteTerminal(remote.clone()))
        );
        assert!(core.connections.lock().expect("connections").is_empty());
    }

    #[tokio::test]
    async fn send_prompt_times_out_as_failed() {
        let core = ScriptedCore::start("core-a");
        core.silent_send.store(true, Ordering::SeqCst);
        let mut config = core.config();
        config.send_timeout = Duration::from_millis(200);
        let hello = Hello {
            version: "0.1.21".to_string(),
            features: Vec::new(),
            methods: vec!["terminal.send".to_string()],
            core_id: Some("core-a".to_string()),
        };
        let backend = HerdrCoreBackend::with_hello(config, hello);
        let result = backend
            .send_prompt(&TermId("hc:t7".to_string()), "hi")
            .await;
        assert!(matches!(result, Err(BackendError::Failed(_))), "{result:?}");
    }

    #[test]
    fn foreground_gives_up_after_its_limit() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let core = ScriptedCore::start("core-a");
            core.silent_list.store(true, Ordering::SeqCst);
            let backend = connected(&core).await;
            let started = Instant::now();
            let result = backend.foreground(&TermId("hc:t7".to_string())).await;
            let waited = started.elapsed();
            assert!(matches!(result, Err(BackendError::Failed(_))), "{result:?}");
            assert!(
                (FOREGROUND_TIMEOUT..2 * FOREGROUND_TIMEOUT).contains(&waited),
                "{waited:?}"
            );
        });
    }

    #[tokio::test]
    async fn instance_is_the_core_id_at_start() {
        let core = ScriptedCore::start("core-a");
        let backend = connected(&core).await;
        assert_eq!(backend.instance().as_deref(), Some("core-a"));
        assert_eq!(backend.list().await, Ok(Vec::new()));
    }

    #[tokio::test]
    async fn call_refuses_another_core_without_retrying() {
        let core = ScriptedCore::start("core-a");
        let backend = connected(&core).await;
        core.become_core("core-b");
        let started = Instant::now();
        let result = backend.list().await;
        assert!(matches!(result, Err(BackendError::Failed(_))), "{result:?}");
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(backend.instance().as_deref(), Some("core-a"));
    }

    #[tokio::test]
    async fn attach_half_refuses_another_core() {
        let core = ScriptedCore::start("core-a");
        let backend = connected(&core).await;
        core.become_core("core-b");
        let display = display();
        let params = OpenParams {
            address: "t1",
            size: (80, 24),
            display: &display,
            history: 0,
            resumed: false,
            watch_only: false,
        };
        let opened = pair::open(&backend.env, &params).await;
        let Err(OpenError::Failed(BackendError::Failed(message))) = opened else {
            panic!("the open must fail");
        };
        assert!(message.contains("another core"), "{message}");
    }

    #[tokio::test]
    async fn the_watch_ends_when_it_resubscribes_to_another_core() {
        let core = ScriptedCore::start("core-a");
        let backend = connected(&core).await;
        let mut stream = backend.watch().await.expect("watch");
        core.become_core("core-b");
        core.drop_connections();
        let next = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("the stream ends");
        assert!(next.is_none(), "{next:?}");
    }

    #[tokio::test]
    async fn the_watch_survives_the_same_core_reconnecting() {
        let core = ScriptedCore::start("core-a");
        let backend = connected(&core).await;
        let mut stream = backend.watch().await.expect("watch");
        core.drop_connections();
        let next = tokio::time::timeout(Duration::from_millis(300), stream.next()).await;
        assert!(next.is_err(), "the stream stays open: {next:?}");
    }
}
