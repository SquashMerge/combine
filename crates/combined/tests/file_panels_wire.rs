#![cfg(feature = "test-support")]
//! File panels through the daemon: a project file on the real file system, shown in a panel, as a
//! client sees it over the socket (#380).

mod daemon_support;
mod panel_support;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, DaemonMessage, ErrorCode, Files, FollowedFile, GetPanel, GetPanelResult,
    ListFiles, OpenFile, Panel, PanelPart, PanelState, PanelSummary, Panels, RequestId,
};
use combined::adapters::fs::thread_store::FsThreadStore;
use combined::core::{PanelCreate, LAYOUT_FILE};
use combined::model::{FollowedPath, PanelBody, Thread};
use combined::ports::{StoreError, ThreadStore, WallClock};
use daemon_support::{wait_until, WireClient};
use panel_support::{markdown, named, next_panels, watch_panels, PanelRig, ANSWER_WAIT};
use serde_json::Value;

const PLAN: &str = "docs/plan.md";
/// Longer than two checks of the followed files and a debounce.
const QUIET: Duration = Duration::from_millis(1_400);

fn file_panel(id: &str) -> PanelCreate {
    named(
        id,
        PanelCreate {
            body: PanelBody::File(FollowedPath::parse(PLAN).unwrap()),
            ..markdown("")
        },
    )
}

fn plan(rig: &PanelRig) -> PathBuf {
    PathBuf::from(&rig.space.0).join(PLAN)
}

fn write(rig: &PanelRig, text: &str) {
    fs::create_dir_all(plan(rig).parent().unwrap()).unwrap();
    fs::write(plan(rig), text).unwrap();
}

/// Saves as an editor does: whole, with a rename over the file.
fn save(rig: &PanelRig, text: &str) {
    let temp = plan(rig).with_extension("tmp");
    fs::write(&temp, text).unwrap();
    fs::rename(temp, plan(rig)).unwrap();
}

/// A daemon whose panel `plan` shows `docs/plan.md`, which holds `one`, and a client that
/// watches the space and was told so.
fn shown() -> (PanelRig, WireClient, PanelSummary) {
    let rig = PanelRig::new();
    rig.spawn_terminal();
    write(&rig, "one");
    rig.create_when_loaded(file_panel("plan")).unwrap();
    let mut client = rig.client();
    let (_, first) = watch_panels(&mut client, &rig.space, 1);
    let entry = entry_until(&client, first, |entry| entry.state == PanelState::Validated);
    (rig, client, entry)
}

fn entry(panels: &Panels) -> Option<PanelSummary> {
    panels.panels.iter().find(|e| e.id == "plan").cloned()
}

/// The entry of `plan` once `until` holds of it, in `first` or a later push.
fn entry_until(
    client: &WireClient,
    first: Panels,
    until: impl Fn(&PanelSummary) -> bool,
) -> PanelSummary {
    let mut panels = first;
    loop {
        if let Some(entry) = entry(&panels).filter(|entry| until(entry)) {
            return entry;
        }
        panels = next_panels(client, ANSWER_WAIT).expect("the panel never got there");
    }
}

fn pushed(client: &WireClient, until: impl Fn(&PanelSummary) -> bool) -> PanelSummary {
    let next = next_panels(client, ANSWER_WAIT).expect("no panels were pushed");
    entry_until(client, next, until)
}

fn source(rig: &PanelRig, client: &mut WireClient, request: u64) -> (u64, String) {
    client.send(&ClientMessage::GetPanel(GetPanel {
        request: RequestId(request),
        space: rig.space.0.clone(),
        panel: "plan".to_owned(),
        from: None,
    }));
    loop {
        match client.recv() {
            DaemonMessage::Panel(panel) => return (panel.revision, panel.source),
            DaemonMessage::Error(error) => panic!("{error:?}"),
            _ => {}
        }
    }
}

fn file(problem: Option<&str>) -> Option<Box<FollowedFile>> {
    Some(Box::new(FollowedFile {
        path: PLAN.to_owned(),
        problem: problem.map(str::to_owned),
    }))
}

#[test]
fn a_save_reaches_the_client_as_a_new_revision() {
    let (rig, mut client, first) = shown();
    assert_eq!(first.file, file(None));
    assert_eq!(first.title.as_deref(), Some(PLAN));
    assert_eq!(
        source(&rig, &mut client, 5),
        (first.revision, "one".to_owned())
    );

    // The save empties the file before it writes the text, and that may be a revision too.
    write(&rig, "two, and longer");
    let mut before = first.revision;
    loop {
        let next = pushed(&client, |entry| entry.revision > before);
        assert_eq!(next.state, PanelState::Validated);
        assert_eq!(next.file, file(None));
        let (revision, text) = source(&rig, &mut client, 6);
        if text == "two, and longer" {
            break;
        }
        assert_eq!((revision, text.as_str()), (next.revision, ""));
        before = next.revision;
    }
}

#[test]
fn an_atomic_save_shows_no_problem() {
    let (rig, mut client, first) = shown();
    save(&rig, "two, and longer");
    let next = pushed(&client, |entry| {
        assert_eq!(entry.file, file(None), "a problem was shown");
        entry.revision > first.revision
    });
    assert_eq!(
        source(&rig, &mut client, 5),
        (next.revision, "two, and longer".to_owned())
    );
    assert!(next_panels(&client, QUIET).is_none(), "one save, one push");
}

#[test]
fn a_deleted_file_shows_its_problem_beside_the_text() {
    let (rig, mut client, first) = shown();
    fs::remove_file(plan(&rig)).unwrap();
    let gone = pushed(&client, |entry| entry.file != file(None));
    assert_eq!(gone.file, file(Some("the file doesn't exist")));
    assert_eq!(
        (gone.state, gone.revision),
        (PanelState::Validated, first.revision)
    );
    assert_eq!(gone.error, None);
    assert_eq!(source(&rig, &mut client, 5).1, "one");
}

#[test]
fn a_restart_reads_the_file_again() {
    let (mut rig, client, _) = shown();
    drop(client);
    write(&rig, "meanwhile");
    rig.restart();
    rig.spawn_terminal();
    rig.wait_panels_served();
    let (_, text) = rig.wait_state("plan", PanelState::Validated);
    assert_eq!(text, "meanwhile");

    fs::remove_file(plan(&rig)).unwrap();
    rig.restart();
    rig.spawn_terminal();
    rig.wait_panels_served();
    let (view, text) = rig.wait_state("plan", PanelState::Failed);
    assert_eq!(text, "");
    assert_eq!(view.error.unwrap().code, "file_missing");
    // It is followed though it was never there for this daemon.
    save(&rig, "back");
    assert_eq!(rig.wait_state("plan", PanelState::Validated).1, "back");
}

#[test]
fn remove_never_touches_the_file() {
    let (rig, client, _) = shown();
    // The file changes while the panel is removed.
    write(&rig, "changing");
    rig.panels.remove(&rig.space, "plan").unwrap();
    assert!(wait_until(ANSWER_WAIT, || rig
        .bytes("panels/plan/panel.json")
        .is_none()));
    assert_eq!(rig.remove_count("panels/plan/content.md"), 0);
    assert_eq!(fs::read_to_string(plan(&rig)).unwrap(), "changing");
    write(&rig, "after");
    let deadline = Instant::now() + QUIET;
    while let Some(panels) =
        next_panels(&client, deadline.saturating_duration_since(Instant::now()))
    {
        assert!(
            panels.panels.is_empty() || panels.panels[0].state == PanelState::Validated,
            "{panels:?}"
        );
    }
    assert_eq!(fs::read_to_string(plan(&rig)).unwrap(), "after");
    assert_eq!(rig.write_count("panels/plan/content.md"), 0);
}

#[test]
fn a_file_panel_has_no_loader_result() {
    let (rig, mut client, _) = shown();
    client.send(&ClientMessage::GetPanelResult(GetPanelResult {
        request: RequestId(9),
        space: rig.space.0.clone(),
        panel: "plan".to_owned(),
        result_id: 1,
    }));
    loop {
        if let DaemonMessage::Error(error) = client.recv() {
            assert_eq!(error.request, Some(RequestId(9)));
            assert_eq!(error.code, ErrorCode::InvalidRequest);
            return;
        }
    }
}

/// The panels of the tiles `main` and `side` of the stored layout.
fn tiles(rig: &PanelRig) -> Option<[Value; 2]> {
    let layout: Value = serde_json::from_slice(&rig.bytes(LAYOUT_FILE)?).unwrap();
    let root = &layout["root"];
    Some([root["a"]["panels"].clone(), root["b"]["panels"].clone()])
}

fn two_tiles(rig: &PanelRig, side: &str) {
    let layout = format!(
        r#"{{"version":1,"root":{{"type":"split","dir":"h","ratio":0.5,
        "a":{{"type":"tile","id":"main","panels":[],"active":null}},
        "b":{{"type":"tile","id":"side","panels":[{side}],"active":null}}}}}}"#
    );
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, layout.into_bytes());
}

#[test]
fn a_create_for_an_open_file_places_only_a_panel_in_no_tile() {
    let rig = PanelRig::new();
    rig.spawn_terminal();
    write(&rig, "one");
    two_tiles(&rig, "");
    let in_tile = |tile: &str| PanelCreate {
        placement: Some(tile.to_owned()),
        ..file_panel("plan")
    };
    let wait = |expected: [Value; 2]| {
        assert!(
            wait_until(ANSWER_WAIT, || tiles(&rig).as_ref() == Some(&expected)),
            "{:?}",
            tiles(&rig)
        );
    };
    let empty = || serde_json::json!([]);
    let plan = || serde_json::json!(["plan"]);
    rig.create_when_loaded(in_tile("side")).unwrap();
    wait([empty(), plan()]);
    let writes = rig.write_count(LAYOUT_FILE);

    // It is in a tile, so it stays there.
    let again = rig.create(PanelCreate {
        id: None,
        ..in_tile("main")
    });
    assert_eq!(again.unwrap().id, "plan");
    std::thread::sleep(QUIET);
    assert_eq!(tiles(&rig), Some([empty(), plan()]));
    assert_eq!(rig.write_count(LAYOUT_FILE), writes);

    // Its tab goes, and the panel stays: it lands where the next call says.
    two_tiles(&rig, "");
    wait([empty(), empty()]);
    std::thread::sleep(QUIET);
    rig.create(in_tile("main")).unwrap();
    wait([plan(), empty()]);
}

#[test]
fn a_repeated_idempotency_key_places_nothing() {
    let rig = PanelRig::new();
    rig.spawn_terminal();
    write(&rig, "one");
    two_tiles(&rig, "");
    let keyed = |tile: &str| PanelCreate {
        placement: Some(tile.to_owned()),
        idempotency_key: Some("k1".to_owned()),
        ..file_panel("plan")
    };
    let empty = || serde_json::json!([]);
    let plan = || serde_json::json!(["plan"]);
    let wait = |expected: [Value; 2]| {
        assert!(
            wait_until(ANSWER_WAIT, || tiles(&rig).as_ref() == Some(&expected)),
            "{:?}",
            tiles(&rig)
        );
    };
    rig.create_when_loaded(keyed("side")).unwrap();
    wait([empty(), plan()]);
    two_tiles(&rig, "");
    wait([empty(), empty()]);
    std::thread::sleep(QUIET);
    assert_eq!(rig.create(keyed("main")).unwrap().id, "plan");
    std::thread::sleep(QUIET);
    assert_eq!(tiles(&rig), Some([empty(), empty()]));

    // Without the key it is found by its file, and goes where the call says.
    rig.create(PanelCreate {
        idempotency_key: None,
        ..keyed("main")
    })
    .unwrap();
    wait([plan(), empty()]);
}

/// Asks for a part of the panel's text and returns the answer.
fn part(
    rig: &PanelRig,
    client: &mut WireClient,
    request: u64,
    from: Option<(u64, u32)>,
) -> Result<Panel, (ErrorCode, String)> {
    client.send(&ClientMessage::GetPanel(GetPanel {
        request: RequestId(request),
        space: rig.space.0.clone(),
        panel: "plan".to_owned(),
        from: from.map(|(revision, offset)| PanelPart { revision, offset }),
    }));
    loop {
        match client.recv() {
            DaemonMessage::Panel(panel) if panel.request == RequestId(request) => return Ok(panel),
            DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                return Err((error.code, error.message))
            }
            _ => {}
        }
    }
}

/// `bytes` bytes of lines that say `word`.
fn long(word: &str, bytes: usize) -> String {
    let line = format!("{word} \u{20ac} {}\n", "-".repeat(60));
    let mut text = line.repeat(bytes / line.len());
    text.push_str(&"x".repeat(bytes - text.len()));
    text
}

#[test]
fn a_save_between_parts_starts_over() {
    let (rig, mut client, first) = shown();
    let old = long("old", 1_300_000);
    save(&rig, &old);
    let large = pushed(&client, |entry| entry.revision > first.revision);
    let one = part(&rig, &mut client, 5, None).unwrap();
    assert_eq!(one.revision, large.revision);
    let next = one.next.expect("more than one part");
    assert_eq!(one.source, old[..next as usize]);

    let new = long("new", 1_300_000);
    save(&rig, &new);
    pushed(&client, |entry| entry.revision > large.revision);
    let again = part(&rig, &mut client, 6, Some((one.revision, next))).unwrap();
    assert!(again.revision > one.revision);
    let next = again.next.expect("more than one part");
    assert_eq!(again.source, new[..next as usize]);
    let last = part(&rig, &mut client, 7, Some((again.revision, next))).unwrap();
    assert_eq!((last.revision, last.next), (again.revision, None));
    assert!(again.source + &last.source == new);
}

#[test]
fn a_part_must_start_at_a_character() {
    let (rig, mut client, first) = shown();
    save(&rig, "a\u{20ac}b");
    let shown = pushed(&client, |entry| entry.revision > first.revision);
    let at = |offset| Some((shown.revision, offset));
    assert_eq!(
        part(&rig, &mut client, 5, at(1)).unwrap().source,
        "\u{20ac}b"
    );
    for offset in [2, 6] {
        assert_eq!(
            part(&rig, &mut client, 6, at(offset)),
            Err((
                ErrorCode::InvalidRequest,
                "the part doesn't start at a character".to_owned()
            ))
        );
    }
}

#[test]
fn a_file_is_shown_up_to_two_mebibytes() {
    let (rig, client, first) = shown();
    save(&rig, &long("big", 2_097_152));
    let big = pushed(&client, |entry| entry.revision > first.revision);
    assert_eq!(big.file, file(None));
    save(&rig, &long("big", 2_097_153));
    let over = pushed(&client, |entry| entry.file != file(None));
    assert_eq!(over.revision, big.revision);
    assert_eq!(
        over.file,
        file(Some("the file is larger than 2,097,152 bytes"))
    );
}

/// A daemon with two empty tiles, and a client that watches the space.
fn opener() -> (PanelRig, WireClient) {
    let rig = PanelRig::new();
    rig.spawn_terminal();
    write(&rig, "one");
    two_tiles(&rig, "");
    rig.wait_panels_served();
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    (rig, client)
}

fn send_open(
    rig: &PanelRig,
    client: &mut WireClient,
    request: u64,
    path: &str,
    tile: Option<&str>,
) {
    client.send(&ClientMessage::OpenFile(OpenFile {
        request: RequestId(request),
        space: rig.space.0.clone(),
        path: path.to_owned(),
        tile: tile.map(str::to_owned),
    }));
}

/// The answer to an open: the panel's ID, or the refusal's code and text.
fn opened(client: &WireClient, request: u64) -> Result<String, (ErrorCode, String)> {
    loop {
        match client.recv() {
            DaemonMessage::PanelCreated(made) if made.request == RequestId(request) => {
                return Ok(made.panel)
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                return Err((error.code, error.message))
            }
            _ => {}
        }
    }
}

fn wait_tiles(rig: &PanelRig, main: &[&str], side: &[&str]) {
    let expected = [serde_json::json!(main), serde_json::json!(side)];
    assert!(
        wait_until(ANSWER_WAIT, || tiles(rig).as_ref() == Some(&expected)),
        "{:?}",
        tiles(rig)
    );
}

#[test]
fn opening_an_open_file_moves_nothing() {
    let (rig, mut client) = opener();
    send_open(&rig, &mut client, 5, PLAN, Some("side"));
    let id = opened(&client, 5).unwrap();
    wait_tiles(&rig, &[], &[&id]);
    let (view, _) = rig.wait_state(&id, PanelState::Validated);
    assert_eq!(
        view.file.created_by,
        Some(combine_protocol::CreatedBy::User)
    );
    let writes = rig.write_count(LAYOUT_FILE);

    // The same file, written as a person may type it.
    let absolute = plan(&rig).to_str().unwrap().to_owned();
    for (request, path) in [(6, "./docs/plan.md"), (7, absolute.as_str())] {
        send_open(&rig, &mut client, request, path, Some("main"));
        assert_eq!(opened(&client, request), Ok(id.clone()));
    }
    std::thread::sleep(QUIET);
    wait_tiles(&rig, &[], &[&id]);
    assert_eq!(rig.write_count(LAYOUT_FILE), writes);
    assert_eq!(rig.list_ids(), [id]);
}

#[test]
fn an_opened_file_drops_the_hidden_thread_under_its_id() {
    let (mut rig, client) = opener();
    drop(client);
    assert!(rig.server.shutdown().is_none());
    // A restarted daemon numbers from its next block of IDs: a thread hidden under each.
    let block = 1_u64 << 20;
    let left: Vec<String> = (block + 1..=block + 60)
        .map(|n| format!("panel-{n}"))
        .collect();
    let threads = rig.dir.path().join("p/data/threads");
    let store = FsThreadStore::new(threads.clone());
    for panel in &left {
        let mut thread = Thread::new(rig.space.clone(), panel.clone());
        thread.hidden_ms = Some(rig.wall.now_unix_ms());
        store.put(&thread);
    }
    drop(store);
    rig.restart();
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);

    send_open(&rig, &mut client, 5, PLAN, Some("side"));
    let id = opened(&client, 5).unwrap();

    assert!(left.contains(&id), "{id} isn't in the seeded IDs");
    assert!(wait_until(ANSWER_WAIT, || FsThreadStore::new(
        threads.clone()
    )
    .load()
    .iter()
    .all(|thread| thread.panel != id)));
}

#[test]
fn opening_an_unplaced_file_places_it() {
    let (rig, mut client) = opener();
    send_open(&rig, &mut client, 5, PLAN, Some("side"));
    let id = opened(&client, 5).unwrap();
    wait_tiles(&rig, &[], &[&id]);
    two_tiles(&rig, "");
    wait_tiles(&rig, &[], &[]);
    std::thread::sleep(QUIET);
    send_open(&rig, &mut client, 6, PLAN, Some("main"));
    assert_eq!(opened(&client, 6), Ok(id.clone()));
    wait_tiles(&rig, &[&id], &[]);
}

#[test]
fn opening_a_closed_file_shows_its_panel_in_the_tile() {
    let (rig, mut client) = opener();
    send_open(&rig, &mut client, 5, PLAN, Some("side"));
    let id = opened(&client, 5).unwrap();
    let (view, _) = rig.wait_state(&id, PanelState::Validated);
    client.send(&ClientMessage::ClosePanel(combine_protocol::ClosePanel {
        request: RequestId(6),
        space: rig.space.0.clone(),
        panel: id.clone(),
        revision: view.revision,
    }));
    wait_tiles(&rig, &[], &[]);
    send_open(&rig, &mut client, 7, PLAN, Some("main"));
    assert_eq!(opened(&client, 7), Ok(id.clone()));
    wait_tiles(&rig, &[&id], &[]);
}

/// `link.md`, a link to the plan.
fn link(rig: &PanelRig) {
    symlink(PLAN, PathBuf::from(&rig.space.0).join("link.md")).unwrap();
}

#[test]
fn another_path_to_an_open_file_shows_its_panel() {
    let (rig, mut client) = opener();
    link(&rig);
    send_open(&rig, &mut client, 5, PLAN, Some("side"));
    let id = opened(&client, 5).unwrap();
    wait_tiles(&rig, &[], &[&id]);
    send_open(&rig, &mut client, 6, "link.md", Some("main"));
    assert_eq!(opened(&client, 6), Ok(id.clone()));
    wait_tiles(&rig, &[], &[&id]);

    let (view, _) = rig.wait_state(&id, PanelState::Validated);
    client.send(&ClientMessage::ClosePanel(combine_protocol::ClosePanel {
        request: RequestId(7),
        space: rig.space.0.clone(),
        panel: id.clone(),
        revision: view.revision,
    }));
    wait_tiles(&rig, &[], &[]);
    send_open(&rig, &mut client, 8, "link.md", Some("main"));
    assert_eq!(opened(&client, 8), Ok(id.clone()));
    wait_tiles(&rig, &[&id], &[]);
    assert_eq!(rig.list_ids(), [id]);
}

/// Both look for their file before either has a panel.
#[test]
fn two_paths_to_one_file_opened_at_once_make_one_panel() {
    let (rig, mut client) = opener();
    link(&rig);
    fs::write(PathBuf::from(&rig.space.0).join("other.md"), "other").unwrap();
    send_open(&rig, &mut client, 5, "other.md", Some("main"));
    let other = opened(&client, 5).unwrap();
    let mut second = rig.client();
    watch_panels(&mut second, &rig.space, 1);
    send_open(&rig, &mut client, 6, PLAN, Some("main"));
    send_open(&rig, &mut second, 6, "link.md", Some("side"));
    let id = opened(&client, 6).unwrap();
    assert_ne!(id, other);
    assert_eq!(opened(&second, 6), Ok(id));
    assert_eq!(rig.list_ids().len(), 2);
}

#[test]
fn two_opens_of_one_file_make_one_panel() {
    let (rig, mut client) = opener();
    let mut other = rig.client();
    watch_panels(&mut other, &rig.space, 1);
    send_open(&rig, &mut client, 5, PLAN, Some("main"));
    send_open(&rig, &mut other, 6, PLAN, Some("side"));
    let id = opened(&client, 5).unwrap();
    // Both answers wait for the first save.
    let file = format!("panels/{id}/panel.json");
    assert!(rig.bytes(&file).is_some());
    assert_eq!(opened(&other, 6), Ok(id.clone()));
    assert_eq!(rig.list_ids(), [id]);
    assert_eq!(rig.write_count(&file), 1);
}

#[test]
fn a_failed_open_leaves_no_panel() {
    let (rig, mut client) = opener();
    rig.store
        .fail_writes(&rig.space, Some(StoreError::Unavailable("full".to_owned())));
    send_open(&rig, &mut client, 5, PLAN, Some("main"));
    let (code, message) = opened(&client, 5).unwrap_err();
    assert_eq!(code, ErrorCode::InvalidRequest);
    assert!(message.starts_with("the panel wasn't created"), "{message}");
    assert!(wait_until(ANSWER_WAIT, || rig.list_ids().is_empty()));
    rig.store.fail_writes(&rig.space, None);
    std::thread::sleep(QUIET);
    assert!(rig.list_ids().is_empty());
    wait_tiles(&rig, &[], &[]);
}

#[test]
fn an_open_never_removes_a_panel_it_didnt_make() {
    let (rig, mut client) = opener();
    rig.store
        .fail_writes(&rig.space, Some(StoreError::Unavailable("full".to_owned())));
    // An agent's create keeps its panel though its save fails, and tries again.
    rig.create(file_panel("plan")).unwrap();
    send_open(&rig, &mut client, 5, PLAN, Some("main"));
    assert_eq!(opened(&client, 5), Ok("plan".to_owned()));
    std::thread::sleep(QUIET);
    assert_eq!(rig.list_ids(), ["plan"]);
}

#[test]
fn an_open_is_refused_with_its_reason() {
    let (rig, mut client) = opener();
    let refusal = |client: &mut WireClient, request, path: &str, tile| {
        send_open(&rig, client, request, path, tile);
        opened(client, request).unwrap_err()
    };
    for (request, path, why) in [
        (5, "notes.txt", "only .md and .markdown files can be shown"),
        (6, "../plan.md", "the path leads outside the project"),
        (7, "/etc/plan.md", "the path leads outside the project"),
        (8, ".git/plan.md", "the path leads into .git"),
    ] {
        assert_eq!(
            refusal(&mut client, request, path, None),
            (ErrorCode::InvalidRequest, why.to_owned())
        );
    }
    let (code, why) = refusal(&mut client, 9, PLAN, Some(""));
    assert_eq!(code, ErrorCode::InvalidRequest);
    assert!(why.starts_with("the tile ID isn't valid: "), "{why}");
    // A connection that watches no space opens nothing in it.
    let mut stranger = rig.client();
    assert_eq!(
        refusal(&mut stranger, 5, PLAN, None),
        (
            ErrorCode::InvalidRequest,
            "the connection isn't watching that space".to_owned()
        )
    );
    assert!(rig.list_ids().is_empty());
}

fn listed(
    client: &mut WireClient,
    request: u64,
    space: &str,
) -> Result<Files, (ErrorCode, String)> {
    client.send(&ClientMessage::ListFiles(ListFiles {
        request: RequestId(request),
        space: space.to_owned(),
    }));
    loop {
        match client.recv() {
            DaemonMessage::Files(files) if files.request == RequestId(request) => return Ok(files),
            DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                return Err((error.code, error.message))
            }
            _ => {}
        }
    }
}

#[test]
fn a_client_lists_the_projects_markdown_files() {
    let (rig, mut client) = opener();
    fs::write(plan(&rig).with_file_name("notes.txt"), "no").unwrap();
    fs::write(PathBuf::from(&rig.space.0).join("README.md"), "yes").unwrap();
    // One listing after another is no overlap.
    for request in [5, 6] {
        assert_eq!(
            listed(&mut client, request, &rig.space.0),
            Ok(Files {
                request: RequestId(request),
                space: rig.space.0.clone(),
                files: vec!["README.md".to_owned(), PLAN.to_owned()],
                truncated: false,
            })
        );
    }
    let mut stranger = rig.client();
    assert_eq!(
        listed(&mut stranger, 5, &rig.space.0).unwrap_err(),
        (
            ErrorCode::InvalidRequest,
            "the connection isn't watching that space".to_owned()
        )
    );
    assert_eq!(
        listed(&mut client, 7, "/no/such/space").unwrap_err().0,
        ErrorCode::UnknownSpace
    );
}
