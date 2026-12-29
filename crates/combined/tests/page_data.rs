#![cfg(feature = "test-support")]
//! What web pages save with `combine.save` (SPEC.md, "Web pages"): the file on disk, and which
//! page a daemon reads and writes it for.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod page_plugin_support;
mod page_support;
mod panel_support;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;
use std::sync::Arc;

use combine_protocol::{DaemonMessage, ErrorCode, PageAskReason, RequestId, PAGE_STORE_MAX};
use combined::adapters::fs::page_data::FsPageData;
use combined::adapters::fs::page_files::FsPageFiles;
use combined::core::plugin_data_file;
use combined::model::SpaceId;
use combined::ports::{DataPlace, PageDataError, PageDataStore, PageFiles, PAGE_DATA_FILE};
use combined::testing::{ShortTempDir, ANSWER_WAIT};
use daemon_support::wait_until;
use page_plugin_support::{allowed, plugin, PluginRig, ITEMS};
use page_support::{create, load_data, ok, Held, PageRig, Project, SlowReader, PAGE};
use serde_json::json;

fn saved(project: &Project) -> PathBuf {
    project.panel().join(PAGE_DATA_FILE)
}

fn text(project: &Project) -> Option<String> {
    fs::read_to_string(saved(project)).ok()
}

/// A page on disk without a daemon, its store, and its folder's identity.
fn on_disk() -> (ShortTempDir, Project, FsPageData, DataPlace) {
    let dir = ShortTempDir::new();
    let space = dir.path().canonicalize().unwrap();
    let project = Project {
        space: SpaceId(space.to_str().unwrap().to_owned()),
    };
    project.check_out(&[]);
    let folder = FsPageFiles.folder(&project.space, PAGE).unwrap();
    (dir, project, FsPageData::default(), at(folder))
}

/// Where an agent's page in this folder keeps its text.
fn at(folder: String) -> DataPlace {
    DataPlace {
        folder,
        file: PAGE_DATA_FILE.to_owned(),
    }
}

#[test]
fn a_text_is_saved_whole_and_checked() {
    let (_dir, project, store, folder) = on_disk();
    let save = |json: &[u8]| store.save(&project.space, PAGE, &folder, json, &|| true);
    let load = || store.load(&project.space, PAGE, &folder);
    assert_eq!(load(), Ok(None));
    for json in [&b"{\"a\": [1, null]}"[..], b"null", b"\"\\ud800\"", b" 1 "] {
        save(json).unwrap();
        assert_eq!(load(), Ok(Some(json.to_vec())));
    }
    let mode = fs::metadata(saved(&project)).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    for broken in [&b""[..], b"{", b"1 2", b"undefined", b"\xff", b"\"\xff\""] {
        assert_eq!(save(broken), Err(PageDataError::NotJson), "{broken:?}");
    }
    let mut largest = vec![b' '; PAGE_STORE_MAX];
    largest[0] = b'7';
    save(&largest).unwrap();
    assert_eq!(load(), Ok(Some(largest.clone())));
    largest.push(b' ');
    assert_eq!(save(&largest), Err(PageDataError::TooLarge));
    // Deeper than a parser that recurses would take.
    let deep = [vec![b'['; 100_000], vec![b']'; 100_000]].concat();
    save(&deep).unwrap();
    assert_eq!(load(), Ok(Some(deep)));
    // No temp file stays behind.
    let mut names: Vec<_> = fs::read_dir(project.panel())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["page", "panel.json", PAGE_DATA_FILE]);
}

#[test]
fn a_save_that_fails_leaves_the_text_that_was_there() {
    let (_dir, project, store, folder) = on_disk();
    store
        .save(&project.space, PAGE, &folder, b"1", &|| true)
        .unwrap();
    let mode = |mode| fs::set_permissions(project.panel(), fs::Permissions::from_mode(mode));
    mode(0o500).unwrap();
    let refused = store.save(&project.space, PAGE, &folder, b"2", &|| true);
    mode(0o700).unwrap();
    assert!(matches!(refused, Err(PageDataError::Io(_))), "{refused:?}");
    assert_eq!(text(&project).as_deref(), Some("1"));
}

#[test]
fn only_the_folder_of_the_page_is_read_and_written() {
    let (dir, project, store, folder) = on_disk();
    let gone = Err(PageDataError::Elsewhere);
    let save = |json: &[u8]| store.save(&project.space, PAGE, &folder, json, &|| true);
    save(b"1").unwrap();
    assert_eq!(
        store.save(&project.space, PAGE, &at("1-2-3".to_owned()), b"2", &|| {
            true
        }),
        gone
    );
    assert_eq!(
        store.save(&project.space, "../map", &folder, b"2", &|| true),
        gone
    );

    // A link where the text is: never followed, neither to read nor to write.
    let outside = dir.path().join("outside.json");
    fs::write(&outside, "\"outside\"").unwrap();
    fs::remove_file(saved(&project)).unwrap();
    symlink(&outside, saved(&project)).unwrap();
    assert_eq!(save(b"2"), Err(PageDataError::NotRegular));
    assert!(store.load(&project.space, PAGE, &folder).is_err());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "\"outside\"");
    fs::remove_file(saved(&project)).unwrap();

    // A folder without its panel.json is being removed.
    fs::remove_file(project.panel().join("panel.json")).unwrap();
    assert_eq!(save(b"2"), gone);
    assert_eq!(text(&project), None);

    // Another folder at the same path.
    project.declare(&[]);
    fs::rename(project.panel(), dir.path().join("aside")).unwrap();
    project.check_out(&[]);
    assert_eq!(save(b"2"), gone);
    assert_eq!(
        store.load(&project.space, PAGE, &folder),
        Err(PageDataError::Elsewhere)
    );

    // A link in place of the folder.
    fs::remove_dir_all(project.panel()).unwrap();
    symlink(dir.path().join("aside"), project.panel()).unwrap();
    assert_eq!(save(b"2"), gone);
}

/// The last question before the new file takes its place is the page's own; the folder is looked at
/// after it.
#[test]
fn a_save_is_checked_once_more_when_only_the_rename_is_left() {
    let (dir, project, store, folder) = on_disk();
    let save =
        |json: &[u8], may: &dyn Fn() -> bool| store.save(&project.space, PAGE, &folder, json, may);
    save(b"1", &|| true).unwrap();
    assert_eq!(save(b"2", &|| false), Err(PageDataError::NotAllowed));
    assert_eq!(text(&project).as_deref(), Some("1"));
    let aside = dir.path().join("aside");
    let swapped = save(b"2", &|| {
        fs::rename(project.panel(), &aside).unwrap();
        project.check_out(&[]);
        true
    });
    assert_eq!(swapped, Err(PageDataError::Elsewhere));
    assert_eq!(text(&project), None, "another page's folder gets nothing");
    assert_eq!(fs::read_to_string(aside.join(PAGE_DATA_FILE)).unwrap(), "1");
}

#[test]
fn a_text_someone_broke_is_an_error_and_not_nothing() {
    let (_dir, project, store, folder) = on_disk();
    let load = || store.load(&project.space, PAGE, &folder);
    assert_eq!(load(), Ok(None));
    for broken in [&b""[..], b"{", b"\xff", b"1 2"] {
        fs::write(saved(&project), broken).unwrap();
        assert_eq!(load(), Err(PageDataError::Broken), "{broken:?}");
    }
    store
        .save(&project.space, PAGE, &folder, b"3", &|| true)
        .unwrap();
    assert_eq!(load(), Ok(Some(b"3".to_vec())));
}

#[test]
fn a_remove_takes_the_text_unless_someone_edited_it() {
    let (_dir, project, store, folder) = on_disk();
    let space = &project.space;
    store.save(space, PAGE, &folder, b"1", &|| true).unwrap();
    store.remove(space, PAGE);
    assert_eq!(text(&project), None);

    store.save(space, PAGE, &folder, b"1", &|| true).unwrap();
    fs::write(saved(&project), "2").unwrap();
    // A later look doesn't take the edit for the page's own.
    store.note(space, PAGE);
    store.remove(space, PAGE);
    assert_eq!(text(&project).as_deref(), Some("2"));

    // A daemon that has just started knows what it found, and nothing before that.
    let later = FsPageData::default();
    later.remove(space, PAGE);
    assert_eq!(text(&project).as_deref(), Some("2"));
    later.note(space, PAGE);
    later.remove(space, PAGE);
    assert_eq!(text(&project), None);
}

/// Only names that Combine gives are its own, and each file goes only as it was last known.
#[test]
fn a_remove_takes_every_text_that_combine_wrote() {
    let (_dir, project, store, agents) = on_disk();
    let own = DataPlace {
        file: plugin_data_file(ITEMS),
        ..agents.clone()
    };
    let edited = DataPlace {
        file: plugin_data_file("acme@2/items"),
        ..agents.clone()
    };
    let write = |name: &str, text: &str| fs::write(project.panel().join(name), text).unwrap();
    let others = [
        "saved-notes.json",
        "saved-0123456789ABCDEF.json",
        "saved-0123.json",
    ];
    for name in others {
        write(name, "1");
    }
    // Of a plugin that was there before this daemon.
    write("saved-0123456789abcdef.json", "1");
    let space = &project.space;
    for place in [&agents, &own, &edited] {
        store.save(space, PAGE, place, b"1", &|| true).unwrap();
    }
    write(&edited.file, "2");
    let later = FsPageData::default();
    later.note(space, PAGE);
    write(&edited.file, "3");
    later.remove(space, PAGE);
    let mut left: Vec<_> = fs::read_dir(project.panel())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("saved"))
        .collect();
    left.sort();
    let mut stays = [&others[..], &[edited.file.as_str()]].concat();
    stays.sort_unstable();
    assert_eq!(left, stays);
}

/// What a plugin's page saved is that of its plugin, major and panel type, in that folder.
#[test]
fn saved_data_belongs_to_its_owner() {
    let rig = PluginRig::new();
    let mut app = rig.app();
    let now = rig.opened(&mut app);
    let first = now.key.unwrap();
    app.save(&first, b"1").unwrap();
    rig.install(&plugin("zed", "1.0.0", "one"));

    // Another type, another plugin, another major: each starts with nothing.
    for (at, reference) in ["acme@1/others", "zed@1/items", "acme@2/items"]
        .into_iter()
        .enumerate()
    {
        if reference.starts_with("acme@2") {
            rig.install(&plugin("acme", "2.0.0", "one"));
        }
        rig.declare(reference);
        rig.approve(&mut app);
        let key = allowed(&mut app).key.unwrap();
        assert_ne!(key, first, "{reference}");
        assert_eq!(app.load(&key).unwrap(), b"", "{reference}");
        assert_eq!(app.save(&first, b"9"), Err(ErrorCode::NotApproved));
        app.save(&key, format!("[{at}]").as_bytes()).unwrap();
    }
    // The first one again, as another release of its major: what it saved is there.
    rig.install(&plugin("acme", "1.4.0", "two"));
    rig.declare(ITEMS);
    rig.approve(&mut app);
    assert_eq!(allowed(&mut app).key.as_ref(), Some(&first));
    assert_eq!(app.load(&first).unwrap(), b"1");

    // The panel's folder was made again.
    let panel = rig.project.panel();
    let aside = PathBuf::from(&rig.project.space.0).join("aside");
    fs::rename(&panel, &aside).unwrap();
    app.gone();
    rig.declare(ITEMS);
    let key = allowed(&mut app).key.unwrap();
    assert_ne!(key, first);
    assert_eq!(app.load(&key).unwrap(), b"");
    assert_eq!(app.load(&first), Err(ErrorCode::NotApproved));

    // The panel is removed: what Combine wrote goes, and what someone else did stays.
    let own = panel.join(plugin_data_file(ITEMS));
    app.save(&key, b"5").unwrap();
    fs::write(panel.join("saved-notes.json"), "1").unwrap();
    rig.server.panels.remove(&rig.project.space, PAGE).unwrap();
    assert!(wait_until(ANSWER_WAIT, || !own.exists()));
    assert!(panel.join("saved-notes.json").exists());

    // One that was edited by hand stays, and its folder with it.
    rig.declare(ITEMS);
    let key = allowed(&mut app).key.unwrap();
    app.save(&key, b"6").unwrap();
    fs::write(&own, "7").unwrap();
    rig.server.panels.remove(&rig.project.space, PAGE).unwrap();
    let file = panel.join("panel.json");
    assert!(wait_until(ANSWER_WAIT, || !file.exists()));
    app.gone();
    assert_eq!(fs::read_to_string(&own).unwrap(), "7");
}

#[test]
fn a_save_makes_no_version_and_asks_nothing() {
    let rig = PageRig::new();
    let project = rig.project();
    // From the project, so any change of it would ask.
    project.check_out(&["a.example"]);
    let mut app = rig.app(&project);
    let version = app.asks(PageAskReason::Found).version.unwrap();
    app.approve(&version).unwrap();
    let key = app.opens().key.unwrap();
    let record = rig.record(&project);
    app.notice(|page| page.allowed);

    assert_eq!(app.load(&key).unwrap(), b"");
    app.save(&key, br#"{"n":1}"#).unwrap();
    assert_eq!(app.load(&key).unwrap(), br#"{"n":1}"#);
    // The page is read again, as after any event in its folder.
    project.write("index.html", "<h1>two</h1>");
    let next = app.asks(PageAskReason::Changed);
    assert_eq!(next.files, 1, "what a page saves is no file of it");
    project.write("index.html", page_support::INDEX);
    assert_eq!(app.opens().version.as_ref(), Some(&version));
    let told = app.notice(|page| page.allowed);
    assert_eq!(told.version.as_ref(), Some(&version));
    assert_eq!(rig.record(&project), record);
    let files = app.files(&version).unwrap();
    assert_eq!(files.files.len(), 1);
    assert_eq!(
        app.read(&version, "../saved.json"),
        Err(ErrorCode::InvalidRequest)
    );
}

#[test]
fn only_the_page_that_may_load_loads_and_saves() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    let mut app = rig.app(&project);
    assert_eq!(app.save("k", b"1"), Err(ErrorCode::UnknownPanel));
    ok(create(&mut agent, &[]));
    let first = app.opens();
    let key = first.key.unwrap();
    app.save(&key, b"1").unwrap();
    let other = "0".repeat(64);
    assert_eq!(app.save(&other, b"2"), Err(ErrorCode::NotApproved));
    assert_eq!(app.load(&other), Err(ErrorCode::NotApproved));
    assert_eq!(app.save(&key, b"{"), Err(ErrorCode::InvalidRequest));
    let long = vec![b'1'; PAGE_STORE_MAX + 1];
    assert_eq!(app.save(&key, &long), Err(ErrorCode::InvalidRequest));

    app.revoke().unwrap();
    assert_eq!(app.save(&key, b"2"), Err(ErrorCode::NotApproved));
    assert_eq!(app.load(&key), Err(ErrorCode::NotApproved));
    assert_eq!(text(&project).as_deref(), Some("1"));
    app.approve(&first.version.unwrap()).unwrap();
    let key = app.opens().key.unwrap();
    assert_eq!(app.load(&key).unwrap(), b"1");

    // Files that are no page now: the page that is open runs on, and saves.
    fs::remove_file(project.panel().join("page/index.html")).unwrap();
    app.page(|page| page.problem.is_some());
    let told = app.notice(|page| page.problem);
    assert!(told.allowed, "it runs on");
    app.save(&key, b"3").unwrap();
    assert_eq!(text(&project).as_deref(), Some("3"));

    // Removed and made again under the same ID: the old page's key opens nothing.
    ok(agent.tool("remove_panel", json!({"panel": PAGE})));
    app.gone();
    assert_eq!(app.save(&key, b"4"), Err(ErrorCode::UnknownPanel));
    assert!(!project.panel().exists(), "what it saved went with it");
    ok(create(&mut agent, &[]));
    let again = app.opens().key.unwrap();
    assert_ne!(again, key);
    assert_eq!(app.save(&key, b"4"), Err(ErrorCode::NotApproved));
    assert_eq!(app.load(&again).unwrap(), b"");
    assert_eq!(text(&project), None);
}

#[test]
fn a_revoke_from_another_window_stops_a_save_and_a_load_that_run() {
    let store = Arc::new(Held::default());
    let rig = PageRig::keeping(Some(store.clone()));
    let project = rig.project();
    let mut one = rig.app(&project);
    let mut two = rig.app(&project);
    ok(create(&mut rig.agent(&project), &[]));
    let page = one.opens();
    let (key, version) = (page.key.unwrap(), page.version.unwrap());
    two.opens();
    one.save(&key, b"1").unwrap();

    store.hold();
    let saving = one.send_save(&key, b"2");
    store.wait_stopped();
    two.revoke().unwrap();
    store.release();
    assert_eq!(one.done(saving), Err(ErrorCode::NotApproved));
    assert_eq!(text(&project).as_deref(), Some("1"));

    two.approve(&version).unwrap();
    let key = one.opens().key.unwrap();
    store.hold();
    let loading = one.send_load(&key);
    store.wait_stopped();
    two.revoke().unwrap();
    // Approved again before what it read is there: that was still asked for before the revoke.
    two.approve(&version).unwrap();
    store.release();
    assert_eq!(one.loaded(loading), Err(ErrorCode::NotApproved));

    // Not held up by what was stopped.
    let key = one.opens().key.unwrap();
    one.save(&key, b"3").unwrap();
    assert_eq!(two.load(&key).unwrap(), b"3");
}

#[test]
fn a_text_comes_in_parts_one_text_at_a_time() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut app = rig.app(&project);
    ok(create(&mut rig.agent(&project), &[]));
    let key = app.opens().key.unwrap();
    let invalid = Err(ErrorCode::InvalidRequest);

    let first = app.announce(&key, 3);
    app.send_part(first, b"[");
    assert!(matches!(
        app.reply(first),
        DaemonMessage::PageDataArrived(arrived) if arrived.bytes == 1
    ));
    // A part of no save, and another save in between.
    app.send_part(RequestId(first.0 + 900), b"9");
    let second = app.announce(&key, 1);
    assert_eq!(app.done(second), invalid);
    app.send_part(second, b"7");
    assert_eq!(app.load(&key).unwrap(), b"", "not whole yet");
    app.send_part(first, b"1]");
    app.done(first).unwrap();
    assert_eq!(app.load(&key).unwrap(), b"[1]");

    // Of a wrong size: the save is over, and what still comes of it is nobody's.
    for parts in [[&b"123"[..], b"4"], [b"", b"12"]] {
        let request = app.announce(&key, 2);
        app.send_part(request, parts[0]);
        assert_eq!(app.done(request), invalid);
        app.send_part(request, parts[1]);
    }
    for size in [0, PAGE_STORE_MAX as u64 + 1, u64::MAX] {
        let request = app.announce(&key, size);
        assert_eq!(app.done(request), invalid);
    }
    // None of those is counted any more.
    for n in 0..10 {
        app.save(&key, n.to_string().as_bytes()).unwrap();
    }
    fs::write(saved(&project), "").unwrap();
    assert_eq!(app.load(&key), Err(ErrorCode::Internal));
}

#[test]
fn a_folder_swapped_under_the_page_gets_no_save() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut app = rig.app(&project);
    ok(create(&mut rig.agent(&project), &[]));
    let key = app.opens().key.unwrap();
    let aside = project.panel().with_file_name("aside");
    fs::rename(project.panel(), &aside).unwrap();
    project.check_out(&[]);
    // Whether the daemon has noticed yet or not.
    assert_eq!(app.save(&key, b"1"), Err(ErrorCode::NotApproved));
    assert_eq!(text(&project), None);
    assert!(!aside.join(PAGE_DATA_FILE).exists());
}

#[test]
fn a_restart_keeps_the_text_and_a_remove_after_it_takes_it() {
    let mut rig = PageRig::new();
    let project = rig.project();
    let key = {
        let mut app = rig.app(&project);
        ok(create(&mut rig.agent(&project), &[]));
        let key = app.opens().key.unwrap();
        rig.recorded(&project, |record| record.is_some());
        app.save(&key, b"[5]").unwrap();
        key
    };
    rig.server.restart();
    rig.server.spawn_terminal();
    let mut app = rig.app(&project);
    assert_eq!(app.opens().key.as_ref(), Some(&key));
    assert_eq!(text(&project).as_deref(), Some("[5]"));
    ok(rig
        .agent(&project)
        .tool("remove_panel", json!({"panel": PAGE})));
    app.gone();
    assert!(!project.panel().exists());
}

#[test]
fn a_text_edited_by_hand_stays_when_the_panel_goes() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    let mut app = rig.app(&project);
    ok(create(&mut agent, &[]));
    let key = app.opens().key.unwrap();
    app.save(&key, b"1").unwrap();
    fs::write(saved(&project), "[\"mine\"]").unwrap();
    ok(agent.tool("remove_panel", json!({"panel": PAGE})));
    app.gone();
    assert_eq!(text(&project).as_deref(), Some("[\"mine\"]"));
    assert!(!project.panel().join("page").exists());
    assert!(!project.panel().join("panel.json").exists());
}

#[test]
fn of_two_windows_the_last_save_to_come_wins_whole() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut one = rig.app(&project);
    let mut two = rig.app(&project);
    ok(create(&mut rig.agent(&project), &[]));
    let key = one.opens().key.unwrap();
    two.opens();
    let (long, short) = (format!("\"{}\"", "a".repeat(900_000)), "\"b\"");
    for _ in 0..3 {
        let first = one.send_save(&key, long.as_bytes());
        let second = two.send_save(&key, short.as_bytes());
        one.done(first).unwrap();
        two.done(second).unwrap();
        let found = one.load(&key).unwrap();
        assert!(found == long.as_bytes() || found == short.as_bytes());
        assert_eq!(two.load(&key).unwrap(), found);
    }
    two.save(&key, b"2").unwrap();
    one.save(&key, b"1").unwrap();
    assert_eq!(two.load(&key).unwrap(), b"1");
    // One connection's own are done in the order it sent them.
    let sent: Vec<_> = (0..6)
        .map(|n| one.send_save(&key, n.to_string().as_bytes()))
        .collect();
    for request in sent {
        one.done(request).unwrap();
    }
    assert_eq!(one.load(&key).unwrap(), b"5");
}

#[test]
fn a_connection_that_reads_nothing_is_held_to_a_few() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut app = rig.app(&project);
    ok(create(&mut rig.agent(&project), &[]));
    let key = app.opens().key.unwrap();
    let mut text = vec![b' '; PAGE_STORE_MAX];
    text[0] = b'1';
    app.save(&key, &text).unwrap();
    let mut slow = SlowReader::open(&rig);
    // One that left more than 16 refusals unread would be disconnected, as with any reply.
    for request in 0..20 {
        let request = RequestId(request);
        slow.send(&load_data(request, &project.space.0, &key));
    }
    let (mut whole, mut refused) = (0, 0);
    while whole + refused < 20 {
        match slow.next() {
            DaemonMessage::PageData(part) => {
                assert_eq!(part.bytes, text);
                whole += 1;
            }
            DaemonMessage::Error(error) => {
                assert_eq!(error.code, ErrorCode::InvalidRequest);
                refused += 1;
            }
            _ => {}
        }
    }
    assert!(whole >= 8 && refused > 0, "{whole} were answered");
    // Another connection isn't held up.
    app.save(&key, b"1").unwrap();
}

#[test]
fn an_agents_channel_can_neither_load_nor_save() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    let mut app = rig.app(&project);
    ok(create(&mut agent, &[]));
    let key = app.opens().key.unwrap();
    let mut client = agent.into_client();
    client.send(&load_data(RequestId(900), &project.space.0, &key));
    loop {
        match client.recv_within(ANSWER_WAIT).expect("an answer") {
            DaemonMessage::Error(error) => {
                assert_eq!(error.request, Some(RequestId(900)));
                assert_eq!(error.code, ErrorCode::InvalidRequest);
                break;
            }
            DaemonMessage::PageData(_) => panic!("an agent's channel read what a page saved"),
            _ => {}
        }
    }
}
