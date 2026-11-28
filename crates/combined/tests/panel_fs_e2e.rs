#![cfg(feature = "test-support")]
//! The panels over real folders: `FsFileStore` and its watcher, `FsScratchStore`, no client and
//! no layout watch. FSEvents can be slow, so a change that the watcher must report gets the
//! bound `fs_watcher.rs` uses and is repeated until it shows. AC6 to AC9 are proved here on disk
//! as `daemon_panels.rs` proves them on the in-memory stores.

mod common;
mod daemon_support;
mod panel_support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::PanelState;
use combined::adapters::fs::file_store::FsFileStore;
use combined::adapters::fs::scratch_store::FsScratchStore;
use combined::core::{PanelApiError, PanelCreate, PanelUpdate, PanelView};
use combined::model::{Lifetime, SpaceId};
use combined::ports::{FileStore, ScratchStore};
use combined::rpc::{PanelHandle, ServerHandle};
use combined::testing::{FakeBackend, FakeConfig, FakeDiagramCheck, FakeWallClock};
use daemon_support::{wait_until, work_dir, DaemonPaths, ShortTempDir};
use panel_support::{launch, markdown, named, scratch, START_WALL_MS, TEST_TIMING};

const BOUND: Duration = Duration::from_secs(10);

struct FsRig {
    server: ServerHandle,
    panels: PanelHandle,
    space: SpaceId,
    work: PathBuf,
    data: PathBuf,
    backend: Arc<FakeBackend>,
    served: Arc<dyn FileStore>,
    scratch: Arc<dyn ScratchStore>,
    wall: Arc<FakeWallClock>,
    starts: u32,
    dir: ShortTempDir,
}

impl FsRig {
    fn new() -> FsRig {
        let dir = ShortTempDir::new();
        let work = work_dir(&dir);
        fs::create_dir_all(work.join(".git")).unwrap();
        let data = DaemonPaths::in_scratch(&dir, "p").data_dir;
        let (backend, _control) = FakeBackend::new(FakeConfig::default());
        let served: Arc<dyn FileStore> = Arc::new(FsFileStore::new());
        let scratch: Arc<dyn ScratchStore> = Arc::new(FsScratchStore::new(data.join("scratch")));
        let wall = Arc::new(FakeWallClock::new(START_WALL_MS));
        let server = start(&dir, 1, &backend, &served, &scratch, &wall);
        FsRig {
            panels: server.panels(),
            server,
            space: SpaceId(work.to_str().unwrap().to_string()),
            work,
            data,
            backend,
            served,
            scratch,
            wall,
            starts: 1,
            dir,
        }
    }

    /// Stops the server and starts another on the same folders, as a daemon restart.
    fn restart(&mut self) {
        assert!(self.server.shutdown().is_none());
        self.starts += 1;
        let server = start(
            &self.dir,
            self.starts,
            &self.backend,
            &self.served,
            &self.scratch,
            &self.wall,
        );
        self.panels = server.panels();
        self.server = server;
    }

    /// A create, tried again while the space's panels are still being read after a start.
    fn create_when_loaded(&self, create: PanelCreate) -> Result<PanelView, PanelApiError> {
        let deadline = Instant::now() + BOUND;
        loop {
            match self.panels.create(&self.space, create.clone()) {
                Err(PanelApiError::SpaceLoading) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                other => return other,
            }
        }
    }

    fn panel_dir(&self, id: &str) -> PathBuf {
        self.work.join(".workspace/panels").join(id)
    }

    fn get(&self, id: &str) -> Result<(PanelView, String), PanelApiError> {
        self.panels.get(&self.space, id)
    }

    fn wait_for(
        &self,
        id: &str,
        what: &str,
        ready: impl Fn(&PanelView, &str) -> bool,
    ) -> (PanelView, String) {
        let mut last = None;
        let held = wait_until(BOUND, || {
            last = Some(self.get(id));
            matches!(&last, Some(Ok((view, source))) if ready(view, source))
        });
        assert!(held, "{id} never {what}; it is {last:?}");
        last.unwrap().unwrap()
    }

    fn validated(&self, id: &str) -> (PanelView, String) {
        self.wait_for(id, "validated", |view, _| {
            view.state == PanelState::Validated
        })
    }
}

fn start(
    dir: &ShortTempDir,
    start: u32,
    backend: &Arc<FakeBackend>,
    served: &Arc<dyn FileStore>,
    scratch: &Arc<dyn ScratchStore>,
    wall: &Arc<FakeWallClock>,
) -> ServerHandle {
    let (server, _socket) = launch(
        dir,
        start,
        backend,
        served,
        Arc::clone(scratch),
        &Arc::new(FakeDiagramCheck::new()),
        wall,
        TEST_TIMING,
    );
    server
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[test]
fn real_watcher_reports_an_outside_panel_edit_with_no_client() {
    let rig = FsRig::new();
    rig.panels
        .create(&rig.space, named("p", markdown("one")))
        .unwrap();
    let (before, _) = rig.validated("p");

    let content = rig.panel_dir("p").join("content.md");
    let started = Instant::now();
    let mut n = 0;
    let (after, source) = loop {
        n += 1;
        fs::write(&content, format!("outside {n}")).unwrap();
        std::thread::sleep(Duration::from_millis(250));
        if let Ok((view, source)) = rig.get("p") {
            if source.starts_with("outside") && view.state == PanelState::Validated {
                break (view, source);
            }
        }
        assert!(
            started.elapsed() < BOUND,
            "the watcher never reported the edit"
        );
    };
    assert!(after.revision > before.revision);
    assert!(source.starts_with("outside"));
    assert_eq!(rig.server.stats().connections(), 0);
}

#[test]
fn daemon_writes_are_not_echoed_on_disk() {
    let rig = FsRig::new();
    rig.panels
        .create(&rig.space, named("p", markdown("one")))
        .unwrap();
    rig.validated("p");
    let updated = rig
        .panels
        .update(
            &rig.space,
            "p",
            PanelUpdate {
                content: Some("two".to_string()),
                title: Some(Some("Title".to_string())),
            },
        )
        .unwrap();
    rig.validated("p");

    std::thread::sleep(Duration::from_millis(1_500));
    let (view, source) = rig.get("p").unwrap();
    assert_eq!((view.revision, source.as_str()), (updated.revision, "two"));
    assert_eq!(read(&rig.panel_dir("p").join("content.md")), "two");
    assert!(read(&rig.panel_dir("p").join("panel.json")).contains("\"title\": \"Title\""));
    assert_eq!(rig.server.stats().connections(), 0);
}

#[test]
fn a_panel_folder_replaced_by_rename_is_reread() {
    let rig = FsRig::new();
    rig.panels
        .create(&rig.space, named("p", markdown("one")))
        .unwrap();
    let (before, _) = rig.validated("p");

    let panels = rig.work.join(".workspace/panels");
    let fresh = panels.join(".new");
    fs::create_dir(&fresh).unwrap();
    fs::write(
        fresh.join("panel.json"),
        r#"{"version":1,"renderer":"markdown"}"#,
    )
    .unwrap();
    fs::write(fresh.join("content.md"), "replaced").unwrap();
    fs::rename(panels.join("p"), panels.join(".old")).unwrap();
    fs::rename(&fresh, panels.join("p")).unwrap();

    let (after, source) = rig.wait_for("p", "was reread", |view, source| {
        source == "replaced" && view.state == PanelState::Validated
    });
    assert!(after.revision > before.revision);
    assert_eq!(source, "replaced");
    assert_eq!(rig.server.stats().connections(), 0);
}

#[test]
fn scratch_panel_lives_under_data_scratch_sha256() {
    let rig = FsRig::new();
    rig.panels
        .create(&rig.space, named("s", scratch(markdown("one"))))
        .unwrap();
    rig.validated("s");

    let folder = rig
        .data
        .join("scratch")
        .join(rig.space.sha256_hex())
        .join("s");
    assert_eq!(read(&folder.join("content.md")), "one");
    assert!(read(&folder.join("panel.json")).contains("\"renderer\": \"markdown\""));
    assert!(read(&folder.join("scratch.json")).contains(&rig.space.0));
    assert!(!rig.panel_dir("s").exists());
    // The daemon places the panel, so the project gains `.workspace/layout.json`, and no panel
    // folder.
    assert!(
        wait_until(BOUND, || rig.work.join(".workspace/layout.json").exists()),
        "the placement was never written"
    );
    assert!(read(&rig.work.join(".workspace/layout.json")).contains("\"s\""));
    assert!(!rig.work.join(".workspace/panels").exists());
    assert_eq!(rig.server.stats().connections(), 0);
}

#[test]
fn pin_moves_files_into_dot_workspace_on_disk() {
    let rig = FsRig::new();
    rig.panels
        .create(&rig.space, named("s", scratch(markdown("one"))))
        .unwrap();
    rig.validated("s");
    let folder = rig
        .data
        .join("scratch")
        .join(rig.space.sha256_hex())
        .join("s");
    assert!(folder.exists());

    rig.panels.pin(&rig.space, "s").unwrap();
    let (view, source) = rig.wait_for("s", "became persistent", |view, _| {
        view.lifetime == Lifetime::Persistent && view.state == PanelState::Validated
    });
    assert_eq!(source, "one");
    assert!(view.file_error.is_none());
    assert_eq!(read(&rig.panel_dir("s").join("content.md")), "one");
    assert!(read(&rig.panel_dir("s").join("panel.json")).contains("\"renderer\": \"markdown\""));
    assert!(!folder.exists());
    assert_eq!(rig.server.stats().connections(), 0);
}

// AC6

#[test]
fn an_invalid_panel_json_on_disk_is_never_rewritten() {
    let mut rig = FsRig::new();
    rig.panels
        .create(&rig.space, named("p", markdown("one")))
        .unwrap();
    rig.validated("p");
    let file = rig.panel_dir("p").join("panel.json");
    let started = Instant::now();
    loop {
        fs::write(&file, "{not json").unwrap();
        std::thread::sleep(Duration::from_millis(250));
        if rig
            .get("p")
            .is_ok_and(|(view, _)| view.file_error.is_some())
        {
            break;
        }
        assert!(
            started.elapsed() < BOUND,
            "the watcher never reported the invalid file"
        );
    }

    rig.panels
        .update(
            &rig.space,
            "p",
            PanelUpdate {
                content: Some("two".to_string()),
                title: None,
            },
        )
        .unwrap();
    let title = PanelUpdate {
        content: None,
        title: Some(Some("t".to_string())),
    };
    assert!(rig.panels.update(&rig.space, "p", title).is_err());
    assert_eq!(read(&rig.panel_dir("p").join("content.md")), "two");
    assert_eq!(read(&file), "{not json");

    rig.restart();
    rig.create_when_loaded(named("r", markdown("r"))).unwrap();
    assert_eq!(read(&file), "{not json");
    let list = rig.panels.list(&rig.space).unwrap();
    assert!(
        list.skipped.iter().any(|skip| skip.panel == "p"),
        "{list:?}"
    );
    assert!(list.panels.iter().all(|view| view.id != "p"));
}

// AC7

#[test]
fn an_idempotency_key_on_disk_survives_a_restart() {
    let mut rig = FsRig::new();
    let mut request = markdown("one");
    request.idempotency_key = Some("k-1".to_string());
    let first = rig.panels.create(&rig.space, request.clone()).unwrap();
    rig.validated(&first.id);

    rig.restart();
    let again = rig.create_when_loaded(request).unwrap();
    assert_eq!(again.id, first.id);
    let ids: Vec<String> = fs::read_dir(rig.work.join(".workspace/panels"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(ids, [first.id]);
}

// AC8

#[test]
fn the_101st_panel_on_disk_is_refused_and_nothing_is_written() {
    // SPEC: a space holds at most 100 panels. Spelled out, not taken from MAX_PANELS, so a
    // changed constant fails here.
    const LIMIT: usize = 100;
    let rig = FsRig::new();
    for n in 0..LIMIT {
        rig.panels
            .create(&rig.space, named(&format!("p{n}"), markdown("x")))
            .unwrap();
    }
    let refused = rig
        .panels
        .create(&rig.space, named("extra", markdown("x")))
        .unwrap_err();
    assert_eq!(
        refused,
        PanelApiError::PanelLimit {
            count: LIMIT,
            limit: LIMIT
        }
    );
    assert!(!rig.panel_dir("extra").exists());
    let folders = fs::read_dir(rig.work.join(".workspace/panels"))
        .unwrap()
        .count();
    assert_eq!(folders, LIMIT);
}

// AC9

#[test]
fn a_scratch_panel_on_disk_survives_a_restart_and_expires_after_7_days() {
    let mut rig = FsRig::new();
    rig.panels
        .create(&rig.space, named("s", scratch(markdown("one"))))
        .unwrap();
    rig.validated("s");
    let folder = rig
        .data
        .join("scratch")
        .join(rig.space.sha256_hex())
        .join("s");
    assert!(folder.exists());

    rig.restart();
    rig.create_when_loaded(named("q", markdown("q"))).unwrap();
    let (view, source) = rig.get("s").unwrap();
    assert_eq!((view.lifetime, source.as_str()), (Lifetime::Scratch, "one"));

    // SPEC: 7 days after its last change. Spelled out, not taken from SCRATCH_TTL_MS. The
    // sweep runs every 50 ms here, so several run a millisecond short of the boundary.
    const SEVEN_DAYS_MS: u64 = 7 * 24 * 60 * 60 * 1000;
    rig.wall.advance(SEVEN_DAYS_MS - 1);
    std::thread::sleep(Duration::from_millis(300));
    assert!(folder.exists(), "swept before 7 days had passed");
    assert_eq!(rig.get("s").unwrap().0.state, PanelState::Validated);

    rig.wall.advance(1);
    assert!(
        wait_until(BOUND, || !folder.exists()),
        "the scratch panel wasn't swept at 7 days"
    );
    assert_eq!(rig.get("s").unwrap().0.state, PanelState::Removed);
    assert!(rig.panel_dir("q").join("panel.json").exists());
}
