#![cfg(all(target_os = "macos", feature = "test-support"))]
//! The CLI installs the fixture into an already watched daemon, then that connection uses it.
//! `run-with-core.sh` runs it on a private core; `tools/verify-herdr-core` runs that launcher as a
//! segment of its own and audits the result line this test appends to `contract-results.log`.

use std::env;
use std::fs;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, CreateAndPlace, CreateParams, DaemonMessage, ErrorCode, GetKind, GetPanelResult,
    HostId, PageRequestedOutcome, PanelResult, PanelState, Panels, PluginAvailability, PluginPanel,
    PluginScope, RequestId, RequestPage, ResultAnnouncement, ResultMark, SelectionJson,
    SelectionReason, SelectionSetOutcome, SetSelection, SettingsState, SpacePlugins, TermId,
    TerminalState, WatchLayout, WatchTerminals,
};
use combined::adapters::fs::{
    data_dir::DataDir, file_store::FsFileStore, host_id, host_trust::FsHostTrust,
    scratch_store::FsScratchStore,
};
use combined::adapters::herdr_core::{HerdrCoreBackend, HerdrCoreConfig};
use combined::adapters::loader::DiagramLimits;
use combined::core::{canonical_json, sha256_hex};
use combined::model::{parse_trust_file, plugin_hash, Origin, Scope, SpawnSpec, TrustFile};
use combined::ports::TerminalBackend;
use combined::rpc::ServerStats;
use combined::testing::{WireClient, ANSWER_WAIT};
use combined::wiring::{
    self, backend::BackendChoice, config::HerdrCoreSource, ids::IdReservation, Served,
};
use serde_json::{json, Value};
use tokio::runtime::Runtime;
use tokio::sync::oneshot;
use tokio::time::timeout;

const PLUGIN: &str = "m4-samples";
const PANEL_TYPE: &str = "m4-samples@1/samples";
const KIND: &str = "m4-samples/samples";
const RECORD_TYPE: &str = "m4-samples/samples@1";
const SELECTION: &str = "selected_sample";
const FOLLOWER_TYPE: &str = "m4-samples@1/selection";
const FOLLOWER_KIND: &str = "m4-samples/selection";
const FOLLOWER_RECORD: &str = "m4-samples/selection@1";
/// The case name in the lane's audit (`tools/verify-herdr-core`).
const CASE: &str = "live_install_appends_and_selects";
/// The SPEC.md revision that added this case to the herdr-core run.
const SPEC_REVISION: u32 = 140;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../app/web/test/fixtures/m4-samples")
}

fn helper(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/m4_plugin_kind")
        .join(name)
}

fn input(name: &str) -> String {
    env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| panic!("{name} is required; use the isolated run-with-core.sh launcher"))
}

struct Lane {
    root: PathBuf,
    core: PathBuf,
    pin: String,
}

impl Lane {
    fn from_launcher() -> Self {
        // The keeper takes end-of-file on the lane's descriptor 9 to mean this binary has exited,
        // so no program it starts may hold it.
        // SAFETY: sets a flag on a descriptor number; fails harmlessly when it isn't open.
        unsafe { libc::fcntl(9, libc::F_SETFD, libc::FD_CLOEXEC) };
        assert!(
            !env::vars_os().any(|(name, _)| name.to_string_lossy().starts_with("HC_")),
            "the test must not inherit an hc environment"
        );
        let root = input("COMBINE_M4_ROOT");
        let suffix = root
            .strip_prefix("/tmp/chc.")
            .or_else(|| root.strip_prefix("/private/tmp/chc."))
            .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
            .expect("a fresh short lane root");
        let core = input("COMBINE_M4_CORE_SOCKET");
        assert_eq!(core, format!("{root}/run/herdr-core/c{suffix}.sock"));
        assert!(is_socket(Path::new(&core)));
        let root = PathBuf::from(root);
        for dir in [&root, &root.join("daemon"), &root.join("home")] {
            let metadata = fs::symlink_metadata(dir).unwrap();
            assert!(metadata.is_dir() && metadata.permissions().mode() & 0o777 == 0o700);
        }
        assert_eq!(PathBuf::from(input("HOME")), root.join("home"));
        let pin = input("COMBINE_M4_CORE_ID");
        assert!(pin.len() == 32 && pin.bytes().all(|b| b.is_ascii_hexdigit()));
        let daemon = root.join("daemon");
        assert!(!daemon.join("wire.sock").exists());
        assert!(!daemon.join("trust.json").exists());
        assert!(!daemon.join("plugins").exists());
        // The installer helper's lock, which the launcher waits on before removing the root.
        assert!(fs::symlink_metadata(root.join("install.lock")).is_ok_and(|meta| meta.is_file()));
        let config: Value =
            serde_json::from_slice(&fs::read(daemon.join("daemon.json")).unwrap()).unwrap();
        assert_eq!(
            config,
            json!({
                "version": 1, "backend": "herdr-core", "herdr_core_socket": core,
                "data_dir": root.join("data"), "socket": daemon.join("wire.sock"),
            })
        );
        Self {
            root,
            core: PathBuf::from(core),
            pin,
        }
    }
}

fn is_socket(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
}

#[test]
#[ignore = "requires run-with-core.sh and a private herdr-core"]
fn live_install_appends_and_selects() {
    let lane = Lane::from_launcher();
    let runtime = Runtime::new().unwrap();
    let data = DataDir::open(&lane.root.join("data")).unwrap();
    let host = host_id::load_or_create(&data).unwrap();
    let (ids, id_base) = IdReservation::start(&data.ids_json()).unwrap();
    let config = lane.root.join("daemon");
    let socket = config.join("wire.sock");
    let space = fs::canonicalize(lane.root.join("m4-d3-space")).unwrap();
    assert_eq!(
        space,
        fs::canonicalize(&lane.root).unwrap().join("m4-d3-space")
    );
    let space = space.to_str().unwrap();

    let (parts, terminal, version) = runtime.block_on(async {
        // The core's version, for the result line, from the adapter's own hello.
        let version = {
            let probe = HerdrCoreBackend::connect(HerdrCoreConfig::new(lane.core.clone()))
                .await
                .unwrap();
            assert_eq!(probe.instance().as_deref(), Some(lane.pin.as_str()));
            probe.version().to_string()
        };
        let backend = wiring::backend::build(&BackendChoice::HerdrCore {
            socket: lane.core.clone(),
            source: HerdrCoreSource::ConfigFile,
        })
        .await
        .unwrap();
        assert_eq!(backend.instance().as_deref(), Some(lane.pin.as_str()));
        assert!(
            backend.list().await.unwrap().is_empty(),
            "the core must start empty"
        );
        let terminal = backend
            .spawn(SpawnSpec {
                argv: vec![
                    "/bin/sh".into(),
                    helper("hold-space.sh").to_str().unwrap().into(),
                ],
                cwd: space.into(),
                env: Default::default(),
                labels: Default::default(),
                cols: 80,
                rows: 24,
                group: None,
            })
            .await
            .unwrap();
        let mut parts = wiring::server_parts(backend, id_base, host.clone(), ids).unwrap();
        parts.file_store = Arc::new(FsFileStore::with_fallback(data.path().join("spaces")));
        parts.scratch = Arc::new(FsScratchStore::new(data.scratch()));
        parts.diagram_check = wiring::diagram::build(DiagramLimits::default());
        let trust = FsHostTrust::unwatched_checked(
            &config,
            Arc::new(|line| eprintln!("combined: {line}")),
            wiring::loader::build_view_check(),
        );
        trust.watch();
        parts.host_trust = trust;
        (parts, terminal, version)
    });
    let (stop, stopped) = oneshot::channel();
    let endpoint = socket.clone();
    fs::write(config.join("server.started"), []).unwrap();
    let server = runtime.spawn(async move {
        let shutdown = async {
            let _ = stopped.await;
        };
        tokio::pin!(shutdown);
        wiring::serve_after_build(parts, &endpoint, shutdown, Arc::new(ServerStats::new())).await
    });
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let deadline = Instant::now() + ANSWER_WAIT;
        while !is_socket(&socket) {
            assert!(!server.is_finished(), "the daemon exited before listening");
            assert!(
                Instant::now() < deadline,
                "the daemon never bound its private socket"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        exercise(&socket, space, &host, &terminal, &lane);
    }));
    let _ = stop.send(());
    let served = runtime.block_on(async { timeout(ANSWER_WAIT, server).await });
    runtime.shutdown_timeout(Duration::from_secs(5));
    let joined = served.expect("daemon shutdown timed out");
    fs::write(config.join("server.joined"), []).unwrap();
    record(
        &version,
        outcome.is_ok() && matches!(joined, Ok(Ok(Served::Stopped))),
    );
    assert_eq!(joined.unwrap().unwrap(), Served::Stopped);
    if let Err(error) = outcome {
        resume_unwind(error);
    }
}

fn exercise(socket: &Path, space: &str, host: &HostId, terminal: &TermId, lane: &Lane) {
    let (mut client, welcome) = WireClient::open(socket);
    assert_eq!(&welcome.host_id, host);
    let request = RequestId(1);
    client.send(&ClientMessage::WatchTerminals(WatchTerminals { request }));
    until(&client, "the private space", |message| match message {
        DaemonMessage::Terminals(list) if list.spaces.iter().any(|s| s.id == space) => {
            assert_eq!(list.backend.instance.as_deref(), Some(lane.pin.as_str()));
            assert_eq!(list.spaces.len(), 1);
            assert_eq!(
                list.spaces[0].terminals.as_slice(),
                std::slice::from_ref(terminal)
            );
            assert_eq!(list.terminals.len(), 1);
            assert_eq!(&list.terminals[0].id, terminal);
            assert_eq!(list.terminals[0].state, TerminalState::Running);
            Some(())
        }
        _ => None,
    });

    let watch = RequestId(2);
    client.send(&ClientMessage::WatchLayout(WatchLayout {
        request: watch,
        space: space.into(),
    }));
    let before = listing(&client, space, |listing| {
        listing.request == Some(watch) || listing.request.is_none()
    });
    assert_eq!(before.settings.state, SettingsState::Missing);
    assert!(before.plugins.iter().all(|plugin| plugin.name != PLUGIN));
    assert!(
        before.skipped.is_empty(),
        "the listing must be authoritative"
    );

    let config = lane.root.join("daemon");
    let install = install_fixture(lane, &config);
    let after = listing(&client, space, |listing| {
        listing.request.is_none() && listing.plugins.iter().any(|plugin| plugin.name == PLUGIN)
    });
    let plugin = after
        .plugins
        .iter()
        .find(|plugin| plugin.name == PLUGIN)
        .unwrap();
    assert_eq!((plugin.major, plugin.release.as_str()), (1, "1.0.0"));
    assert_eq!(plugin.scope, PluginScope::Host);
    assert_eq!(
        plugin.availability,
        PluginAvailability::Available,
        "{plugin:?}"
    );
    let catalogue = plugin
        .types
        .iter()
        .find(|entry| entry.reference == PANEL_TYPE)
        .expect("the running daemon offers the catalogue");
    assert_eq!(catalogue.title, "Sample catalogue");
    assert_eq!(catalogue.produces, RECORD_TYPE);

    let (panel, plugin) = place(&mut client, space, RequestId(3), PANEL_TYPE, true);
    assert_eq!(plugin.reference, PANEL_TYPE);
    let trust = recorded_approval(&config, plugin.manifest_hash.as_deref().unwrap());
    assert_eq!(trust.plugins()[0].hash, install);
    let approval = trust
        .approval(plugin.manifest_hash.as_deref().unwrap())
        .expect("normal execution approval");
    assert_eq!(
        (
            approval.space.as_str(),
            approval.panel.as_str(),
            approval.origin
        ),
        (space, panel.as_str(), Origin::User)
    );

    let kind = plugin.kind.expect("the panel announces its kind");
    let first = plugin.announcement.unwrap();
    assert_eq!(kind.id, KIND);
    let expected = fs::read_to_string(fixture().join("kinds/samples.json")).unwrap();
    let canonical = canonical_json(&serde_json::from_str(&expected).unwrap());
    assert_eq!(kind.hash, sha256_hex(&canonical));
    let request = RequestId(4);
    client.send(&ClientMessage::GetKind(GetKind {
        request,
        hash: kind.hash.clone(),
    }));
    let definition = until(&client, "the kind definition", |message| match message {
        DaemonMessage::Kind(reply) if reply.request == request => Some(reply),
        _ => None,
    });
    assert_eq!(definition.hash, kind.hash);
    assert_eq!(definition.definition.as_str(), expected.trim());

    assert_eq!(first.record_type, RECORD_TYPE);
    assert_eq!(first.mark, ResultMark::Current);
    assert_eq!(first.records, 1);
    assert!(first.later_pages.is_empty());
    let mut draw = Draw {
        client: &mut client,
        space,
        panel: &panel,
        kind_hash: &kind.hash,
        first: &first,
    };
    let head = draw.pull(RequestId(5), first.result_id);
    assert_page(&head, "sample-a", "Amber sample", Some("second"));
    let later = draw.request_page(head["page"]["next_cursor"].as_str().unwrap());
    let page = draw.pull(RequestId(7), later);
    assert_page(&page, "sample-b", "Cobalt sample", None);
    assert_eq!(
        draw.pull(RequestId(8), first.result_id),
        head,
        "append keeps the first draw"
    );

    // The follower, placed before any selection, has no input and so no draw yet.
    let (follower, placed) = place(&mut client, space, RequestId(10), FOLLOWER_TYPE, false);
    assert_eq!(placed.reference, FOLLOWER_TYPE);
    let follower_kind = placed.kind.expect("the follower announces its kind");
    assert_eq!(follower_kind.id, FOLLOWER_KIND);
    assert_eq!(
        placed.announcement, None,
        "the follower drew before any selection"
    );

    let request = RequestId(9);
    client.send(&ClientMessage::SetSelection(SetSelection {
        request,
        space: space.into(),
        key: SELECTION.into(),
        value: SelectionJson::new(page["records"][0]["id"].to_string()).unwrap(),
        reason: SelectionReason::Gesture,
        expected: None,
        chosen_in: None,
    }));
    // The follower's new draw can arrive before or after the reply.
    let mut applied = None;
    let mut followed = None;
    let (selection, followed) = until(
        &client,
        "the applied selection and the follower's draw",
        |message| {
            match message {
                DaemonMessage::SelectionSet(reply) if reply.request == request => {
                    applied = Some(reply);
                }
                DaemonMessage::Panels(panels) if panels.space == space => {
                    if let Some(draw) = announcement(&panels, &follower) {
                        if draw.records == 1 {
                            followed = Some(draw.clone());
                        }
                    }
                }
                _ => {}
            }
            if applied.is_some() && followed.is_some() {
                return Some((applied.take().unwrap(), followed.take().unwrap()));
            }
            None
        },
    );
    assert_eq!(selection.space, space);
    assert_eq!(selection.key, SELECTION);
    assert_eq!(
        selection.outcome,
        SelectionSetOutcome::Applied {
            value: SelectionJson::new(r#""sample-b""#.into()).unwrap()
        }
    );

    assert_eq!(followed.record_type, FOLLOWER_RECORD);
    let draw = pull_newest(&mut client, space, &follower, followed);
    assert_eq!(draw.panel, follower);
    assert_eq!(draw.kind_hash.as_deref(), Some(follower_kind.hash.as_str()));
    let result: Value = serde_json::from_str(draw.result.as_str()).unwrap();
    assert_eq!(result["type"], FOLLOWER_RECORD);
    assert_eq!(
        result["records"],
        json!([{ "applied": "Applied selection: \"sample-b\"" }])
    );
}

/// Appends this case's result line to `contract-results.log`, in the contract suite's format
/// (`tests/contract/report.rs`), for the herdr-core run's audit.
fn record(version: &str, passed: bool) {
    let revision = env::var("COMBINE_REVISION")
        .ok()
        .map(|revision| revision.trim().to_string())
        .filter(|revision| !revision.is_empty())
        .or_else(|| {
            Command::new("git")
                .arg("-C")
                .arg(env!("CARGO_MANIFEST_DIR"))
                .args(["rev-parse", "HEAD"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .map(|stdout| stdout.trim().to_string())
                .filter(|revision| !revision.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_string());
    let result = if passed {
        "result=pass"
    } else {
        "result=fail check=panic reason=see the test output"
    };
    let line = format!(
        "contract case={CASE} target=herdr-core-{version} spec_rev={SPEC_REVISION} source_rev={revision} {result}"
    );
    println!("{line}");
    let path = concat!(env!("CARGO_TARGET_TMPDIR"), "/contract-results.log");
    if let Ok(mut log) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = log.write_all(format!("{line}\n").as_bytes());
    }
}

/// The trust file once it holds the placement's approval. The daemon records the approval from a
/// blocking task after the scheduler has it, so the first draw can come before the write.
fn recorded_approval(config: &Path, hash: &str) -> TrustFile {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        if let Some(trust) = fs::read(config.join("trust.json"))
            .ok()
            .and_then(|bytes| parse_trust_file(&bytes).ok())
            .filter(|trust| trust.approval(hash).is_some())
        {
            return trust;
        }
        assert!(
            Instant::now() < deadline,
            "the placement's approval never reached trust.json"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn install_fixture(lane: &Lane, config: &Path) -> String {
    let exe = env::current_exe().unwrap();
    let cli = exe.parent().unwrap().parent().unwrap().join("combine");
    let fixture = fixture();
    let python = PathBuf::from(input("COMBINE_M4_PYTHON"));
    assert!(python.is_absolute());
    let output = Command::new(python)
        .env_clear()
        .arg("-I")
        .arg(helper("install-pty.py"))
        .arg(cli)
        .arg(&fixture)
        .arg(config.join("daemon.json"))
        .arg(lane.root.join("home"))
        .arg(std::process::id().to_string())
        .arg(lane.root.join("install.lock"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "plugin install: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let trust = parse_trust_file(&fs::read(config.join("trust.json")).unwrap()).unwrap();
    let [install] = trust.plugins() else {
        panic!("expected exactly one host install")
    };
    assert_eq!(install.name, PLUGIN);
    assert_eq!(install.release.to_string(), "1.0.0");
    assert_eq!(install.scope, Scope::Host);
    let store = config.join("plugins").join(&install.hash);
    let files = [
        "plugin.json",
        "kinds/samples.json",
        "kinds/selection.json",
        "samples.js",
        "selection.js",
    ]
    .map(|path| {
        let source = fs::read(fixture.join(path)).unwrap();
        assert_eq!(fs::read(store.join(path)).unwrap(), source, "stored {path}");
        (path, source)
    });
    assert_eq!(
        install.hash,
        plugin_hash(
            &files
                .each_ref()
                .map(|(path, bytes)| (*path, bytes.as_slice()))
        )
    );
    install.hash.clone()
}

fn listing(
    client: &WireClient,
    space: &str,
    ready: impl Fn(&SpacePlugins) -> bool,
) -> SpacePlugins {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let listing = client
            .space_plugins(deadline.saturating_duration_since(Instant::now()))
            .expect("waiting for the space's plugin listing");
        if listing.space == space
            && listing.settings.state != SettingsState::Loading
            && ready(&listing)
        {
            return listing;
        }
    }
}

/// Places a panel and waits until it is listed as trusted with its kind, and when `drawn`,
/// validated with a draw.
fn place(
    client: &mut WireClient,
    space: &str,
    request: RequestId,
    panel_type: &str,
    drawn: bool,
) -> (String, PluginPanel) {
    client.send(&ClientMessage::CreateAndPlace(CreateAndPlace {
        request,
        space: space.into(),
        plugin: panel_type.into(),
        params: CreateParams::default(),
        title: None,
        tile: None,
    }));
    // The validated panels push can precede the create reply, which supplies the panel ID.
    let mut panel = None;
    let mut panels = None;
    until(client, "the placed panel", |message| {
        match message {
            DaemonMessage::PanelCreated(created) if created.request == request => {
                assert_eq!(created.space, space);
                panel = Some(created.panel);
            }
            DaemonMessage::Panels(list) if list.space == space => panels = Some(list),
            _ => {}
        }
        let id = panel.as_ref()?;
        let summary = panels
            .as_ref()?
            .panels
            .iter()
            .find(|entry| &entry.id == id)?;
        assert_ne!(summary.state, PanelState::Failed, "{summary:?}");
        let plugin = summary.plugin.as_ref()?;
        // A panel with no input yet hasn't run, so it stays `validating` with no draw. The kind
        // is withheld while the space's inputs are being read again (as after the install), so
        // wait for a push that names it.
        let ready = plugin.kind.is_some()
            && if drawn {
                summary.state == PanelState::Validated && plugin.announcement.is_some()
            } else {
                summary.state != PanelState::Untrusted
            };
        ready.then(|| (id.clone(), plugin.clone()))
    })
}

struct Draw<'a> {
    client: &'a mut WireClient,
    space: &'a str,
    panel: &'a str,
    kind_hash: &'a str,
    first: &'a ResultAnnouncement,
}

impl Draw<'_> {
    fn request_page(&mut self, cursor: &str) -> u64 {
        let request = RequestId(6);
        self.client.send(&ClientMessage::RequestPage(RequestPage {
            request,
            space: self.space.into(),
            panel: self.panel.into(),
            cursor: cursor.into(),
        }));
        let mut published = None;
        let mut listed = None;
        until(
            self.client,
            "the published later page and its announcement",
            |message| {
                match message {
                    DaemonMessage::PageRequested(reply) if reply.request == request => {
                        assert_eq!(reply.space, self.space);
                        assert_eq!(reply.panel, self.panel);
                        let PageRequestedOutcome::Published { result_id } = reply.outcome else {
                            panic!("expected page_requested: published, got {reply:?}");
                        };
                        assert!(result_id > self.first.result_id);
                        published = Some(result_id);
                    }
                    DaemonMessage::Panels(panels) if panels.space == self.space => {
                        if let Some(draw) = announcement(&panels, self.panel) {
                            assert_eq!(
                                draw.result_id, self.first.result_id,
                                "append changed the base result"
                            );
                            assert_eq!(
                                draw.generation, self.first.generation,
                                "append changed the base generation"
                            );
                            assert_eq!(draw.target_generation, self.first.target_generation);
                            if !draw.later_pages.is_empty() {
                                listed = Some(draw.later_pages.clone());
                            }
                        }
                    }
                    _ => {}
                }
                let (id, pages) = (published?, listed.as_ref()?);
                assert_eq!(pages.as_slice(), [id]);
                Some(id)
            },
        )
    }

    fn pull(&mut self, request: RequestId, result_id: u64) -> Value {
        self.client
            .send(&ClientMessage::GetPanelResult(GetPanelResult {
                request,
                space: self.space.into(),
                panel: self.panel.into(),
                result_id,
            }));
        let draw = until(self.client, "the pulled draw", |message| match message {
            DaemonMessage::PanelResult(draw) if draw.request == request => Some(draw),
            _ => None,
        });
        assert_eq!(draw.space, self.space);
        assert_eq!(draw.panel, self.panel);
        assert_eq!(draw.result_id, result_id);
        assert_eq!(draw.kind_hash.as_deref(), Some(self.kind_hash));
        assert_eq!(draw.descriptor_hash, self.first.descriptor_hash);
        assert_eq!(draw.descriptor.record_type, RECORD_TYPE);
        serde_json::from_str(draw.result.as_str()).unwrap()
    }
}

/// Pulls the panel's draw as the app does. The panel may be drawn again between an announcement
/// and the pull that names it: the daemon then answers `result_gone` and announces the new draw,
/// before or after that answer, and the pull is made again for the newest one. A newer draw may
/// keep its result ID (SPEC.md, "Selected result pulls").
fn pull_newest(
    client: &mut WireClient,
    space: &str,
    panel: &str,
    first: ResultAnnouncement,
) -> PanelResult {
    const PULLS: u64 = 5;
    let mut offered = first;
    for pull in 0..PULLS {
        let request = RequestId(20 + pull);
        client.send(&ClientMessage::GetPanelResult(GetPanelResult {
            request,
            space: space.into(),
            panel: panel.into(),
            result_id: offered.result_id,
        }));
        let mut newer = None;
        let mut refused = false;
        let deadline = Instant::now() + ANSWER_WAIT;
        while !(refused && newer.is_some()) {
            let message = client
                .recv_within(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|| {
                    panic!("waiting for the follower's draw {offered:?}, refused: {refused}")
                });
            match message {
                DaemonMessage::PanelResult(draw) if draw.request == request => {
                    assert_eq!(draw.result_id, offered.result_id);
                    return draw;
                }
                DaemonMessage::Error(error)
                    if error.request == Some(request) && error.code == ErrorCode::ResultGone =>
                {
                    refused = true;
                }
                DaemonMessage::Error(error) => panic!("pulling the follower's draw: {error:?}"),
                DaemonMessage::Panels(panels) if panels.space == space => {
                    if let Some(draw) = announcement(&panels, panel) {
                        if (draw.result_id, draw.target_generation)
                            != (offered.result_id, offered.target_generation)
                        {
                            newer = Some(draw.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        offered = newer.unwrap();
    }
    panic!("the follower was drawn again before each of {PULLS} pulls");
}

fn announcement<'a>(panels: &'a Panels, id: &str) -> Option<&'a ResultAnnouncement> {
    panels
        .panels
        .iter()
        .find(|entry| entry.id == id)?
        .plugin
        .as_ref()?
        .announcement
        .as_ref()
}

#[track_caller]
fn assert_page(draw: &Value, id: &str, label: &str, cursor: Option<&str>) {
    assert_eq!(draw["type"], RECORD_TYPE);
    assert_eq!(draw["records"], json!([{ "id": id, "label": label }]));
    assert_eq!(
        draw["page"],
        json!({ "next_cursor": cursor, "truncated": false })
    );
}

#[track_caller]
fn until<T>(
    client: &WireClient,
    what: &str,
    mut pick: impl FnMut(DaemonMessage) -> Option<T>,
) -> T {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let message = client
            .recv_within(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|| panic!("waiting for {what}"));
        if let DaemonMessage::Error(error) = &message {
            panic!("waiting for {what}: {error:?}");
        }
        if let Some(found) = pick(message) {
            return found;
        }
    }
}
