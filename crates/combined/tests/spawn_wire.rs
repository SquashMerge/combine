#![cfg(feature = "test-support")]
//! Listing templates and spawning terminals through the running server: a real Unix socket, the
//! fake backend and an in-memory or real file store.

mod daemon_support;
mod spawn_support;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::sync::Arc;

use combine_protocol::{
    ClientMessage, DaemonMessage, ErrorCode, ListTemplates, RequestId, SpawnSource, WatchTerminals,
};
use combine_protocol::{Spawned, TermId};
use combined::adapters::fs::file_store::FsFileStore;
use combined::core::{PANELS_DIR, PANEL_MAX_BYTES};
use combined::model::{SpawnSpec, TermGroup, GROUP_KEY_MAX_BYTES};
use combined::ports::TerminalBackend;
use combined::testing::{FakeCall, FakeControl, ANSWER_WAIT};
use daemon_support::{make_fifo, release_fifo, work_dir, WireClient};
use serde_json::json;
use spawn_support::*;

fn spawn_calls(control: &FakeControl) -> usize {
    control
        .calls()
        .iter()
        .filter(|call| matches!(call, FakeCall::Spawn { .. }))
        .count()
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

/// Spawning `panel`, with the hash of its file as the store has it now, is refused with `code`,
/// and the backend is not asked to start anything.
fn assert_refused(rig: &Rig, panel: &str, code: ErrorCode) -> String {
    let mut client = rig.client();
    let before = (spawn_calls(&rig.control), spawn_attempts(&rig.control));
    rig.spawn_template(&mut client, 1, panel, &rig.current_hash(panel));
    let error = expect_error(&client, 1, code);
    assert_eq!(
        (spawn_calls(&rig.control), spawn_attempts(&rig.control)),
        before
    );
    error.message
}

#[test]
fn spawn_shell_starts_in_project_root() {
    let (rig, _store) = Rig::in_memory();
    let mut client = rig.client();
    let before = watch_terminals(&mut client, 1);
    assert_eq!(before.terminals.len(), 1);

    rig.spawn(&mut client, 2, SpawnSource::Shell);
    let mut spawned: Option<combine_protocol::Spawned> = None;
    let mut listed: Vec<combine_protocol::TermId> = Vec::new();
    while spawned.is_none()
        || !spawned
            .as_ref()
            .is_some_and(|s| listed.contains(&s.terminal))
    {
        match client.recv() {
            DaemonMessage::Spawned(reply) => {
                assert_eq!(reply.request, RequestId(2));
                spawned = Some(reply);
            }
            DaemonMessage::Terminals(push) => {
                let space = push.spaces.iter().find(|space| space.id == rig.name());
                listed = space
                    .map(|space| space.terminals.clone())
                    .unwrap_or_default();
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(spawned.unwrap().space, rig.name());

    let specs = rig.control.spawn_specs();
    assert_eq!(specs.len(), 2);
    assert_eq!(
        specs[1],
        SpawnSpec {
            argv: Vec::new(),
            cwd: rig.name(),
            env: BTreeMap::new(),
            labels: BTreeMap::new(),
            cols: 80,
            rows: 24,
            group: None,
        }
    );
}

#[test]
fn spawned_names_the_backend_instance() {
    let (rig, _store) = Rig::in_memory();
    let mut client = rig.client();
    let before = watch_terminals(&mut client, 1);

    rig.spawn(&mut client, 2, SpawnSource::Shell);
    let spawned = loop {
        if let DaemonMessage::Spawned(reply) = client.recv() {
            break reply;
        }
    };
    assert_eq!(spawned.instance, Some("fake-core".to_owned()));
    assert_eq!(spawned.instance, before.backend.instance);
}

#[test]
fn spawn_template_runs_file_argv_env_labels_and_size() {
    let (rig, store) = Rig::in_memory();
    fs::create_dir_all(work_dir(&rig.scratch).join("sub")).unwrap();
    let bytes = panel_json_of(json!({
        "version": 1,
        "content": {
            "type": "terminal",
            "slot": "main",
            "template": {
                "argv": ["claude", "--resume"],
                "cwd": "sub",
                "env": { "MODE": "plan" },
                "labels": { "role": "agent" },
                "cols": 100,
                "rows": 30
            }
        }
    }));
    write_panel_memory(&store, &rig.space, "agent", &bytes);

    let mut client = rig.client();
    rig.spawn_template(&mut client, 1, "agent", &hash_hex(&bytes));
    let spawned = expect_spawned(&client, 1);

    let specs = rig.control.spawn_specs();
    assert_eq!(specs.len(), 2);
    assert_eq!(
        specs[1],
        SpawnSpec {
            argv: vec!["claude".to_string(), "--resume".to_string()],
            cwd: format!("{}/sub", rig.name()),
            env: map(&[("MODE", "plan")]),
            labels: map(&[("role", "agent")]),
            cols: 100,
            rows: 30,
            group: None,
        }
    );
    assert!(!spawned.terminal.0.is_empty());
}

#[test]
fn list_templates_returns_templates_in_name_order() {
    let (rig, store) = Rig::in_memory();
    for panel in ["b", "c", "a"] {
        write_panel_memory(
            &store,
            &rig.space,
            panel,
            &terminal_panel_json(&["sh"], None),
        );
    }
    let mut client = rig.client();
    let templates = rig.list(&mut client, 1);
    let names: Vec<&str> = templates
        .templates
        .iter()
        .map(|t| t.panel.as_str())
        .collect();
    assert_eq!(names, ["a", "b", "c"]);
    assert_eq!(templates.space, rig.name());
    assert_eq!(templates.error, None);
    assert_eq!(spawn_attempts(&rig.control), 1);
}

#[test]
fn templates_carry_argv_env_cwd_exactly() {
    let (rig, store) = Rig::in_memory();
    fs::create_dir_all(work_dir(&rig.scratch).join("sub")).unwrap();
    let odd = "line\nbreak \u{202e}flipped";
    let bytes = panel_json_of(json!({
        "version": 1,
        "title": "Odd",
        "content": {
            "type": "terminal",
            "slot": "main",
            "template": {
                "argv": ["sh", odd, ""],
                "cwd": "sub",
                "env": { "NOTE": odd }
            }
        }
    }));
    write_panel_memory(&store, &rig.space, "odd", &bytes);

    let mut client = rig.client();
    let templates = rig.list(&mut client, 1);
    assert_eq!(templates.templates.len(), 1);
    let template = &templates.templates[0];
    assert_eq!(template.panel, "odd");
    assert_eq!(template.title.as_deref(), Some("Odd"));
    assert_eq!(template.slot, "main");
    assert_eq!(template.argv, ["sh", odd, ""]);
    assert_eq!(template.env, map(&[("NOTE", odd)]));
    assert_eq!(template.cwd, "sub");
    assert_eq!(template.hash, hash_hex(&bytes));
}

#[test]
fn template_cwd_escaping_with_dotdot_refused() {
    let (rig, store) = Rig::in_memory();
    write_panel_memory(
        &store,
        &rig.space,
        "up",
        &terminal_panel_json(&["sh"], Some("../elsewhere")),
    );
    assert_refused(&rig, "up", ErrorCode::CwdRefused);
}

#[test]
fn absolute_cwd_refused() {
    let (rig, store) = Rig::in_memory();
    write_panel_memory(
        &store,
        &rig.space,
        "abs",
        &terminal_panel_json(&["sh"], Some("/tmp")),
    );
    assert_refused(&rig, "abs", ErrorCode::CwdRefused);
}

#[test]
fn symlinked_cwd_outside_root_refused() {
    let (rig, store) = Rig::in_memory();
    let outside = rig.scratch.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    symlink(&outside, work_dir(&rig.scratch).join("escape")).unwrap();
    write_panel_memory(
        &store,
        &rig.space,
        "link",
        &terminal_panel_json(&["sh"], Some("escape")),
    );
    assert_refused(&rig, "link", ErrorCode::CwdRefused);
}

#[test]
fn git_cwd_refused_direct_and_via_symlink() {
    let (rig, store) = Rig::in_memory();
    symlink(
        work_dir(&rig.scratch).join(".git"),
        work_dir(&rig.scratch).join("gitlink"),
    )
    .unwrap();
    for (panel, cwd) in [("direct", ".git"), ("via", "gitlink")] {
        write_panel_memory(
            &store,
            &rig.space,
            panel,
            &terminal_panel_json(&["sh"], Some(cwd)),
        );
        assert_refused(&rig, panel, ErrorCode::CwdRefused);
    }
}

#[test]
fn unknown_template_refused() {
    let (rig, _store) = Rig::in_memory();
    assert_refused(&rig, "nothing", ErrorCode::UnknownTemplate);
}

#[test]
fn invalid_panel_id_refused() {
    let (rig, _store) = Rig::in_memory();
    assert_refused(&rig, "../escape", ErrorCode::InvalidRequest);
}

#[test]
fn backend_failure_is_spawn_failed() {
    let (rig, _store) = Rig::in_memory();
    rig.control
        .fail_next_spawn(combined::ports::BackendError::Failed("no pty".to_string()));
    let mut client = rig.client();
    let calls = spawn_calls(&rig.control);
    let attempts = spawn_attempts(&rig.control);

    rig.spawn(&mut client, 1, SpawnSource::Shell);
    expect_error(&client, 1, ErrorCode::SpawnFailed);

    assert_eq!(spawn_attempts(&rig.control), attempts + 1);
    assert_eq!(spawn_calls(&rig.control), calls);
    let snapshot = watch_terminals(&mut client, 2);
    assert_eq!(snapshot.terminals.len(), 1);
}

#[test]
fn list_skips_invalid_and_oversized_panels_leaves_out_view_panels() {
    let (rig, store) = Rig::in_memory();
    write_panel_memory(
        &store,
        &rig.space,
        "good",
        &terminal_panel_json(&["sh"], None),
    );
    write_panel_memory(&store, &rig.space, "broken", b"{ not json");
    let size = usize::try_from(PANEL_MAX_BYTES).unwrap();
    let mut huge = terminal_panel_json(&["sh"], None);
    huge.resize(size + 1, b' ');
    write_panel_memory(&store, &rig.space, "huge", &huge);
    write_panel_memory(
        &store,
        &rig.space,
        "viewer",
        &panel_json_of(json!({
            "version": 1,
            "content": { "type": "view", "slot": "main" }
        })),
    );
    write_panel_memory(
        &store,
        &rig.space,
        "diagram",
        &panel_json_of(json!({ "version": 1, "renderer": "mermaid" })),
    );

    let mut client = rig.client();
    let templates = rig.list(&mut client, 1);
    let names: Vec<&str> = templates
        .templates
        .iter()
        .map(|t| t.panel.as_str())
        .collect();
    assert_eq!(names, ["good"]);
    // The view panels (`viewer`, `diagram`) are another kind, not failed templates.
    let skipped: Vec<&str> = templates.skipped.iter().map(|s| s.panel.as_str()).collect();
    assert_eq!(skipped, ["broken", "huge"]);
    assert!(templates.skipped.iter().all(|s| !s.reason.is_empty()));
}

#[test]
fn list_leaves_out_plugin_and_view_panels_and_skips_only_failed_templates() {
    let (rig, store) = Rig::in_memory();
    write_panel_memory(
        &store,
        &rig.space,
        "shell",
        &terminal_panel_json(&["sh"], None),
    );
    write_panel_memory(
        &store,
        &rig.space,
        "bad-slot",
        &panel_json_of(json!({
            "version": 1,
            "content": { "type": "terminal", "slot": "", "template": { "argv": ["sh"] } }
        })),
    );
    write_panel_memory(
        &store,
        &rig.space,
        "issues",
        &panel_json_of(json!({
            "version": 1,
            "plugin": "issues@1/list",
            "params": { "limit": 50 },
            "title": "Issues"
        })),
    );
    write_panel_memory(
        &store,
        &rig.space,
        "notes",
        &panel_json_of(json!({ "version": 1, "renderer": "markdown", "title": "Notes" })),
    );
    write_panel_memory(
        &store,
        &rig.space,
        "other-kind",
        &panel_json_of(json!({ "version": 1, "content": { "type": "markdown", "text": "hi" } })),
    );
    // A template whose `content.type` is missing or not a string is broken, not another kind.
    write_panel_memory(
        &store,
        &rig.space,
        "no-type",
        &panel_json_of(json!({
            "version": 1,
            "content": { "slot": "agent", "template": { "argv": ["sh"] } }
        })),
    );
    write_panel_memory(
        &store,
        &rig.space,
        "num-type",
        &panel_json_of(json!({
            "version": 1,
            "content": { "type": 3, "slot": "agent", "template": { "argv": ["sh"] } }
        })),
    );

    let mut client = rig.client();
    let templates = rig.list(&mut client, 1);
    let names: Vec<&str> = templates
        .templates
        .iter()
        .map(|t| t.panel.as_str())
        .collect();
    assert_eq!(names, ["shell"]);
    let skipped: Vec<(&str, &str)> = templates
        .skipped
        .iter()
        .map(|s| (s.panel.as_str(), s.reason.as_str()))
        .collect();
    assert_eq!(
        skipped.iter().map(|s| s.0).collect::<Vec<_>>(),
        ["bad-slot", "no-type", "num-type"],
        "{skipped:?}"
    );
    assert!(skipped[0].1.starts_with("content.slot "), "{skipped:?}");
    assert_eq!(skipped[1].1, "content.type must be a string", "{skipped:?}");
    assert_eq!(skipped[2].1, "content.type must be a string", "{skipped:?}");
    assert_eq!(templates.error, None);
}

#[test]
fn symlinked_panel_folder_and_panel_json_skipped() {
    let store = Arc::new(FsFileStore::new());
    let rig = Rig::new(store);
    let work = work_dir(&rig.scratch);
    write_panel_fs(&work, "ok", &terminal_panel_json(&["sh"], None));
    let panels = work.join(".workspace").join(PANELS_DIR);

    symlink(panels.join("ok"), panels.join("folderlink")).unwrap();

    let target = rig.scratch.path().join("elsewhere.json");
    fs::write(&target, terminal_panel_json(&["sh"], None)).unwrap();
    fs::create_dir_all(panels.join("filelink")).unwrap();
    symlink(&target, panels.join("filelink/panel.json")).unwrap();

    let mut client = rig.client();
    let templates = rig.list(&mut client, 1);
    let names: Vec<&str> = templates
        .templates
        .iter()
        .map(|t| t.panel.as_str())
        .collect();
    assert_eq!(names, ["ok"]);
    let skipped: Vec<&str> = templates.skipped.iter().map(|s| s.panel.as_str()).collect();
    assert_eq!(skipped, ["filelink", "folderlink"]);
}

#[test]
fn hundred_max_size_templates_fit_one_frame() {
    let (rig, store) = Rig::in_memory();
    let size = usize::try_from(PANEL_MAX_BYTES).unwrap();
    let base = terminal_panel_json(&["sh", ""], None).len();
    let pad = "x".repeat(size - base);
    let bytes = terminal_panel_json(&["sh", &pad], None);
    assert_eq!(bytes.len(), size);
    for n in 0..100 {
        write_panel_memory(&store, &rig.space, &format!("p{n:03}"), &bytes);
    }

    let mut client = rig.client();
    let templates = rig.list(&mut client, 1);
    assert_eq!(templates.templates.len(), 100);
    assert_eq!(templates.error, None);
    assert!(templates.templates.iter().all(|t| t.argv[1] == pad));
}

#[test]
fn over_one_hundred_folders_sets_error() {
    let (rig, store) = Rig::in_memory();
    for n in 0..101 {
        write_panel_memory(
            &store,
            &rig.space,
            &format!("p{n:03}"),
            &terminal_panel_json(&["sh"], None),
        );
    }
    let mut client = rig.client();
    let templates = rig.list(&mut client, 1);
    assert_eq!(templates.templates.len(), 100);
    assert!(templates.error.is_some());
}

/// The review's reproduction: the menu shows one valid definition, the file is replaced by
/// another valid one, and the click that names the shown definition must not run the new one.
#[test]
fn replaced_template_is_refused_and_choosing_again_runs_the_new_one() {
    let rig = Rig::new(Arc::new(FsFileStore::new()));
    let work = work_dir(&rig.scratch);
    let reviewed = terminal_panel_json(&["echo", "reviewed"], None);
    write_panel_fs(&work, "agent", &reviewed);
    let mut client = rig.client();
    let shown = rig.list(&mut client, 1);
    assert_eq!(shown.templates[0].argv, ["echo", "reviewed"]);
    assert_eq!(shown.templates[0].hash, hash_hex(&reviewed));
    let specs_before = rig.control.spawn_specs().len();

    let unreviewed = terminal_panel_json(&["sh", "-c", "echo unreviewed"], None);
    write_panel_fs(&work, "agent", &unreviewed);
    rig.spawn_template(&mut client, 2, "agent", &shown.templates[0].hash);
    let error = expect_error(&client, 2, ErrorCode::TemplateChanged);
    assert_eq!(
        error.message,
        "the panel agent changed since it was listed; review it and choose again"
    );
    assert_eq!(rig.control.spawn_specs().len(), specs_before);
    assert_eq!(spawn_calls(&rig.control), specs_before);

    // The refreshed menu shows the new definition; choosing it runs exactly that.
    let again = rig.list(&mut client, 3);
    assert_eq!(again.templates[0].argv, ["sh", "-c", "echo unreviewed"]);
    assert_eq!(again.templates[0].hash, hash_hex(&unreviewed));
    rig.spawn_template(&mut client, 4, "agent", &again.templates[0].hash);
    expect_spawned(&client, 4);
    let specs = rig.control.spawn_specs();
    assert_eq!(specs.len(), specs_before + 1);
    assert_eq!(specs.last().unwrap().argv, ["sh", "-c", "echo unreviewed"]);
}

/// A template source without `hash` is a malformed frame: the daemon answers `malformed`,
/// closes the connection and starts nothing.
#[test]
fn template_source_without_hash_is_malformed() {
    let (rig, store) = Rig::in_memory();
    write_panel_memory(
        &store,
        &rig.space,
        "agent",
        &terminal_panel_json(&["sh"], None),
    );
    let mut client = rig.client();
    let before = spawn_attempts(&rig.control);
    let json = json!({
        "type": "spawn_terminal",
        "request": 1,
        "space": rig.name(),
        "source": { "type": "template", "panel": "agent" }
    })
    .to_string();
    let mut frame = u32::try_from(json.len() + 1)
        .unwrap()
        .to_be_bytes()
        .to_vec();
    frame.push(1);
    frame.extend_from_slice(json.as_bytes());
    client.send_bytes(&frame);
    match client.recv() {
        DaemonMessage::Error(error) => {
            assert_eq!(error.code, ErrorCode::Malformed);
            assert!(
                error.message.contains("`template` is missing `hash`"),
                "{}",
                error.message
            );
        }
        other => panic!("expected the malformed error, got {other:?}"),
    }
    client.expect_closed();
    assert_eq!(spawn_attempts(&rig.control), before);
}

/// A FIFO at a candidate's `panel.json` is skipped with a reason, never opened for a blocking
/// read: the listing answers at once, and another client is served meanwhile.
#[test]
fn fifo_panel_file_is_skipped_without_blocking_the_daemon() {
    let rig = Rig::new(Arc::new(FsFileStore::new()));
    let work = work_dir(&rig.scratch);
    write_panel_fs(&work, "good", &terminal_panel_json(&["sh"], None));
    let fifo = work.join(".workspace/panels/agent/panel.json");
    make_fifo(&fifo);

    let mut lister = rig.client();
    let mut other = rig.client();
    lister.send(&ClientMessage::ListTemplates(ListTemplates {
        request: RequestId(1),
        space: rig.name(),
    }));
    let listed = lister.recv_within(ANSWER_WAIT);
    other.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(2),
    }));
    let watched = other.recv_within(ANSWER_WAIT);
    // Frees a daemon stuck on the FIFO, so a regression fails below instead of hanging.
    release_fifo(&fifo, &terminal_panel_json(&["echo", "late"], None));

    let Some(DaemonMessage::Templates(templates)) = listed else {
        panic!("no templates reply while a FIFO sat at panel.json: {listed:?}");
    };
    assert_eq!(templates.request, RequestId(1));
    let names: Vec<&str> = templates
        .templates
        .iter()
        .map(|t| t.panel.as_str())
        .collect();
    assert_eq!(names, ["good"]);
    assert_eq!(templates.skipped.len(), 1);
    assert_eq!(templates.skipped[0].panel, "agent");
    assert_eq!(
        templates.skipped[0].reason,
        "couldn't read panel.json (.workspace/panels/agent/panel.json is not a regular file)"
    );
    assert!(
        matches!(watched, Some(DaemonMessage::Terminals(_))),
        "the other client got no terminal list: {watched:?}"
    );

    // A spawn naming it is refused the same way, and starts nothing.
    let before = spawn_attempts(&rig.control);
    rig.spawn_template(&mut lister, 3, "agent", NO_HASH);
    let error = lister.recv_within(ANSWER_WAIT);
    release_fifo(&fifo, b"");
    let Some(DaemonMessage::Error(error)) = error else {
        panic!("no reply to a spawn of the FIFO panel: {error:?}");
    };
    assert_eq!(error.code, ErrorCode::UnknownTemplate);
    assert!(
        error.message.ends_with("is not a regular file)"),
        "{}",
        error.message
    );
    assert_eq!(spawn_attempts(&rig.control), before);
}

/// A terminal manager's group, as the herdr-core adapter reads `herdr.space` and `where`.
fn herdr_group(key: &str, space: &str, tab: &str) -> TermGroup {
    TermGroup {
        key: key.to_string(),
        space_name: Some(space.to_string()),
        tab_name: Some(tab.to_string()),
    }
}

/// Waits for a `terminals` push in which the rig's space is called `name` and holds `count`
/// terminals, and returns them.
fn await_space(client: &mut WireClient, rig: &Rig, name: &str, count: usize) -> Vec<TermId> {
    let mut last = watch_terminals(client, 99);
    loop {
        if let Some(space) = last.spaces.iter().find(|space| space.id == rig.name()) {
            if space.name == name && space.terminals.len() == count {
                return space.terminals.clone();
            }
        }
        last = loop {
            match client.recv() {
                DaemonMessage::Terminals(push) => break push,
                DaemonMessage::Panels(_) => {}
                other => panic!("unexpected {other:?}"),
            }
        };
    }
}

/// The ID of the terminal the rig seeded in the project.
fn seeded(rig: &Rig) -> TermId {
    let mut client = rig.client();
    watch_terminals(&mut client, 1).terminals[0].id.clone()
}

/// Waits for the `spawned` answer to `request` and for a `terminals` push that lists the new
/// terminal in the rig's space, in either order, and returns the answer.
fn spawned_and_listed(client: &WireClient, rig: &Rig, request: u64) -> Spawned {
    let mut spawned: Option<Spawned> = None;
    let mut listed: Vec<TermId> = Vec::new();
    loop {
        if let Some(reply) = &spawned {
            if listed.contains(&reply.terminal) {
                return spawned.unwrap();
            }
        }
        match client.recv() {
            DaemonMessage::Spawned(reply) => {
                assert_eq!(reply.request, RequestId(request));
                spawned = Some(reply);
            }
            DaemonMessage::Terminals(push) => {
                let space = push.spaces.iter().find(|space| space.id == rig.name());
                listed = space
                    .map(|space| space.terminals.clone())
                    .unwrap_or_default();
            }
            DaemonMessage::Panels(_) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
}

/// Add terminal in a space herdr manages starts the terminal in that herdr space, with the
/// shell and with a template alike, and it is listed in the same Combine space at once.
#[test]
fn spawn_into_a_herdr_space_joins_its_group() {
    let (rig, store) = Rig::in_memory();
    let first = seeded(&rig);
    rig.control
        .set_group(&first, Some(herdr_group("sp1", "app", "main")));
    let mut client = rig.client();
    await_space(&mut client, &rig, "app", 1);

    rig.spawn(&mut client, 2, SpawnSource::Shell);
    let spawned = spawned_and_listed(&client, &rig, 2);
    assert_eq!(spawned.space, rig.name());
    let specs = rig.control.spawn_specs();
    assert_eq!(
        specs[1],
        SpawnSpec {
            argv: Vec::new(),
            cwd: rig.name(),
            env: BTreeMap::new(),
            labels: BTreeMap::new(),
            cols: 80,
            rows: 24,
            group: Some(TermGroup {
                key: "sp1".to_string(),
                space_name: Some("app".to_string()),
                tab_name: None,
            }),
        }
    );

    let bytes = panel_json_of(json!({
        "version": 1,
        "content": {
            "type": "terminal",
            "slot": "main",
            "template": { "argv": ["claude"], "labels": { "name": "Agent" } }
        }
    }));
    write_panel_memory(&store, &rig.space, "agent", &bytes);
    rig.spawn_template(&mut client, 3, "agent", &hash_hex(&bytes));
    let spawned = spawned_and_listed(&client, &rig, 3);
    assert_eq!(spawned.space, rig.name());
    let spec = rig.control.spawn_specs().pop().unwrap();
    assert_eq!(spec.group.map(|group| group.key).as_deref(), Some("sp1"));
    assert_eq!(spec.labels, map(&[("name", "Agent")]));
}

/// Without the herdr app nobody writes a name on the added terminal: it says the space's itself,
/// so the space is still listed by it when the first terminal is gone.
#[test]
fn a_space_keeps_its_name_when_its_first_terminal_is_gone() {
    let (rig, _store) = Rig::in_memory();
    let first = seeded(&rig);
    rig.control
        .set_group(&first, Some(herdr_group("sp1", "My app", "main")));
    let mut client = rig.client();
    await_space(&mut client, &rig, "My app", 1);

    rig.spawn(&mut client, 2, SpawnSource::Shell);
    let spawned = spawned_and_listed(&client, &rig, 2);
    futures::executor::block_on(rig.backend.kill(&first)).unwrap();
    futures::executor::block_on(rig.backend.remove(&first)).unwrap();
    let mut other = rig.client();
    assert_eq!(
        await_space(&mut other, &rig, "My app", 1),
        [spawned.terminal]
    );
}

/// A Combine space of several herdr spaces spawns into the one that names it, not merely the
/// first in list order.
#[test]
fn spawn_into_a_space_of_several_groups_joins_the_naming_one() {
    let (rig, _store) = Rig::in_memory();
    let first = seeded(&rig);
    // The first terminal's group names no space; the second's does.
    rig.control.set_group(
        &first,
        Some(TermGroup {
            key: "sp2".to_string(),
            space_name: None,
            tab_name: None,
        }),
    );
    let second = futures::executor::block_on(TerminalBackend::spawn(
        &*rig.backend,
        SpawnSpec {
            argv: vec!["sh".to_string()],
            cwd: rig.name(),
            env: BTreeMap::new(),
            labels: BTreeMap::new(),
            cols: 80,
            rows: 24,
            group: None,
        },
    ))
    .unwrap();
    rig.control
        .set_group(&second, Some(herdr_group("sp1", "app", "two")));
    let mut client = rig.client();
    assert_eq!(await_space(&mut client, &rig, "app", 2), [first, second]);

    rig.spawn(&mut client, 2, SpawnSource::Shell);
    expect_spawned(&client, 2);
    let spec = rig.control.spawn_specs().pop().unwrap();
    assert_eq!(spec.group.map(|group| group.key).as_deref(), Some("sp1"));
}

/// Group keys are untrusted: a blank or over-long one never reaches a new terminal, which
/// starts in no group, as in a folder space.
#[test]
fn an_unusable_group_key_is_never_copied_onto_a_new_terminal() {
    let over = "s".repeat(GROUP_KEY_MAX_BYTES + 1);
    for bad in [over.as_str(), " \t\u{7}"] {
        let (rig, _store) = Rig::in_memory();
        let first = seeded(&rig);
        rig.control
            .set_group(&first, Some(herdr_group(bad, "app", "main")));
        let mut client = rig.client();
        await_space(&mut client, &rig, "app", 1);

        rig.spawn(&mut client, 2, SpawnSource::Shell);
        expect_spawned(&client, 2);
        let spec = rig.control.spawn_specs().pop().unwrap();
        assert_eq!(spec.group, None, "key {bad:?}");
        assert!(spec.labels.is_empty());
    }
}

/// The `terminals` push's spaces as `(id, terminals)`, sorted by ID.
fn spaces_of(push: &combine_protocol::Terminals) -> Vec<(String, Vec<TermId>)> {
    let mut spaces: Vec<(String, Vec<TermId>)> = push
        .spaces
        .iter()
        .map(|space| (space.id.clone(), space.terminals.clone()))
        .collect();
    spaces.sort_by(|a, b| a.0.cmp(&b.0));
    spaces
}

/// Waits until a `terminals` push lists exactly `want` (sorted by space ID), skipping other
/// pushes and `panels` frames.
fn await_spaces(client: &WireClient, want: &[(String, Vec<TermId>)]) {
    loop {
        match client.recv() {
            DaemonMessage::Terminals(push) if spaces_of(&push) == want => return,
            DaemonMessage::Terminals(_) | DaemonMessage::Panels(_) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
}

/// Waits for the `spawned` answer to `request` and for a `terminals` push that lists exactly
/// `want(new terminal)`, in either order, and returns the answer.
fn spawned_and_spaces(
    client: &WireClient,
    request: u64,
    want: impl Fn(&TermId) -> Vec<(String, Vec<TermId>)>,
) -> Spawned {
    let mut spawned: Option<Spawned> = None;
    let mut last: Vec<(String, Vec<TermId>)> = Vec::new();
    loop {
        if let Some(reply) = &spawned {
            if last == want(&reply.terminal) {
                return spawned.unwrap();
            }
        }
        match client.recv() {
            DaemonMessage::Spawned(reply) => {
                assert_eq!(reply.request, RequestId(request));
                spawned = Some(reply);
            }
            DaemonMessage::Terminals(push) => last = spaces_of(&push),
            DaemonMessage::Panels(_) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
}

/// A template whose `cwd` names a subfolder starts in no group, so it never votes for where the
/// space's group lives. Here the group has one tab at the root and one in a nested repository,
/// and the root wins the tie; a new grouped terminal in the nested repository would win it there
/// and move every tab of the group out of the space. The new terminal is in its own folder space,
/// with only its template's labels, and the existing tabs stay where they were.
#[test]
fn a_subfolder_template_starts_in_no_group_and_moves_no_tabs() {
    let (rig, store) = Rig::in_memory();
    let nested = format!("{}/nested", rig.name());
    fs::create_dir_all(work_dir(&rig.scratch).join("nested/.git")).unwrap();
    let first = seeded(&rig);
    rig.control
        .set_group(&first, Some(herdr_group("sp1", "app", "main")));
    let second = futures::executor::block_on(TerminalBackend::spawn(
        &*rig.backend,
        SpawnSpec {
            argv: vec!["sh".to_string()],
            cwd: nested.clone(),
            env: BTreeMap::new(),
            labels: BTreeMap::new(),
            cols: 80,
            rows: 24,
            group: None,
        },
    ))
    .unwrap();
    rig.control
        .set_group(&second, Some(herdr_group("sp1", "app", "nested")));
    let mut client = rig.client();
    assert_eq!(
        await_space(&mut client, &rig, "app", 2),
        [first.clone(), second.clone()]
    );

    let bytes = panel_json_of(json!({
        "version": 1,
        "content": {
            "type": "terminal",
            "slot": "main",
            "template": { "argv": ["claude"], "cwd": "nested", "labels": { "name": "Agent" } }
        }
    }));
    write_panel_memory(&store, &rig.space, "agent", &bytes);
    rig.spawn_template(&mut client, 3, "agent", &hash_hex(&bytes));
    let spawned = spawned_and_spaces(&client, 3, |new| {
        vec![
            (rig.name(), vec![first.clone(), second.clone()]),
            (nested.clone(), vec![new.clone()]),
        ]
    });
    let spec = rig.control.spawn_specs().pop().unwrap();
    assert_eq!(spec.cwd, nested);
    assert_eq!(spec.group, None);
    assert_eq!(spec.labels, map(&[("name", "Agent")]));

    // What the group would have done: with the new terminal in it, the nested repository wins
    // the vote and takes every tab of the group.
    rig.control
        .set_group(&spawned.terminal, Some(herdr_group("sp1", "app", "agent")));
    await_spaces(&client, &[(nested, vec![first, second, spawned.terminal])]);
}

/// A template whose `cwd` is the space root (`"."` here) joins the space's group, as the shell
/// does.
#[test]
fn a_template_at_the_space_root_joins_the_space_group() {
    let (rig, store) = Rig::in_memory();
    let first = seeded(&rig);
    rig.control
        .set_group(&first, Some(herdr_group("sp1", "app", "main")));
    let mut client = rig.client();
    await_space(&mut client, &rig, "app", 1);

    let bytes = panel_json_of(json!({
        "version": 1,
        "content": {
            "type": "terminal",
            "slot": "main",
            "template": { "argv": ["claude"], "cwd": ".", "labels": { "name": "Agent" } }
        }
    }));
    write_panel_memory(&store, &rig.space, "agent", &bytes);
    rig.spawn_template(&mut client, 2, "agent", &hash_hex(&bytes));
    let spawned = spawned_and_listed(&client, &rig, 2);
    assert_eq!(spawned.space, rig.name());
    let spec = rig.control.spawn_specs().pop().unwrap();
    assert_eq!(spec.cwd, rig.name());
    assert_eq!(spec.group.map(|group| group.key).as_deref(), Some("sp1"));
    assert_eq!(spec.labels, map(&[("name", "Agent")]));
}
