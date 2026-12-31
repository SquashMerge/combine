#![allow(dead_code)]
//! Test support for the panels in the daemon: [`PanelRig`], the shared in-process server
//! (`combined::testing::PanelServer`) with the panel API's helpers, file stores that let an
//! outside write land or a read stall at a chosen moment, and polls that never block the
//! runtime driving the server.

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::ops::{Deref, DerefMut};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use combine_protocol::{
    read_message, write_message, Attach, AttachRequestOptions, AttachmentId, ClientMessage,
    DaemonMessage, Display, ErrorCode, GetPanelResult, Input, Layout, Panels, RequestId, TermId,
    WatchLayout,
};
use combine_protocol::{PanelState, Renderer};
use combined::adapters::fs::file_store::FsFileStore;
use combined::core::{PanelApiError, PanelCreate, PanelTiming, PanelView, PANELS_LOADING};
use combined::model::{Lifetime, PanelBody, SpaceId};
use combined::ports::{
    DirListing, FileChange, FileStore, StoreError, StoreRevision, StoredFile, WriteOutcome,
};
use combined::rpc::ServeOptions;
use combined::testing::{FakeConfig, MemoryFileStore};
use futures::stream::{BoxStream, StreamExt};

#[allow(unused_imports)]
pub use combined::testing::{
    attach, launch, read_until_tail, AuditLog, PanelServer, PanelServerConfig, TestDiagramCheck,
    ANSWER_WAIT, START_WALL_MS, TEST_TIMING,
};

use crate::daemon_support::{connect_and_never_read, wait_until, WireClient};

/// When a [`RacingStore`] hook fires relative to the read it hangs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Race {
    /// The outside write lands first, so the read sees it.
    BeforeCompare,
    /// The read sees the old file and the outside write lands right after it.
    AfterCompare,
}

struct Hook {
    space: SpaceId,
    path: String,
    when: Race,
    bytes: Vec<u8>,
}

/// Writes a file as someone outside the daemon would.
type OutsideWrite = Box<dyn Fn(&SpaceId, &str, Vec<u8>) + Send + Sync>;

/// Whether `pattern`, in which one `*` stands for any text, names `path`.
fn names(pattern: &str, path: &str) -> bool {
    match pattern.split_once('*') {
        Some((before, after)) => path
            .strip_prefix(before)
            .is_some_and(|rest| rest.ends_with(after)),
        None => pattern == path,
    }
}

/// A file store with a one-shot hook: on the next read of a path it writes outside, as someone
/// else would, either just before or just after the read. It wraps a [`MemoryFileStore`]
/// ([`RacingStore::new`]) or the real [`FsFileStore`] ([`RacingStore::on_disk`]).
pub struct RacingStore {
    inner: Arc<dyn FileStore>,
    outside: OutsideWrite,
    hook: Mutex<Option<Hook>>,
}

impl RacingStore {
    pub fn new(inner: Arc<MemoryFileStore>) -> RacingStore {
        let memory = Arc::clone(&inner);
        RacingStore {
            inner,
            outside: Box::new(move |space, path, bytes| memory.write_outside(space, path, bytes)),
            hook: Mutex::new(None),
        }
    }

    /// The real file store; an outside write goes straight to `<space>/.workspace/<path>`.
    pub fn on_disk() -> RacingStore {
        RacingStore {
            inner: Arc::new(FsFileStore::new()),
            outside: Box::new(|space, path, bytes| {
                let file = Path::new(&space.0).join(".workspace").join(path);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(&file, bytes).unwrap();
            }),
            hook: Mutex::new(None),
        }
    }

    /// The next read of `path` in `space` writes `bytes` outside, `when` told. The hook then
    /// goes. One `*` in `path` stands for any name, such as the ID the daemon gives a panel.
    pub fn arm(&self, space: &SpaceId, path: &str, when: Race, bytes: Vec<u8>) {
        *self.hook.lock().unwrap_or_else(PoisonError::into_inner) = Some(Hook {
            space: space.clone(),
            path: path.to_string(),
            when,
            bytes,
        });
    }

    /// Whether the hook is still waiting for its read.
    pub fn armed(&self) -> bool {
        self.hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    fn take_hook(&self, space: &SpaceId, path: &str) -> Option<Hook> {
        let mut hook = self.hook.lock().unwrap_or_else(PoisonError::into_inner);
        if hook
            .as_ref()
            .is_some_and(|hook| &hook.space == space && names(&hook.path, path))
        {
            hook.take()
        } else {
            None
        }
    }
}

#[async_trait]
impl FileStore for RacingStore {
    async fn read(
        &self,
        space: &SpaceId,
        path: &str,
        max_bytes: usize,
    ) -> Result<Option<StoredFile>, StoreError> {
        let hook = self.take_hook(space, path);
        if let Some(hook) = hook
            .as_ref()
            .filter(|hook| hook.when == Race::BeforeCompare)
        {
            (self.outside)(space, path, hook.bytes.clone());
        }
        let read = self.inner.read(space, path, max_bytes).await;
        if let Some(hook) = hook.filter(|hook| hook.when == Race::AfterCompare) {
            (self.outside)(space, path, hook.bytes);
        }
        read
    }

    async fn write(
        &self,
        space: &SpaceId,
        path: &str,
        bytes: Vec<u8>,
    ) -> Result<WriteOutcome, StoreError> {
        self.inner.write(space, path, bytes).await
    }

    async fn write_project(
        &self,
        space: &SpaceId,
        path: &str,
        bytes: Vec<u8>,
    ) -> Result<WriteOutcome, StoreError> {
        self.inner.write_project(space, path, bytes).await
    }

    async fn remove_file(&self, space: &SpaceId, path: &str) -> Result<(), StoreError> {
        self.inner.remove_file(space, path).await
    }

    async fn remove_dir(&self, space: &SpaceId, path: &str) -> Result<(), StoreError> {
        self.inner.remove_dir(space, path).await
    }

    async fn revision(&self, space: &SpaceId) -> Result<StoreRevision, StoreError> {
        self.inner.revision(space).await
    }

    async fn list_dir(
        &self,
        space: &SpaceId,
        path: &str,
        max_entries: usize,
    ) -> Result<Option<DirListing>, StoreError> {
        self.inner.list_dir(space, path, max_entries).await
    }

    async fn watch(&self, space: &SpaceId) -> Result<(), StoreError> {
        self.inner.watch(space).await
    }

    async fn unwatch(&self, space: &SpaceId) {
        self.inner.unwatch(space).await;
    }

    fn changes(&self) -> BoxStream<'static, FileChange> {
        self.inner.changes()
    }
}

/// A file store call a [`StallingStore`] saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreOp {
    Read(String),
    List(String),
    Write(String, Vec<u8>),
    Remove(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StallKind {
    Read,
    List,
    Write,
    Landed,
    Watch,
    Unwatch,
}

struct StallSlot {
    kind: StallKind,
    space: SpaceId,
    path: String,
    release: mpsc::Receiver<()>,
}

/// Frees the call a [`StallingStore`] is holding when it is released or dropped.
pub struct Stall {
    release: Option<mpsc::Sender<()>>,
}

impl Stall {
    pub fn release(mut self) {
        self.release.take();
    }
}

/// A file store, mostly a [`MemoryFileStore`], whose next read or listing of a chosen path blocks its thread, with a
/// record of every call it saw.
pub struct StallingStore {
    inner: Arc<dyn FileStore>,
    slots: Mutex<Vec<StallSlot>>,
    entered: AtomicBool,
    log: Mutex<Vec<StoreOp>>,
    muted: Arc<AtomicBool>,
    delivered: Arc<Mutex<Vec<String>>>,
}

impl StallingStore {
    pub fn new<S: FileStore + 'static>(inner: Arc<S>) -> StallingStore {
        StallingStore {
            inner,
            slots: Mutex::new(Vec::new()),
            entered: AtomicBool::new(false),
            log: Mutex::new(Vec::new()),
            muted: Arc::new(AtomicBool::new(false)),
            delivered: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// The next `read` of `path` in `space` blocks in `recv`, not awaiting, until the returned
    /// guard is released or dropped. One `*` in `path` stands for any name, here and below.
    pub fn stall(&self, space: &SpaceId, path: &str) -> Stall {
        self.arm_stall(StallKind::Read, space, path)
    }

    /// As [`StallingStore::stall`], for the next `list_dir`.
    pub fn stall_list(&self, space: &SpaceId, path: &str) -> Stall {
        self.arm_stall(StallKind::List, space, path)
    }

    /// As [`StallingStore::stall`], for the next `write`. `write_project` is never stalled.
    pub fn stall_write(&self, space: &SpaceId, path: &str) -> Stall {
        self.arm_stall(StallKind::Write, space, path)
    }

    /// As [`StallingStore::stall_write`], but the write lands first: the file holds the new
    /// bytes while the call is held, and its outcome comes back on release.
    pub fn stall_after_write(&self, space: &SpaceId, path: &str) -> Stall {
        self.arm_stall(StallKind::Landed, space, path)
    }

    /// From now on, the changes the store reports are dropped, as if the watcher hadn't
    /// delivered them yet. A daemon write's own echo is dropped too.
    pub fn mute_changes(&self) {
        self.muted.store(true, Ordering::SeqCst);
    }

    /// As [`StallingStore::stall`], for the next `watch` of `space`. The held watch hasn't reached
    /// the memory store, so its watch count doesn't move until it is released.
    pub fn stall_watch(&self, space: &SpaceId) -> Stall {
        self.arm_stall(StallKind::Watch, space, "")
    }

    /// As [`StallingStore::stall_watch`], for the next `unwatch` of `space`.
    pub fn stall_unwatch(&self, space: &SpaceId) -> Stall {
        self.arm_stall(StallKind::Unwatch, space, "")
    }

    fn arm_stall(&self, kind: StallKind, space: &SpaceId, path: &str) -> Stall {
        let (release, wait) = mpsc::channel();
        self.entered.store(false, Ordering::SeqCst);
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(StallSlot {
                kind,
                space: space.clone(),
                path: path.to_string(),
                release: wait,
            });
        Stall {
            release: Some(release),
        }
    }

    /// How many changes of `path` the daemon has taken from the store. The daemon handles a
    /// change in the pass that takes it, before anything it wakes for later.
    pub fn changes_taken(&self, path: &str) -> usize {
        self.delivered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|taken| taken.as_str() == path)
            .count()
    }

    /// Whether a stalled call has started.
    pub fn entered(&self) -> bool {
        self.entered.load(Ordering::SeqCst)
    }

    /// Every read, listing, write and removal so far, in the order the calls started.
    pub fn log(&self) -> Vec<StoreOp> {
        self.log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn record(&self, op: StoreOp) {
        self.log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(op);
    }

    fn block_if_stalled(&self, kind: StallKind, space: &SpaceId, path: &str) {
        let slot = {
            let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            let at = slots.iter().position(|slot| {
                slot.kind == kind && &slot.space == space && names(&slot.path, path)
            });
            at.map(|at| slots.remove(at))
        };
        if let Some(slot) = slot {
            self.entered.store(true, Ordering::SeqCst);
            let _ = slot.release.recv();
        }
    }
}

#[async_trait]
impl FileStore for StallingStore {
    async fn read(
        &self,
        space: &SpaceId,
        path: &str,
        max_bytes: usize,
    ) -> Result<Option<StoredFile>, StoreError> {
        self.record(StoreOp::Read(path.to_string()));
        self.block_if_stalled(StallKind::Read, space, path);
        self.inner.read(space, path, max_bytes).await
    }

    async fn write(
        &self,
        space: &SpaceId,
        path: &str,
        bytes: Vec<u8>,
    ) -> Result<WriteOutcome, StoreError> {
        self.record(StoreOp::Write(path.to_string(), bytes.clone()));
        self.block_if_stalled(StallKind::Write, space, path);
        let outcome = self.inner.write(space, path, bytes).await;
        self.block_if_stalled(StallKind::Landed, space, path);
        outcome
    }

    async fn write_project(
        &self,
        space: &SpaceId,
        path: &str,
        bytes: Vec<u8>,
    ) -> Result<WriteOutcome, StoreError> {
        self.record(StoreOp::Write(path.to_string(), bytes.clone()));
        self.inner.write_project(space, path, bytes).await
    }

    async fn remove_file(&self, space: &SpaceId, path: &str) -> Result<(), StoreError> {
        self.record(StoreOp::Remove(path.to_string()));
        self.inner.remove_file(space, path).await
    }

    async fn remove_dir(&self, space: &SpaceId, path: &str) -> Result<(), StoreError> {
        self.record(StoreOp::Remove(path.to_string()));
        self.inner.remove_dir(space, path).await
    }

    async fn revision(&self, space: &SpaceId) -> Result<StoreRevision, StoreError> {
        self.inner.revision(space).await
    }

    async fn list_dir(
        &self,
        space: &SpaceId,
        path: &str,
        max_entries: usize,
    ) -> Result<Option<DirListing>, StoreError> {
        self.record(StoreOp::List(path.to_string()));
        self.block_if_stalled(StallKind::List, space, path);
        self.inner.list_dir(space, path, max_entries).await
    }

    async fn watch(&self, space: &SpaceId) -> Result<(), StoreError> {
        self.block_if_stalled(StallKind::Watch, space, "");
        self.inner.watch(space).await
    }

    async fn unwatch(&self, space: &SpaceId) {
        self.block_if_stalled(StallKind::Unwatch, space, "");
        self.inner.unwatch(space).await;
    }

    fn served_panels(&self, space: &SpaceId, ids: &[String]) {
        self.inner.served_panels(space, ids);
    }

    fn changes(&self) -> BoxStream<'static, FileChange> {
        let muted = Arc::clone(&self.muted);
        let delivered = Arc::clone(&self.delivered);
        self.inner
            .changes()
            .filter(move |change| {
                let deliver = !muted.load(Ordering::SeqCst);
                if deliver {
                    delivered
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(change.path.clone());
                }
                std::future::ready(deliver)
            })
            .boxed()
    }
}

/// A [`PanelServer`] with the panel API's helpers: the project folder's panels are made, read
/// and counted through it. `restart` keeps the data dir and every store.
pub struct PanelRig {
    inner: PanelServer,
}

impl Deref for PanelRig {
    type Target = PanelServer;

    fn deref(&self) -> &PanelServer {
        &self.inner
    }
}

impl DerefMut for PanelRig {
    fn deref_mut(&mut self) -> &mut PanelServer {
        &mut self.inner
    }
}

impl PanelRig {
    pub fn new() -> PanelRig {
        PanelRig::with_timing(TEST_TIMING)
    }

    pub fn with_timing(timing: PanelTiming) -> PanelRig {
        PanelRig {
            inner: PanelServer::start(PanelServerConfig {
                timing,
                ..PanelServerConfig::default()
            }),
        }
    }

    /// A rig whose file store is a [`RacingStore`] over the rig's memory store.
    pub fn racing() -> (PanelRig, Arc<RacingStore>) {
        PanelRig::racing_with(ServeOptions::default())
    }

    /// A rig whose file store is a [`StallingStore`] over the rig's memory store.
    pub fn stalling() -> (PanelRig, Arc<StallingStore>) {
        PanelRig::stalling_with(PanelServerConfig::default())
    }

    /// [`PanelRig::stalling`], built from `config`, whose `served` store is replaced.
    pub fn stalling_with(config: PanelServerConfig) -> (PanelRig, Arc<StallingStore>) {
        let store = Arc::new(MemoryFileStore::new());
        let stalling = Arc::new(StallingStore::new(Arc::clone(&store)));
        let served: Arc<dyn FileStore> = stalling.clone();
        let mut inner = PanelServer::start(PanelServerConfig {
            served: Some(served),
            ..config
        });
        inner.store = store;
        (PanelRig { inner }, stalling)
    }

    /// A rig built from `config`.
    pub fn with_config(config: PanelServerConfig) -> PanelRig {
        PanelRig {
            inner: PanelServer::start(config),
        }
    }

    /// [`PanelRig::with_config`] on a fake backend built from `backend`.
    pub fn with_config_and_backend(config: PanelServerConfig, backend: FakeConfig) -> PanelRig {
        PanelRig {
            inner: PanelServer::start_with_backend(config, backend),
        }
    }

    /// A rig serving with `options`.
    pub fn with_options(options: ServeOptions) -> PanelRig {
        PanelRig {
            inner: PanelServer::start(PanelServerConfig {
                options,
                ..PanelServerConfig::default()
            }),
        }
    }

    /// [`PanelRig::racing`], serving with `options`.
    pub fn racing_with(options: ServeOptions) -> (PanelRig, Arc<RacingStore>) {
        // The server's own memory store goes unused when a served store is given, so the field
        // is pointed at the one the racing store wraps.
        let store = Arc::new(MemoryFileStore::new());
        let racing = Arc::new(RacingStore::new(Arc::clone(&store)));
        let served: Arc<dyn FileStore> = racing.clone();
        let mut inner = PanelServer::start(PanelServerConfig {
            served: Some(served),
            options,
            ..PanelServerConfig::default()
        });
        inner.store = store;
        (PanelRig { inner }, racing)
    }

    /// [`PanelRig::racing_with`] on the real file store, so the space's files are on disk. The
    /// rig's memory store is unused; read the files under [`PanelRig::space`] directly.
    pub fn racing_on_disk(options: ServeOptions) -> (PanelRig, Arc<RacingStore>) {
        let racing = Arc::new(RacingStore::on_disk());
        let served: Arc<dyn FileStore> = racing.clone();
        let inner = PanelServer::start(PanelServerConfig {
            served: Some(served),
            options,
            ..PanelServerConfig::default()
        });
        (PanelRig { inner }, racing)
    }

    /// A client of the running server.
    pub fn client(&self) -> WireClient {
        WireClient::open(&self.socket).0
    }

    pub fn create(&self, create: PanelCreate) -> Result<PanelView, PanelApiError> {
        self.panels.create(&self.space, create)
    }

    /// The panel as `get` shows it, with its served source.
    pub fn get(&self, id: &str) -> Result<(PanelView, String), PanelApiError> {
        self.panels.get(&self.space, id)
    }

    /// Waits for the panel to be in `state` and returns it with its source.
    pub fn wait_state(&self, id: &str, state: PanelState) -> (PanelView, String) {
        let mut last = None;
        let reached = wait_until(ANSWER_WAIT, || {
            last = Some(self.get(id));
            matches!(&last, Some(Ok((view, _))) if view.state == state)
        });
        assert!(reached, "{id} never reached {state:?}; it is {last:?}");
        last.unwrap().unwrap()
    }

    /// The IDs of the space's panels, sorted.
    pub fn list_ids(&self) -> Vec<String> {
        let list = self.panels.list(&self.space).unwrap();
        let mut ids: Vec<String> = list.panels.into_iter().map(|view| view.id).collect();
        ids.sort();
        ids
    }

    pub fn bytes(&self, path: &str) -> Option<Vec<u8>> {
        self.store.bytes(&self.space, path)
    }

    pub fn write_count(&self, path: &str) -> u64 {
        self.store.write_count(&self.space, path)
    }

    pub fn remove_count(&self, path: &str) -> u64 {
        self.store.remove_count(&self.space, path)
    }

    /// How many times a panel's text has been read for its links.
    pub fn link_reads(&self) -> u64 {
        self.server.stats().link_reads()
    }

    pub fn connections(&self) -> usize {
        self.server.stats().connections()
    }

    /// Waits until a watch of the space is answered with its panels, not with `the space's
    /// panels are loading`: the daemon has listed the space's panels and accepted its first
    /// plugin lockfile reply and host trust snapshot (SPEC.md, Selection contract, Initial
    /// load). Later re-reads never bring that state back. A client of its own watches and is
    /// closed.
    pub fn wait_panels_served(&self) {
        let mut client = self.client();
        let (_, mut panels) = watch_panels(&mut client, &self.space, 1);
        while panels.error.as_deref() == Some(PANELS_LOADING) {
            panels =
                next_panels(&client, ANSWER_WAIT).expect("the space's panels were never served");
        }
        assert_eq!(panels.error, None, "{panels:?}");
    }

    /// A create, tried again while the daemon answers that the space is still being read: its
    /// panels (`SpaceLoading`), or, for a plugin panel, its settings and plugin lockfile
    /// (`SelectionLoading`), which the re-read of them after the space's first watch can make
    /// so again once the space has loaded (SPEC.md, MCP errors, `space_loading`). Both refuse
    /// before applying the create and ask the caller to try again.
    pub fn create_when_loaded(&self, create: PanelCreate) -> Result<PanelView, PanelApiError> {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            match self.create(create.clone()) {
                Err(PanelApiError::SpaceLoading | PanelApiError::SelectionLoading)
                    if Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                other => return other,
            }
        }
    }
}

/// A persistent Markdown panel with a daemon-made ID.
pub fn markdown(content: &str) -> PanelCreate {
    PanelCreate {
        id: None,
        lifetime: Lifetime::Persistent,
        body: PanelBody::Static(Renderer::Markdown),
        title: None,
        idempotency_key: None,
        created_by: None,
        placement: None,
        content: content.to_string(),
    }
}

/// A persistent Mermaid panel with a daemon-made ID.
pub fn mermaid(content: &str) -> PanelCreate {
    PanelCreate {
        body: PanelBody::Static(Renderer::Mermaid),
        ..markdown(content)
    }
}

pub fn named(id: &str, create: PanelCreate) -> PanelCreate {
    PanelCreate {
        id: Some(id.to_string()),
        ..create
    }
}

pub fn scratch(create: PanelCreate) -> PanelCreate {
    PanelCreate {
        lifetime: Lifetime::Scratch,
        ..create
    }
}

/// The read count of `path` once it is at least `min` and has not changed for
/// 4 x TEST_TIMING.max_wait_ms (320 ms). Polls every 10 ms, as `wait_until` does, so it never
/// blocks the runtime driving the server under test; panics after [`ANSWER_WAIT`], naming the path.
pub fn settled_read_count(store: &MemoryFileStore, space: &SpaceId, path: &str, min: u64) -> u64 {
    let quiet = Duration::from_millis(4 * TEST_TIMING.max_wait_ms);
    let deadline = Instant::now() + ANSWER_WAIT;
    let mut last = store.read_count(space, path);
    let mut since = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(10));
        let now = store.read_count(space, path);
        if now != last {
            last = now;
            since = Instant::now();
        } else if now >= min && since.elapsed() >= quiet {
            return now;
        }
        assert!(
            Instant::now() < deadline,
            "the read count of {path} never settled at {min} or more; it is {now}"
        );
    }
}

/// Sends `watch_layout` for `space` and returns the `layout` that answers it and the `panels`
/// that follows it at once. Anything between the two fails the test. A client that already
/// watches the space may have pushes from that watch (`layout` and `panels` with no request,
/// `space_plugins`) queued ahead of the answer; they are skipped, since SPEC orders only the
/// answer's own pair (Version 5 messages, `panels`).
pub fn watch_panels(client: &mut WireClient, space: &SpaceId, request: u64) -> (Layout, Panels) {
    let deadline = Instant::now() + ANSWER_WAIT;
    let send = |client: &mut WireClient| {
        client.send(&ClientMessage::WatchLayout(WatchLayout {
            request: RequestId(request),
            space: space.0.clone(),
        }))
    };
    send(client);
    let layout = loop {
        match client.recv() {
            DaemonMessage::Layout(layout) if layout.request.is_some() => break layout,
            DaemonMessage::Layout(Layout { request: None, .. })
            | DaemonMessage::Panels(Panels { request: None, .. })
            | DaemonMessage::SpacePlugins(_) => {}
            // The terminal that made the project a space may not have been seen yet.
            DaemonMessage::Error(error)
                if error.code == ErrorCode::UnknownSpace && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20));
                send(client);
            }
            other => panic!("expected the layout, got {other:?}"),
        }
    };
    assert_eq!(layout.request, Some(RequestId(request)));
    let panels = match client.recv() {
        DaemonMessage::Panels(panels) => panels,
        other => panic!("expected the panels right after the layout, got {other:?}"),
    };
    assert_eq!(panels.request, Some(RequestId(request)));
    (layout, panels)
}

/// Waits past earlier queued pushes for a replacement watch, keeping its answer pair strict.
pub fn rewatch_panels(client: &mut WireClient, space: &SpaceId, request: u64) -> (Layout, Panels) {
    let request = RequestId(request);
    client.send(&ClientMessage::WatchLayout(WatchLayout {
        request,
        space: space.0.clone(),
    }));
    let deadline = Instant::now() + ANSWER_WAIT;
    let layout = loop {
        match client
            .recv_within(deadline.saturating_duration_since(Instant::now()))
            .expect("the replacement watch was not answered")
        {
            DaemonMessage::Layout(layout) if layout.request == Some(request) => break layout,
            DaemonMessage::Error(error) if error.request == Some(request) => panic!("{error:?}"),
            DaemonMessage::Panels(panels) if panels.request == Some(request) => {
                panic!("the replacement panels preceded their layout")
            }
            _ => {}
        }
    };
    let panels = match client
        .recv_within(deadline.saturating_duration_since(Instant::now()))
        .expect("the replacement panels were not answered")
    {
        DaemonMessage::Panels(panels) => panels,
        other => panic!("expected panels immediately after the replacement layout, got {other:?}"),
    };
    assert_eq!(panels.request, Some(request));
    (layout, panels)
}

/// The next `panels` message, skipping any other. `None` when none arrives within `within`.
pub fn next_panels(client: &WireClient, within: Duration) -> Option<Panels> {
    let deadline = Instant::now() + within;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if let DaemonMessage::Panels(panels) = client.recv_within(left)? {
            return Some(panels);
        }
    }
}

/// A client that reads only when asked: until then the daemon's writes to it pile up, and a
/// frame larger than the socket buffers stays partly written.
pub struct PausedClient {
    pub stream: UnixStream,
    space: String,
    /// The byte read to see that the daemon had started writing.
    ahead: Vec<u8>,
}

impl PausedClient {
    /// Connected, watching `space`, with the watch's answer read.
    pub fn watching(rig: &PanelRig, space: &SpaceId) -> PausedClient {
        let stream = connect_and_never_read(&rig.socket);
        stream.set_read_timeout(Some(ANSWER_WAIT)).unwrap();
        let mut client = PausedClient {
            stream,
            space: space.0.clone(),
            ahead: Vec::new(),
        };
        client.send(&[ClientMessage::WatchLayout(WatchLayout {
            request: RequestId(1),
            space: client.space.clone(),
        })]);
        loop {
            if let DaemonMessage::Panels(panels) = client.recv() {
                if panels.request == Some(RequestId(1)) {
                    break;
                }
            }
        }
        client
    }

    /// Attached to `term`, with everything up to `started` and the screen that follows it read.
    pub fn attach(&mut self, term: &TermId) -> AttachmentId {
        self.send(&[ClientMessage::Attach(Attach {
            request: RequestId(2),
            terminal: term.clone(),
            options: AttachRequestOptions {
                cols: 80,
                rows: 24,
                display: Display {
                    foreground: "#d4d4d4".to_string(),
                    background: "#1e1e1e".to_string(),
                    cursor_color: "#ffffff".to_string(),
                    cell_width: 8,
                    cell_height: 16,
                },
                observe: false,
                history: 0,
            },
            instance: None,
        })]);
        let attachment = loop {
            if let DaemonMessage::Attached(attached) = self.recv() {
                break attached.attachment;
            }
        };
        while !matches!(self.recv(), DaemonMessage::Started(_)) {}
        while !matches!(self.recv(), DaemonMessage::Data(_)) {}
        attachment
    }

    /// Sends `messages` and waits, still not reading, until the daemon has taken every one of
    /// them: the key typed after them has reached the terminal `term`.
    pub fn send_and_see_taken(
        &mut self,
        rig: &PanelRig,
        term: &TermId,
        attachment: AttachmentId,
        messages: &[ClientMessage],
    ) {
        let typed = rig.control.typed_input(term).len();
        self.send(messages);
        self.send(&[ClientMessage::Input(Input {
            attachment,
            bytes: b"k".to_vec(),
        })]);
        assert!(wait_until(ANSWER_WAIT, || rig
            .control
            .typed_input(term)
            .len()
            > typed));
    }

    pub fn pull(&self, panel: &str, request: u64, result_id: u64) -> ClientMessage {
        ClientMessage::GetPanelResult(GetPanelResult {
            request: RequestId(request),
            space: self.space.clone(),
            panel: panel.to_owned(),
            result_id,
        })
    }

    /// Sends `messages` in one write.
    pub fn send(&mut self, messages: &[ClientMessage]) {
        let mut bytes = Vec::new();
        for message in messages {
            write_message(&mut bytes, message).unwrap();
        }
        self.stream.write_all(&bytes).unwrap();
        self.stream.flush().unwrap();
    }

    /// Waits, still not reading what follows, until the daemon has written something.
    pub fn wait_for_bytes(&mut self) {
        assert!(self.ahead.is_empty());
        self.stream.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + ANSWER_WAIT;
        let mut byte = [0u8; 1];
        loop {
            match self.stream.read(&mut byte) {
                Ok(1) => break,
                Ok(_) => panic!("the daemon closed the connection"),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "the daemon never wrote");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("{error}"),
            }
        }
        self.stream.set_nonblocking(false).unwrap();
        self.ahead.push(byte[0]);
    }

    pub fn recv(&mut self) -> DaemonMessage {
        let ahead = std::mem::take(&mut self.ahead);
        let mut reader = ahead.as_slice().chain(&self.stream);
        read_message::<DaemonMessage, _>(&mut reader)
            .unwrap()
            .expect("a message")
    }
}
