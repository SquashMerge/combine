#![cfg(feature = "test-support")]
//! The layout watcher: what `classify` keeps, and real filesystem events.

mod daemon_support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use combined::adapters::fs::file_store::FsFileStore;
use combined::adapters::fs::watcher::{classify, SpaceWatcher, WatchRoots};
use combined::model::SpaceId;
use combined::ports::{FileChange, FileStore};
use daemon_support::ShortTempDir;
use futures::stream::{BoxStream, StreamExt};
use notify::event::Flag;
use notify::event::{
    AccessKind, AccessMode, CreateKind, DataChange, MetadataKind, ModifyKind, RemoveKind,
    RenameMode,
};
use notify::{Event, EventKind};
use tokio::sync::mpsc::{self, UnboundedReceiver};

/// How long a test waits for the watcher to report a change. It only matters when one is
/// missing, and it is long because FSEvents holds deliveries back under load: 10-15 s was
/// measured on a loaded machine, where the old 10 s bound failed (#81).
const BOUND: Duration = Duration::from_secs(30);
const SLICE: Duration = Duration::from_millis(200);
/// The interval at which [`start`]'s watchers compare their watches with the disk: longer than
/// any test. They don't check the files either, so a change they report came from an event.
const NO_CHECK: Duration = Duration::from_secs(3600);

fn roots(space: &SpaceId) -> WatchRoots {
    let mut roots = WatchRoots::new();
    assert!(roots.add(space));
    assert!(!roots.add(space));
    roots
}

fn event(kind: EventKind, paths: &[&Path]) -> Event {
    let mut event = Event::new(kind);
    for path in paths {
        event = event.add_path(path.to_path_buf());
    }
    event
}

fn layout_change(space: &SpaceId) -> FileChange {
    FileChange {
        space: space.clone(),
        path: "layout.json".to_string(),
    }
}

fn panels_change(space: &SpaceId, path: &str) -> FileChange {
    FileChange {
        space: space.clone(),
        path: path.to_string(),
    }
}

#[test]
fn classify_ignores_temp_files() {
    let space = SpaceId("/work/project".to_string());
    let roots = roots(&space);
    for name in [
        ".layout.json.tmp-123-0",
        ".layout.json",
        ".layout.json.tmp-9-1",
    ] {
        let path = PathBuf::from("/work/project/.workspace").join(name);
        for kind in [
            EventKind::Create(CreateKind::File),
            EventKind::Modify(ModifyKind::Data(DataChange::Any)),
            EventKind::Remove(RemoveKind::File),
        ] {
            assert_eq!(classify(&event(kind, &[&path]), &roots), [], "{name}");
        }
    }
}

#[test]
fn classify_reports_rename_onto_layout() {
    let space = SpaceId("/work/project".to_string());
    let roots = roots(&space);
    let temp = Path::new("/work/project/.workspace/.layout.json.tmp-1-0");
    let layout = Path::new("/work/project/.workspace/layout.json");
    let renamed = event(
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
        &[temp, layout],
    );
    assert_eq!(classify(&renamed, &roots), [layout_change(&space)]);
    let to = event(
        EventKind::Modify(ModifyKind::Name(RenameMode::To)),
        &[layout],
    );
    assert_eq!(classify(&to, &roots), [layout_change(&space)]);
}

#[test]
fn classify_reports_remove() {
    let space = SpaceId("/work/project".to_string());
    let roots = roots(&space);
    let layout = Path::new("/work/project/.workspace/layout.json");
    for kind in [
        EventKind::Remove(RemoveKind::File),
        EventKind::Create(CreateKind::File),
        EventKind::Modify(ModifyKind::Data(DataChange::Content)),
        EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
        EventKind::Access(AccessKind::Close(AccessMode::Write)),
        EventKind::Any,
        EventKind::Other,
    ] {
        assert_eq!(
            classify(&event(kind, &[layout]), &roots),
            [layout_change(&space)],
            "{kind:?}"
        );
    }
}

#[test]
fn classify_ignores_other_files() {
    let space = SpaceId("/work/project".to_string());
    let roots = roots(&space);
    let created = EventKind::Create(CreateKind::File);
    for path in [
        "/work/project/.workspace/other.json",
        "/work/project/.workspace/layout.json.bak",
        "/work/project/layout.json",
        "/work/project/.workspace/sub/layout.json",
        "/work/other/.workspace/layout.json",
        "/work/project/.workspace",
        "/work/project",
    ] {
        assert_eq!(
            classify(&event(created, &[Path::new(path)]), &roots),
            [],
            "{path}"
        );
    }
    let read = Path::new("/work/project/.workspace/layout.json");
    for kind in [
        EventKind::Access(AccessKind::Open(AccessMode::Any)),
        EventKind::Access(AccessKind::Close(AccessMode::Read)),
        EventKind::Access(AccessKind::Read),
    ] {
        assert_eq!(classify(&event(kind, &[read]), &roots), [], "{kind:?}");
    }
    assert_eq!(classify(&event(created, &[]), &roots), []);
}

#[test]
fn classify_reports_panel_files() {
    let space = SpaceId("/work/project".to_string());
    let roots = roots(&space);
    for file in ["panel.json", "diagram.mmd", "content.md"] {
        let path = PathBuf::from("/work/project/.workspace/panels/p1").join(file);
        for kind in [
            EventKind::Create(CreateKind::File),
            EventKind::Modify(ModifyKind::Data(DataChange::Any)),
            EventKind::Remove(RemoveKind::File),
        ] {
            assert_eq!(
                classify(&event(kind, &[&path]), &roots),
                [panels_change(&space, &format!("panels/p1/{file}"))],
                "{file} {kind:?}"
            );
        }
    }
    let temp = Path::new("/work/project/.workspace/panels/p1/.panel.json.tmp-1-0");
    let target = Path::new("/work/project/.workspace/panels/p1/panel.json");
    let renamed = event(
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
        &[temp, target],
    );
    assert_eq!(
        classify(&renamed, &roots),
        [panels_change(&space, "panels/p1/panel.json")]
    );
}

#[test]
fn classify_reports_anything_in_a_page_as_the_page() {
    let space = SpaceId("/work/shop".to_owned());
    let roots = roots(&space);
    let panel = Path::new("/work/shop/.workspace/panels/p");
    for path in ["page", "page/index.html", "page/js/lib/app.js"] {
        let event = event(
            EventKind::Modify(ModifyKind::Data(DataChange::Content)),
            &[&panel.join(path)],
        );
        assert_eq!(
            classify(&event, &roots),
            [panels_change(&space, "panels/p/page")],
            "{path}"
        );
    }
    let hidden = event(
        EventKind::Create(CreateKind::File),
        &[&panel.join("page/js/.app.js.tmp")],
    );
    assert!(classify(&hidden, &roots).is_empty());
}

#[test]
fn classify_ignores_panel_temp_and_other_files() {
    let space = SpaceId("/work/project".to_string());
    let roots = roots(&space);
    let created = EventKind::Create(CreateKind::File);
    for path in [
        "/work/project/.workspace/panels/p1/.panel.json.tmp-1-0",
        "/work/project/.workspace/panels/p1/.DS_Store",
        "/work/project/.workspace/panels/p1/scratch.json",
        "/work/project/.workspace/panels/p1/other.txt",
        "/work/project/.workspace/panels/p1/sub/panel.json",
        "/work/project/.workspace/panels/.p1/panel.json",
        "/work/project/.workspace/panels/.DS_Store",
        "/work/project/.workspace/other/p1/panel.json",
        "/work/other/.workspace/panels/p1/panel.json",
    ] {
        assert_eq!(
            classify(&event(created, &[Path::new(path)]), &roots),
            [],
            "{path}"
        );
    }
    let read = Path::new("/work/project/.workspace/panels/p1/panel.json");
    for kind in [
        EventKind::Access(AccessKind::Open(AccessMode::Any)),
        EventKind::Access(AccessKind::Close(AccessMode::Read)),
        EventKind::Access(AccessKind::Read),
    ] {
        assert_eq!(classify(&event(kind, &[read]), &roots), [], "{kind:?}");
    }
}

#[test]
fn classify_reports_panel_folder_events_as_panels() {
    let space = SpaceId("/work/project".to_string());
    let roots = roots(&space);
    let panels = Path::new("/work/project/.workspace/panels");
    let folder = Path::new("/work/project/.workspace/panels/p1");
    let away = Path::new("/work/project/.workspace/panels/.p1.old");
    let hidden = Path::new("/work/project/.workspace/panels/.p2");
    let one = [panels_change(&space, "panels")];
    for kind in [
        EventKind::Create(CreateKind::Folder),
        EventKind::Remove(RemoveKind::Folder),
    ] {
        assert_eq!(classify(&event(kind, &[panels]), &roots), one, "{kind:?}");
        assert_eq!(classify(&event(kind, &[folder]), &roots), one, "{kind:?}");
    }
    let renamed = event(
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
        &[folder, away],
    );
    assert_eq!(classify(&renamed, &roots), one);
    let replaced = event(
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
        &[away, folder],
    );
    assert_eq!(classify(&replaced, &roots), one);
    assert_eq!(
        classify(
            &event(EventKind::Create(CreateKind::Folder), &[hidden]),
            &roots
        ),
        []
    );
}

fn start(space: &SpaceId) -> (SpaceWatcher, UnboundedReceiver<FileChange>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let watcher = SpaceWatcher::with_arm_retry(tx, NO_CHECK).unwrap();
    watcher.watch(space).unwrap();
    (watcher, rx)
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
}

/// Runs `cause` until the change `path` for `space` arrives, for at most [`BOUND`].
fn change_after(
    rx: &mut UnboundedReceiver<FileChange>,
    space: &SpaceId,
    path: &str,
    mut cause: impl FnMut(),
) -> bool {
    let rt = runtime();
    let deadline = Instant::now() + BOUND;
    while Instant::now() < deadline {
        cause();
        let next = rt.block_on(async { tokio::time::timeout(SLICE, rx.recv()).await });
        if let Ok(Some(change)) = next {
            if change.space == *space && change.path == path {
                return true;
            }
        }
    }
    false
}

/// How long a change to `.workspace/` itself may take to be seen and followed: well under the
/// 30 s check of the watches, so only the check every second passes it.
const SOON: Duration = Duration::from_secs(12);

/// A watcher whose notify watch is armed but never reports an event, so only the check every
/// second sees a change.
fn start_without_events(space: &SpaceId) -> (SpaceWatcher, UnboundedReceiver<FileChange>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let watcher = SpaceWatcher::without_events(tx).unwrap();
    watcher.watch(space).unwrap();
    (watcher, rx)
}

/// Waits until every top-level change of `space` was reported and its `.workspace/` is watched,
/// or not, as `armed` says; then drops what else arrived.
fn followed(
    watcher: &SpaceWatcher,
    rx: &mut UnboundedReceiver<FileChange>,
    space: &SpaceId,
    armed: bool,
    what: &str,
) {
    let deadline = Instant::now() + SOON;
    let mut missing = vec![
        "layout.json",
        "panels",
        "settings.json",
        "plugins.lock.json",
    ];
    while !missing.is_empty() || watcher.is_armed(space) != armed {
        while let Ok(change) = rx.try_recv() {
            missing.retain(|path| *path != change.path);
        }
        assert!(
            Instant::now() < deadline,
            "{what}: not reported: {missing:?}, watched: {}",
            watcher.is_armed(space)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    while rx.try_recv().is_ok() {}
}

/// Writes `layout.json` in `folder` until it is reported.
fn assert_reported(rx: &mut UnboundedReceiver<FileChange>, space: &SpaceId, folder: &Path) {
    let mut round = 0;
    let seen = change_after(rx, space, "layout.json", || {
        round += 1;
        fs::write(folder.join("layout.json"), format!("edit {round}")).unwrap();
    });
    assert!(seen, "an edit was not reported");
}

fn scratch_space() -> (ShortTempDir, SpaceId) {
    let scratch = ShortTempDir::new();
    let folder = scratch.path().join("project");
    fs::create_dir(&folder).unwrap();
    let space = SpaceId(folder.to_str().unwrap().to_string());
    (scratch, space)
}

#[test]
fn only_the_workspace_is_watched() {
    let (_scratch, space) = scratch_space();
    let workspace = Path::new(&space.0).join(".workspace");
    let (watcher, mut rx) = start_without_events(&space);
    assert!(!watcher.is_armed(&space));
    assert!(watcher.watched_paths().is_empty());
    fs::create_dir(&workspace).unwrap();
    followed(&watcher, &mut rx, &space, true, "created");
    assert_eq!(watcher.watched_paths(), [workspace]);
}

/// Made, removed, made again, and replaced by a rename: each is seen by the check alone, and the
/// watch follows.
#[test]
fn a_workspace_made_removed_or_replaced_is_followed_with_no_event() {
    let (scratch, space) = scratch_space();
    let workspace = Path::new(&space.0).join(".workspace");
    let (watcher, mut rx) = start_without_events(&space);
    for cycle in 1..=2 {
        fs::create_dir(&workspace).unwrap();
        followed(&watcher, &mut rx, &space, true, "created");
        fs::write(workspace.join("layout.json"), format!("{cycle}")).unwrap();
        fs::remove_dir_all(&workspace).unwrap();
        followed(&watcher, &mut rx, &space, false, "removed");
        assert!(watcher.watched_paths().is_empty());
    }
    fs::create_dir(&workspace).unwrap();
    followed(&watcher, &mut rx, &space, true, "created again");
    assert_eq!(watcher.arms(), 3);

    let next = scratch.path().join("next");
    fs::create_dir(&next).unwrap();
    fs::rename(&workspace, scratch.path().join("old")).unwrap();
    fs::rename(&next, &workspace).unwrap();
    let deadline = Instant::now() + SOON;
    while watcher.arms() < 4 {
        assert!(Instant::now() < deadline, "the new folder was never armed");
        std::thread::sleep(Duration::from_millis(20));
    }
    followed(&watcher, &mut rx, &space, true, "replaced");
    assert_eq!(watcher.watched_paths(), std::slice::from_ref(&workspace));
    assert_reported(&mut rx, &space, &workspace);
}

/// A symlinked `.workspace` is watched like any other, though the check stamps only the link and
/// the store refuses to read through it.
#[test]
fn a_symlinked_workspace_is_seen_and_watched() {
    let (scratch, space) = scratch_space();
    let workspace = Path::new(&space.0).join(".workspace");
    let target = scratch.path().join("elsewhere");
    fs::create_dir(&target).unwrap();
    let (watcher, mut rx) = start_without_events(&space);
    std::os::unix::fs::symlink(&target, &workspace).unwrap();
    followed(&watcher, &mut rx, &space, true, "linked");
    fs::remove_file(&workspace).unwrap();
    followed(&watcher, &mut rx, &space, false, "unlinked");
    assert!(watcher.watched_paths().is_empty());
    fs::create_dir(&workspace).unwrap();
    followed(&watcher, &mut rx, &space, true, "a real folder");
    assert_reported(&mut rx, &space, &workspace);
}

#[test]
fn a_replaced_project_folder_is_followed() {
    let (scratch, space) = scratch_space();
    let project = Path::new(&space.0);
    let workspace = project.join(".workspace");
    fs::create_dir(&workspace).unwrap();
    let (watcher, mut rx) = start_without_events(&space);
    assert!(watcher.is_armed(&space));

    fs::rename(project, scratch.path().join("moved")).unwrap();
    followed(&watcher, &mut rx, &space, false, "moved away");
    let next = scratch.path().join("next");
    fs::create_dir_all(next.join(".workspace")).unwrap();
    fs::rename(&next, project).unwrap();
    followed(&watcher, &mut rx, &space, true, "another project");
    assert_reported(&mut rx, &space, &workspace);
}

/// Each call of the file store that used a `.workspace/` no check sees, since it came after one
/// and went before the next, has everything reported, so the daemon reads again (#483).
#[test]
fn every_store_call_on_a_workspace_no_check_sees_is_reported() {
    let calls = [
        "layout.json",
        "settings.json",
        "plugins.lock.json",
        "panels/p/panel.json",
        "list",
        "write",
        "write_project",
    ];
    for call in calls {
        let (_dir, space) = scratch_space();
        let workspace = Path::new(&space.0).join(".workspace");
        let store = FsFileStore::without_events();
        runtime().block_on(async {
            let mut changes = store.changes();
            store.watch(&space).await.unwrap();
            if !call.starts_with("write") {
                fs::create_dir_all(workspace.join("panels/p")).unwrap();
                for file in &calls[..4] {
                    fs::write(workspace.join(file), "{}").unwrap();
                }
            }
            let found = match call {
                "list" => store.list_dir(&space, "panels", 9).await.unwrap().is_some(),
                "write" => store.write(&space, "layout.json", vec![1]).await.is_ok(),
                "write_project" => {
                    let written = store.write_project(&space, "layout.json", vec![1]).await;
                    written.is_ok()
                }
                file => store.read(&space, file, 9).await.unwrap().is_some(),
            };
            assert!(found, "{call}");
            fs::remove_dir_all(&workspace).unwrap();

            everything_reported(&mut changes, call).await;
        });
    }
}

async fn everything_reported(changes: &mut BoxStream<'static, FileChange>, what: &str) {
    for path in [
        "layout.json",
        "panels",
        "settings.json",
        "plugins.lock.json",
    ] {
        let change = tokio::time::timeout(Duration::from_secs(10), changes.next()).await;
        let change = change.unwrap_or_else(|_| panic!("{what}: {path} not reported"));
        assert_eq!(change.unwrap().path, path, "{what}");
    }
}

/// A `.workspace/` that is there only while a call runs, one a write made included, and one that
/// is away only while a call runs: the same is there as the call starts and as it ends (#483).
#[test]
fn a_workspace_that_comes_or_goes_only_during_a_call_is_reported() {
    let cases = [
        ("read", false),
        ("list", false),
        ("write", false),
        ("write_project", false),
        ("read", true),
        ("list", true),
        ("remove_file", true),
        ("remove_dir", true),
    ];
    for (call, away) in cases {
        let what = format!("{call}, away: {away}");
        let (_dir, space) = scratch_space();
        let workspace = Path::new(&space.0).join(".workspace");
        let aside = workspace.with_file_name("aside");
        let make = |workspace: &Path| {
            fs::create_dir_all(workspace.join("panels")).unwrap();
            fs::write(workspace.join("layout.json"), "{}").unwrap();
        };
        if away {
            make(&workspace);
        }
        let store = FsFileStore::without_events();
        store.on_call({
            let (workspace, writes) = (workspace.clone(), call.starts_with("write"));
            move |_, ending| match (away, ending) {
                (true, false) => fs::rename(&workspace, &aside).unwrap(),
                (true, true) => fs::rename(&aside, &workspace).unwrap(),
                (false, false) if writes => {}
                (false, false) => make(&workspace),
                (false, true) => fs::remove_dir_all(&workspace).unwrap(),
            }
        });
        runtime().block_on(async {
            let mut changes = store.changes();
            store.watch(&space).await.unwrap();
            let layout = "layout.json";
            // Whether the call found the folder.
            let found = match call {
                "read" => store.read(&space, layout, 9).await.unwrap().is_some(),
                "list" => store.list_dir(&space, "panels", 9).await.unwrap().is_some(),
                "write" => store.write(&space, layout, vec![1]).await.is_ok(),
                "write_project" => store.write_project(&space, layout, vec![1]).await.is_ok(),
                "remove_file" => store.remove_file(&space, layout).await.is_err(),
                _ => store.remove_dir(&space, "panels").await.is_err(),
            };
            assert_eq!(found, !away, "{what}");
            assert_eq!(workspace.join("panels").exists(), away, "{what}");
            everything_reported(&mut changes, &what).await;
        });
    }
}

/// A call whose space or path is refused looks at no `.workspace/`: a relative space would name
/// one under the daemon's own folder.
#[test]
fn a_refused_call_notes_no_workspace() {
    let (_dir, space) = scratch_space();
    let store = FsFileStore::without_events();
    store.on_call(|space, _| panic!("noted {space:?}"));
    runtime().block_on(async {
        for (space, path) in [
            (&SpaceId("relative".into()), "panels"),
            (&space, "../panels"),
        ] {
            assert!(store.read(space, path, 9).await.is_err());
            assert!(store.list_dir(space, path, 9).await.is_err());
            assert!(store.write(space, path, vec![1]).await.is_err());
            assert!(store.write_project(space, path, vec![1]).await.is_err());
            assert!(store.remove_file(space, path).await.is_err());
            assert!(store.remove_dir(space, path).await.is_err());
        }
    });
}

/// The production watcher, with real events and the check: a folder made again and again is
/// followed each time and registered once.
#[test]
fn rearm_never_registers_a_path_twice() {
    let (_scratch, space) = scratch_space();
    let workspace = Path::new(&space.0).join(".workspace");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let watcher = SpaceWatcher::new(tx).unwrap();
    watcher.watch(&space).unwrap();
    for _ in 0..3 {
        fs::create_dir(&workspace).unwrap();
        followed(&watcher, &mut rx, &space, true, "created");
        assert_eq!(watcher.watched_paths(), std::slice::from_ref(&workspace));
        assert_reported(&mut rx, &space, &workspace);
        fs::remove_dir_all(&workspace).unwrap();
        followed(&watcher, &mut rx, &space, false, "removed");
        assert!(watcher.watched_paths().is_empty());
    }
}

/// The production watcher again, with cycles quicker than the check and of many lengths, so a
/// folder comes and goes at any point of a check or of an event's delivery.
#[test]
fn quick_cycles_end_watched_as_the_disk_is() {
    let (_scratch, space) = scratch_space();
    let workspace = Path::new(&space.0).join(".workspace");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let watcher = SpaceWatcher::new(tx).unwrap();
    watcher.watch(&space).unwrap();
    for present in [false, true] {
        for cycle in 0..40u64 {
            fs::create_dir(&workspace).unwrap();
            std::thread::sleep(Duration::from_millis(cycle * 7 % 60));
            fs::remove_dir_all(&workspace).unwrap();
            std::thread::sleep(Duration::from_millis(cycle * 11 % 40));
        }
        // Seen, whatever became of the cycles, and then gone if it should be.
        fs::create_dir(&workspace).unwrap();
        followed_state(&watcher, &space, true, "present");
        assert_reported(&mut rx, &space, &workspace);
        if present {
            assert_eq!(watcher.watched_paths(), std::slice::from_ref(&workspace));
        } else {
            // The arm's own report has gone out by now, so only the removal's is left to see.
            std::thread::sleep(Duration::from_millis(100));
            while rx.try_recv().is_ok() {}
            fs::remove_dir_all(&workspace).unwrap();
            followed(&watcher, &mut rx, &space, false, "removed");
            assert!(watcher.watched_paths().is_empty());
        }
    }
}

/// Waits until `space`'s `.workspace/` is watched, or not, as `armed` says.
fn followed_state(watcher: &SpaceWatcher, space: &SpaceId, armed: bool, what: &str) {
    let deadline = Instant::now() + SOON;
    while watcher.is_armed(space) != armed {
        assert!(Instant::now() < deadline, "{what}: not followed");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Long enough for two checks of the files.
const TWO_CHECKS: Duration = Duration::from_millis(2_500);

/// Whether a change of `space` is waiting, taking what is there.
fn reported(rx: &mut UnboundedReceiver<FileChange>, space: &SpaceId) -> bool {
    std::iter::from_fn(|| rx.try_recv().ok()).any(|change| change.space == *space)
}

/// The production watcher: a space that is no longer watched reports neither by event nor by
/// check, its neighbour still does, and once watched again it reports later edits.
#[test]
fn an_unwatched_space_is_silent_until_it_is_watched_again() {
    let (_a, space) = scratch_space();
    let (_b, neighbour) = scratch_space();
    let workspace = Path::new(&space.0).join(".workspace");
    let beside = Path::new(&neighbour.0).join(".workspace");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let watcher = SpaceWatcher::new(tx).unwrap();
    for (space, workspace) in [(&space, &workspace), (&neighbour, &beside)] {
        fs::create_dir(workspace).unwrap();
        watcher.watch(space).unwrap();
        assert_reported(&mut rx, space, workspace);
    }
    // A last check of the edits above.
    std::thread::sleep(TWO_CHECKS);

    watcher.unwatch(&space);
    watcher.unwatch(&space);
    assert!(!watcher.is_armed(&space));
    assert_eq!(watcher.watched_paths(), std::slice::from_ref(&beside));
    std::thread::sleep(Duration::from_millis(100));
    while rx.try_recv().is_ok() {}
    fs::write(workspace.join("settings.json"), "{}").unwrap();
    std::thread::sleep(TWO_CHECKS);
    assert!(!reported(&mut rx, &space), "reported while unwatched");
    assert_reported(&mut rx, &neighbour, &beside);

    watcher.watch(&space).unwrap();
    assert_reported(&mut rx, &space, &workspace);
    assert_reported(&mut rx, &neighbour, &beside);
}

/// Two spaces whose paths lead to one folder, as a client can open: FSEvents watches it once, so
/// whichever goes must leave it watched for the other.
#[test]
fn unwatching_one_spelling_of_a_folder_keeps_the_other() {
    for first in [0, 1] {
        let (scratch, space) = scratch_space();
        let workspace = Path::new(&space.0).join(".workspace");
        fs::create_dir(&workspace).unwrap();
        let link = scratch.path().join("link");
        std::os::unix::fs::symlink(&space.0, &link).unwrap();
        let spaces = [space, SpaceId(link.to_str().unwrap().to_string())];
        let (tx, mut rx) = mpsc::unbounded_channel();
        // Events alone: the check would report the edits whatever is watched.
        let watcher = SpaceWatcher::with_arm_retry(tx, NO_CHECK).unwrap();
        for space in &spaces {
            watcher.watch(space).unwrap();
        }
        assert_eq!(watcher.watched_paths().len(), 2);
        let (gone, kept) = (&spaces[first], &spaces[1 - first]);
        watcher.unwatch(gone);
        assert_eq!(
            watcher.watched_paths(),
            [Path::new(&kept.0).join(".workspace")]
        );
        std::thread::sleep(Duration::from_millis(100));
        while rx.try_recv().is_ok() {}
        assert_reported(&mut rx, kept, &workspace);
        std::thread::sleep(TWO_CHECKS);
        assert!(!reported(&mut rx, gone), "{first}");
        watcher.unwatch(kept);
        assert!(watcher.watched_paths().is_empty());
    }
}

/// A project folder deleted before its space is unwatched, whether or not the watcher noticed.
#[test]
fn unwatching_a_deleted_project_leaves_nothing_and_it_can_return() {
    for noticed in [false, true] {
        let (_scratch, space) = scratch_space();
        let workspace = Path::new(&space.0).join(".workspace");
        fs::create_dir(&workspace).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let watcher = SpaceWatcher::new(tx).unwrap();
        watcher.watch(&space).unwrap();
        fs::remove_dir_all(&space.0).unwrap();
        if noticed {
            followed(&watcher, &mut rx, &space, false, "deleted");
        }
        watcher.unwatch(&space);
        assert!(watcher.watched_paths().is_empty(), "{noticed}");
        assert!(watcher.watch(&space).is_err(), "there is no folder");
        assert!(watcher.watched_paths().is_empty(), "{noticed}");

        std::thread::sleep(Duration::from_millis(100));
        while rx.try_recv().is_ok() {}
        fs::create_dir_all(&workspace).unwrap();
        watcher.watch(&space).unwrap();
        assert!(watcher.is_armed(&space), "{noticed}");
        assert_reported(&mut rx, &space, &workspace);
    }
}

/// Watched and unwatched in quick turns while its `.workspace/` comes and goes, so an unwatch
/// meets an arm, a check and an event at any point. The last call decides.
#[test]
fn quick_unwatches_leave_what_the_last_call_asked_for() {
    let (_scratch, space) = scratch_space();
    let workspace = Path::new(&space.0).join(".workspace");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let watcher = SpaceWatcher::new(tx).unwrap();
    std::thread::scope(|scope| {
        let folder = scope.spawn(|| {
            for cycle in 0..60u64 {
                fs::create_dir(&workspace).unwrap();
                std::thread::sleep(Duration::from_millis(cycle * 7 % 40));
                fs::remove_dir_all(&workspace).unwrap();
                std::thread::sleep(Duration::from_millis(cycle * 11 % 30));
            }
        });
        let mut turn = 0;
        while !folder.is_finished() {
            watcher.watch(&space).unwrap();
            std::thread::sleep(Duration::from_millis(turn * 5 % 23));
            watcher.unwatch(&space);
            assert!(watcher.watched_paths().is_empty(), "turn {turn}");
            turn += 1;
        }
    });
    fs::create_dir(&workspace).unwrap();
    std::thread::sleep(TWO_CHECKS);
    assert!(watcher.watched_paths().is_empty(), "armed while unwatched");
    watcher.watch(&space).unwrap();
    assert_eq!(watcher.watched_paths(), std::slice::from_ref(&workspace));
    assert_reported(&mut rx, &space, &workspace);
}

#[test]
fn failed_watch_is_not_registered() {
    let scratch = ShortTempDir::new();
    let folder = scratch.path().join("later");
    let space = SpaceId(folder.to_str().unwrap().to_string());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let watcher = SpaceWatcher::with_arm_retry(tx, NO_CHECK).unwrap();
    assert!(watcher.watch(&space).is_err());
    fs::write(&folder, "").unwrap();
    assert!(
        watcher.watch(&space).is_err(),
        "a file is no project folder"
    );
    fs::remove_file(&folder).unwrap();
    assert!(watcher.watched_paths().is_empty());
    fs::create_dir_all(folder.join(".workspace")).unwrap();
    watcher.watch(&space).unwrap();
    let mut round = 0;
    let seen = change_after(&mut rx, &space, "layout.json", || {
        round += 1;
        fs::write(folder.join(".workspace/layout.json"), format!("{round}")).unwrap();
    });
    assert!(seen, "the space was not watched after the second attempt");
}

#[test]
fn classify_maps_a_rescan_to_every_space() {
    let (a, b) = (
        SpaceId("/work/a".to_string()),
        SpaceId("/work/b".to_string()),
    );
    let mut roots = roots(&a);
    assert!(roots.add(&b));
    let rescan = Event::new(EventKind::Other).set_flag(Flag::Rescan);
    assert_eq!(
        classify(&rescan, &roots),
        [
            layout_change(&a),
            panels_change(&a, "panels"),
            named(&a, "settings.json"),
            named(&a, "plugins.lock.json"),
            layout_change(&b),
            panels_change(&b, "panels"),
            named(&b, "settings.json"),
            named(&b, "plugins.lock.json")
        ]
    );
    assert_eq!(classify(&Event::new(EventKind::Other), &roots), []);
}

#[test]
fn real_watcher_reports_outside_edit() {
    let (_scratch, space) = scratch_space();
    let workspace = Path::new(&space.0).join(".workspace");
    fs::create_dir(&workspace).unwrap();
    let (_watcher, mut rx) = start(&space);
    let mut round = 0;
    let seen = change_after(&mut rx, &space, "layout.json", || {
        round += 1;
        fs::write(workspace.join("layout.json"), format!("edit {round}")).unwrap();
    });
    assert!(seen, "the edit was never reported");
    let seen = change_after(&mut rx, &space, "layout.json", || {
        let _ = fs::remove_file(workspace.join("layout.json"));
    });
    assert!(seen, "the removal was never reported");
}

#[test]
fn real_watcher_reports_rename_write() {
    let (_scratch, space) = scratch_space();
    let workspace = Path::new(&space.0).join(".workspace");
    fs::create_dir(&workspace).unwrap();
    let (_watcher, mut rx) = start(&space);
    let mut round = 0;
    let seen = change_after(&mut rx, &space, "layout.json", || {
        round += 1;
        let temp = workspace.join(format!(".layout.json.tmp-{round}"));
        fs::write(&temp, format!("renamed {round}")).unwrap();
        fs::rename(&temp, workspace.join("layout.json")).unwrap();
    });
    assert!(seen, "the rename was never reported");
}

#[test]
fn real_watcher_reports_panel_file_edits() {
    let (_scratch, space) = scratch_space();
    let folder = Path::new(&space.0).join(".workspace/panels/p1");
    fs::create_dir_all(&folder).unwrap();
    let (_watcher, mut rx) = start(&space);
    let mut round = 0;
    let seen = change_after(&mut rx, &space, "panels/p1/panel.json", || {
        round += 1;
        fs::write(folder.join("panel.json"), format!("edit {round}")).unwrap();
    });
    assert!(seen, "the panel.json edit was never reported");
    let seen = change_after(&mut rx, &space, "panels/p1/diagram.mmd", || {
        round += 1;
        let temp = folder.join(format!(".diagram.mmd.tmp-{round}"));
        fs::write(&temp, format!("graph {round}")).unwrap();
        fs::rename(&temp, folder.join("diagram.mmd")).unwrap();
    });
    assert!(seen, "the diagram.mmd rename was never reported");
    let seen = change_after(&mut rx, &space, "panels", || {
        round += 1;
        fs::create_dir_all(Path::new(&space.0).join(format!(".workspace/panels/q{round}")))
            .unwrap();
    });
    assert!(seen, "a new panel folder was never reported");
}

fn named(space: &SpaceId, path: &str) -> FileChange {
    FileChange {
        space: space.clone(),
        path: path.to_string(),
    }
}

#[test]
fn space_settings_and_lockfile_changes_are_reported() {
    let space = SpaceId("/work/project".to_string());
    let roots = roots(&space);
    for name in ["settings.json", "plugins.lock.json"] {
        let path = PathBuf::from("/work/project/.workspace").join(name);
        for kind in [
            EventKind::Create(CreateKind::File),
            EventKind::Modify(ModifyKind::Data(DataChange::Any)),
            EventKind::Remove(RemoveKind::File),
        ] {
            assert_eq!(
                classify(&event(kind, &[&path]), &roots),
                [named(&space, name)],
                "{name}"
            );
        }
    }
    let temp = Path::new("/work/project/.workspace/.settings.json.tmp-1-0");
    let settings = Path::new("/work/project/.workspace/settings.json");
    let renamed = event(
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
        &[temp, settings],
    );
    assert_eq!(classify(&renamed, &roots), [named(&space, "settings.json")]);
}

#[test]
fn a_rescan_reports_them() {
    let first = SpaceId("/work/one".to_string());
    let second = SpaceId("/work/two".to_string());
    let mut roots = roots(&first);
    assert!(roots.add(&second));
    let rescan = Event::new(EventKind::Other).set_flag(Flag::Rescan);
    let mut expected = Vec::new();
    for space in [&first, &second] {
        for path in [
            "layout.json",
            "panels",
            "settings.json",
            "plugins.lock.json",
        ] {
            expected.push(named(space, path));
        }
    }
    assert_eq!(classify(&rescan, &roots), expected);
}

#[test]
fn dot_temp_files_are_not() {
    let space = SpaceId("/work/project".to_string());
    let roots = roots(&space);
    for name in [
        ".settings.json.tmp-1-0",
        ".plugins.lock.json.tmp-1-0",
        ".settings.json",
        ".plugins.lock.json",
    ] {
        let path = PathBuf::from("/work/project/.workspace").join(name);
        assert_eq!(
            classify(
                &event(EventKind::Create(CreateKind::File), &[&path]),
                &roots
            ),
            [],
            "{name}"
        );
    }
    let nested = Path::new("/work/project/.workspace/sub/settings.json");
    assert_eq!(
        classify(
            &event(EventKind::Create(CreateKind::File), &[nested]),
            &roots
        ),
        []
    );
}
