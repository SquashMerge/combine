#![cfg(feature = "test-support")]
//! Which web pages a daemon lets load: who made a page and where, what asks the user again, and
//! what a click approves (SPEC.md, Security model). The daemon runs on real project folders with
//! a real trust.json; the rules alone are in `page_rules.rs`.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod page_support;
mod panel_support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use combine_protocol::{
    ApprovePage, ClientMessage, DaemonMessage, ErrorCode, PageAskReason, RequestId, MAX_PAGE_CHUNK,
};
use combined::model::{Origin, PageGrant};
use page_support::{create, ok, read_file, PageRig, Project, SlowReader, INDEX, PAGE};
use serde_json::json;

/// Copies a page's panel folder whole, as a person or `git` does.
fn copy(from: &Project, to: &Project) {
    fn folder(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let to = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                folder(&entry.path(), &to);
            } else {
                fs::copy(entry.path(), to).unwrap();
            }
        }
    }
    folder(&from.panel(), &to.panel());
}

#[test]
fn who_made_it_and_where() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    let mut app = rig.app(&project);

    // Made here: it opens, and the answer names the folder to edit.
    let made = ok(create(&mut agent, &["api.example.com"]));
    let folder = made["page"]["folder"].as_str().unwrap();
    assert_eq!(Path::new(folder), project.panel().join("page"));
    assert_eq!(made["page"]["hosts"], json!(["api.example.com"]));
    let page = app.opens();
    assert!(page.made_here);
    assert_eq!(page.hosts, ["api.example.com"]);
    let version = page.version.unwrap();
    let files = app.files(&version).unwrap();
    assert_eq!(files.hosts, ["api.example.com"]);
    assert_eq!(files.files.len(), 1);
    // An agent's page opens at once; its record is written just after.
    assert!(daemon_support::wait_until(
        combined::testing::ANSWER_WAIT,
        || rig.record(&project).is_some()
    ));
    let record = rig.record(&project).unwrap();
    assert_eq!(
        (record.origin, record.grant),
        (Origin::Agent, PageGrant::Changes)
    );

    // The same folder in another space, and on another host, is a found page there.
    let second = rig.second_project();
    let mut there = rig.app(&second);
    copy(&project, &second);
    let found = there.asks(PageAskReason::Found);
    assert!(!found.made_here && found.key.is_none());
    let refused = there.files(found.version.as_ref().unwrap());
    assert_eq!(refused, Err(ErrorCode::NotApproved));
    let host = PageRig::new();
    let far = host.project();
    copy(&project, &far);
    host.app(&far).asks(PageAskReason::Found);

    // Deleted, and back with the same bytes: another folder.
    let aside = Project {
        space: combined::model::SpaceId(format!("{}/aside", project.space.0)),
    };
    copy(&project, &aside);
    fs::remove_dir_all(project.panel()).unwrap();
    app.gone();
    copy(&aside, &project);
    let back = app.asks(PageAskReason::Elsewhere);
    assert_eq!(back.version, Some(version.clone()));
    assert_eq!(app.files(&version), Err(ErrorCode::NotApproved));
}

#[test]
fn what_asks_again() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    let mut app = rig.app(&project);

    // Made here: later files load, a site added by hand asks, one added by the tool doesn't.
    ok(create(&mut agent, &["a.example"]));
    let first = app.opens();
    project.write("js/app.js", "run()");
    let next = app.page(|page| page.files == 2);
    assert_eq!(next.ask, None);
    assert_ne!(next.version, first.version);
    project.declare(&["a.example", "b.example"]);
    let asked = app.asks(PageAskReason::Sites);
    assert_eq!(asked.new_hosts, ["b.example"]);
    project.declare(&["a.example"]);
    app.opens();
    let set = json!({"panel": PAGE, "hosts": ["a.example", "c.example"]});
    let set = ok(agent.tool("update_panel", set));
    assert_eq!(set["page"]["hosts"], json!(["a.example", "c.example"]));
    let page = app.page(|page| page.hosts.len() == 2 && page.version.is_some());
    assert_eq!(page.ask, None);

    // The user's click lets the site added by hand in, and the page is still one made here.
    project.declare(&["a.example", "d.example"]);
    let asked = app.asks(PageAskReason::Sites);
    app.approve(asked.version.as_ref().unwrap()).unwrap();
    app.opens();
    project.write("js/app.js", "run(2)");
    let next = app.page(|page| page.version != asked.version);
    assert_eq!(next.ask, None);

    // Found: each version asks, until the user allows changes. A new site asks even then.
    let found = rig.second_project();
    found.check_out(&["a.example"]);
    let mut app = rig.app(&found);
    let mut agent = rig.agent(&found);
    let first = app.asks(PageAskReason::Found);
    app.approve(first.version.as_ref().unwrap()).unwrap();
    app.opens();
    found.write("index.html", "<h1>two</h1>");
    let second = app.asks(PageAskReason::Changed);
    assert_eq!(second.changed, ["index.html"]);
    app.approve(second.version.as_ref().unwrap()).unwrap();
    app.opens();
    ok(agent.tool(
        "update_panel",
        json!({"panel": PAGE, "hosts": ["b.example"]}),
    ));
    let third = app.asks(PageAskReason::Changed);
    assert_eq!(third.hosts, ["b.example"], "no tool approves a found page");
    app.allow_changes(third.version.as_ref().unwrap()).unwrap();
    app.opens();
    found.write("index.html", "<h1>three</h1>");
    let fourth = app.page(|page| page.version != third.version);
    assert_eq!(fourth.ask, None);
    found.declare(&["b.example", "c.example"]);
    app.asks(PageAskReason::Sites);
}

#[test]
fn a_stale_or_lost_click() {
    let mut rig = PageRig::new();
    let project = rig.project();
    project.check_out(&[]);
    let mut app = rig.app(&project);

    // A click on an older version approves nothing, and the page shows the new one.
    let old = app.asks(PageAskReason::Found).version.unwrap();
    project.write("index.html", "<h1>two</h1>");
    let new = app.page(|page| page.version.as_ref() != Some(&old));
    assert_eq!(app.approve(&old), Err(ErrorCode::VersionChanged));
    assert_eq!(app.allow_changes(&old), Err(ErrorCode::VersionChanged));
    assert_eq!(rig.record(&project), None);
    let new = new.version.unwrap();
    assert_eq!(app.files(&new), Err(ErrorCode::NotApproved));

    // So does a click whose record can't be written.
    let write = |mode| fs::set_permissions(&rig.cfg, fs::Permissions::from_mode(mode)).unwrap();
    write(0o500);
    assert_eq!(app.approve(&new), Err(ErrorCode::Internal));
    assert_eq!(app.files(&new), Err(ErrorCode::NotApproved));
    assert_eq!(rig.record(&project), None);

    // An agent's create that can't be recorded lasts until the daemon stops.
    let second = rig.second_project();
    let mut there = rig.app(&second);
    ok(create(&mut rig.agent(&second), &[]));
    let made = there.opens().version.unwrap();
    assert_eq!(there.read(&made, "index.html").unwrap(), INDEX.as_bytes());
    assert_eq!(rig.record(&second), None);
    write(0o700);
    drop((app, there));
    rig.server.restart();
    rig.app(&second).asks(PageAskReason::Found);
    let mut app = rig.app(&project);
    app.asks(PageAskReason::Found);
    app.approve(&new).unwrap();
    app.opens();
    assert_eq!(rig.record(&project).unwrap().version, new);
}

#[test]
fn no_byte_of_a_version_leaves_before_it_may_load() {
    let rig = PageRig::new();
    let project = rig.project();
    project.check_out(&[]);
    let mut app = rig.app(&project);
    let found = app.asks(PageAskReason::Found);
    assert_eq!((found.files, found.bytes), (1, INDEX.len() as u64));
    let version = found.version.unwrap();
    assert_eq!(app.files(&version), Err(ErrorCode::NotApproved));
    assert_eq!(
        app.read(&version, "index.html"),
        Err(ErrorCode::NotApproved)
    );
    let unknown = "0".repeat(64);
    assert_eq!(app.files(&unknown), Err(ErrorCode::VersionChanged));

    // An agent's channel approves nothing.
    let mut agent = rig.agent(&project).into_client();
    agent.send(&ClientMessage::ApprovePage(ApprovePage {
        request: RequestId(900),
        space: project.space.0.clone(),
        panel: PAGE.to_owned(),
        version: version.clone(),
    }));
    loop {
        match agent.recv() {
            DaemonMessage::Error(error) if error.request == Some(RequestId(900)) => {
                assert_eq!(error.code, ErrorCode::InvalidRequest);
                break;
            }
            DaemonMessage::PageApproved(_) => panic!("an agent approved a page"),
            _ => {}
        }
    }
    assert_eq!(rig.record(&project), None);

    app.approve(&version).unwrap();
    assert_eq!(app.read(&version, "index.html").unwrap(), INDEX.as_bytes());
    let notice = app.notice(|notice| notice.allowed);
    assert_eq!(notice.version.as_ref(), Some(&version));
    // An app that doesn't watch the space learns from either which page this is.
    let key = rig.record(&project).unwrap().key;
    assert_eq!(notice.key.as_ref(), Some(&key));
    assert_eq!(app.files(&version).unwrap().key, key);
}

#[test]
fn a_revoke_closes_the_page_for_every_app() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    let (mut app, mut other) = (rig.app(&project), rig.app(&project));
    ok(create(&mut agent, &[]));
    let page = app.opens();
    let version = page.version.clone().unwrap();
    other.notice(|notice| notice.allowed);

    app.revoke().unwrap();
    other.notice(|notice| !notice.allowed);
    other.asks(PageAskReason::Revoked);
    assert_eq!(other.files(&version), Err(ErrorCode::NotApproved));
    // Nor does the agent that made it get around that.
    ok(agent.tool("update_panel", json!({"panel": PAGE, "content": "again"})));
    let next = other.page(|page| page.version.as_ref() != Some(&version));
    assert_eq!(next.ask, Some(PageAskReason::Revoked));
    assert_eq!(create(&mut agent, &[]).code(), "id_taken");

    // The user opens it again: it is the same page, with the same stored data.
    app.approve(next.version.as_ref().unwrap()).unwrap();
    assert_eq!(app.opens().key, page.key);
    other.notice(|notice| notice.allowed);
    // The daemon sees what the command line wrote through its watch of the file.
    rig.trust.watch();
    rig.revoke_on_the_host(&project);
    other.notice(|notice| !notice.allowed);
    app.asks(PageAskReason::Revoked);
}

#[test]
fn a_revoke_ends_a_read_that_is_under_way() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    let mut app = rig.app(&project);
    ok(create(&mut agent, &[]));
    app.opens();
    project.write("big.bin", vec![7; 8 * MAX_PAGE_CHUNK]);
    let page = app.page(|page| page.files == 2 && page.ask.is_none());
    let version = page.version.unwrap();

    let mut slow = SlowReader::open(&rig);
    let read = read_file(RequestId(1), &project.space.0, &version, "big.bin");
    slow.send(&read);
    let DaemonMessage::PageData(_) = slow.next() else {
        panic!("expected the first part");
    };
    app.revoke().unwrap();
    assert_eq!(slow.until_error().1, ErrorCode::NotApproved);
}

#[test]
fn the_same_panel_in_two_spaces_is_two_pages() {
    let rig = PageRig::new();
    let (one, two) = (rig.project(), rig.second_project());
    let (mut in_one, mut in_two) = (rig.app(&one), rig.app(&two));
    ok(create(&mut rig.agent(&one), &[]));
    ok(create(&mut rig.agent(&two), &["a.example"]));
    let (first, second) = (in_one.opens(), in_two.opens());
    assert_ne!(first.key, second.key);
    assert_ne!(first.version, second.version);
    let crossed = in_one.files(second.version.as_ref().unwrap());
    assert_eq!(crossed, Err(ErrorCode::VersionChanged));

    in_one.revoke().unwrap();
    in_one.asks(PageAskReason::Revoked);
    let version = second.version.unwrap();
    assert_eq!(
        in_two.read(&version, "index.html").unwrap(),
        INDEX.as_bytes()
    );
    assert_eq!(rig.record(&two).unwrap().grant, PageGrant::Changes);
}

#[test]
fn a_removed_page_leaves_no_file_and_no_record() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    let mut app = rig.app(&project);
    ok(create(&mut agent, &[]));
    project.write("js/app.js", "run()");
    let page = app.page(|page| page.files == 2 && page.ask.is_none());
    ok(agent.tool("remove_panel", json!({"panel": PAGE})));
    app.gone();
    assert!(!project.panel().exists());
    assert!(daemon_support::wait_until(
        combined::testing::ANSWER_WAIT,
        || { rig.record(&project).is_none() }
    ));

    // A page made under another ID is another page.
    let again = json!({"renderer": "web", "id": "other", "content": INDEX});
    ok(agent.tool("create_panel", again));
    let space = &project.space.0;
    assert!(daemon_support::wait_until(
        combined::testing::ANSWER_WAIT,
        || { rig.file().page(space, "other").is_some() }
    ));
    assert_ne!(
        rig.file().page(space, "other").map(|r| &r.key),
        page.key.as_ref()
    );
}

#[test]
fn a_create_gives_way_to_files_that_are_there() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    project.write("index.html", "somebody's");
    let refused = create(&mut agent, &[]);
    assert_eq!(refused.code(), "id_taken", "{refused:?}");
    let kept = fs::read_to_string(project.panel().join("page/index.html")).unwrap();
    assert_eq!(kept, "somebody's");
    assert!(!project.panel().join("panel.json").exists());
    assert_eq!(rig.record(&project), None);
}

#[test]
fn a_revoke_right_after_the_create_stands() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    let mut app = rig.app(&project);
    ok(create(&mut agent, &[]));
    // The page may not have been looked at yet, so nothing is granted that could be taken back.
    app.revoke().unwrap();
    let version = app.asks(PageAskReason::Revoked).version.unwrap();
    assert_eq!(app.files(&version), Err(ErrorCode::NotApproved));
    rig.recorded(&project, |record| {
        record.is_some_and(|record| record.grant == PageGrant::Revoked)
    });
    assert_eq!(app.files(&version), Err(ErrorCode::NotApproved));
}

#[test]
fn a_revoke_beats_an_approval_that_is_being_written() {
    let rig = PageRig::new();
    let project = rig.project();
    project.check_out(&[]);
    let mut app = rig.app(&project);
    let version = app.asks(PageAskReason::Found).version.unwrap();
    let held = rig.hold_writes();
    let approve = app.send_approve(&version);
    // Long enough for the look at the page, after which the write waits for the lock.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let revoke = app.send_revoke();
    assert_eq!(app.files(&version), Err(ErrorCode::NotApproved));
    drop(held);
    assert_eq!(app.done(approve), Err(ErrorCode::InvalidRequest));
    assert_eq!(app.done(revoke), Ok(()));
    app.asks(PageAskReason::Revoked);
    assert_eq!(app.files(&version), Err(ErrorCode::NotApproved));
    assert_eq!(rig.record(&project).unwrap().grant, PageGrant::Revoked);
}

#[test]
fn a_revoke_that_cannot_be_written_holds_until_the_next_approval() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut app = rig.app(&project);
    ok(create(&mut rig.agent(&project), &[]));
    let version = app.opens().version.unwrap();
    rig.recorded(&project, |record| record.is_some());
    let write = |mode| fs::set_permissions(&rig.cfg, fs::Permissions::from_mode(mode)).unwrap();
    write(0o500);
    assert_eq!(app.revoke(), Err(ErrorCode::Internal));
    app.asks(PageAskReason::Revoked);
    write(0o700);
    // Another write to the file, which still says the page may load.
    let other = rig.second_project();
    ok(create(&mut rig.agent(&other), &[]));
    rig.recorded(&other, |record| record.is_some());
    assert_eq!(rig.record(&project).unwrap().grant, PageGrant::Changes);
    assert_eq!(app.files(&version), Err(ErrorCode::NotApproved));
    app.approve(&version).unwrap();
    app.opens();
}

#[test]
fn a_page_removed_and_made_again_is_another_page() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    let mut app = rig.app(&project);
    ok(create(&mut agent, &[]));
    let first = app.opens();
    rig.recorded(&project, |record| record.is_some());
    let held = rig.hold_writes();
    ok(agent.tool("remove_panel", json!({"panel": PAGE})));
    app.gone();
    ok(create(&mut agent, &[]));
    let second = app.opens();
    assert_ne!(first.key, second.key);
    drop(held);
    rig.recorded(&project, |record| {
        record.map(|record| &record.key) == second.key.as_ref()
    });
    assert_eq!(app.opens().key, second.key);
}

#[test]
fn an_agents_sites_count_once_they_are_written() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    let mut app = rig.app(&project);
    ok(create(&mut agent, &[]));
    app.opens();
    rig.recorded(&project, |record| record.is_some());
    let write =
        |mode| fs::set_permissions(project.panel(), fs::Permissions::from_mode(mode)).unwrap();
    write(0o500);
    ok(agent.tool(
        "update_panel",
        json!({"panel": PAGE, "hosts": ["b.example"]}),
    ));
    assert_eq!(app.asks(PageAskReason::Sites).new_hosts, ["b.example"]);
    assert_eq!(rig.record(&project).unwrap().hosts.to_list(), [""; 0]);
    // The save is tried again.
    write(0o700);
    assert_eq!(app.opens().hosts, ["b.example"]);
    rig.recorded(&project, |record| {
        record.is_some_and(|record| record.hosts.to_list() == ["b.example"])
    });

    // Written already by someone else, they count once the agent asks for them.
    project.declare(&["b.example", "c.example"]);
    app.asks(PageAskReason::Sites);
    let hosts = json!({"panel": PAGE, "hosts": ["b.example", "c.example"]});
    ok(agent.tool("update_panel", hosts));
    app.opens();
}
