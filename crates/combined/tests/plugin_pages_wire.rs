#![cfg(feature = "test-support")]
//! The pages of plugins as an app and an agent get them (SPEC.md, "Web pages", A plugin's page):
//! only a page whose panel is approved hands out files and keeps data, and what is under way ends
//! with the approval, the plugin or its release.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod page_plugin_support;
mod page_support;
mod panel_support;

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use combine_protocol::{
    ClientMessage, ClosePanel, DaemonMessage, DrivenPage, ErrorCode, PageAskReason, PageReport,
    ReopenPanel, RequestId,
};
use combined::adapters::fs::page_files::FsPageFiles;
use combined::core::plugin_data_file;
use combined::model::{Scope, SpaceId, TrustFile, PAGE_FILE_MAX_BYTES};
use combined::ports::{HostTrust as _, PageFile, PageFiles, PageScan, PanelIdentity};
use combined::testing::ANSWER_WAIT;
use mcp_support::{tool_result, McpWire};
use page_plugin_support::{allowed, denied, plugin, PluginRig, INDEX, ITEMS, SCRIPT};
use page_support::{ok, read_file, App, Held, SlowReader, PAGE};
use serde_json::{json, Value};

fn saved(rig: &PluginRig) -> PathBuf {
    rig.project.panel().join(plugin_data_file(ITEMS))
}

fn text(rig: &PluginRig) -> Option<String> {
    fs::read_to_string(saved(rig)).ok()
}

fn agent(rig: &PluginRig) -> McpWire {
    let caller = mcp_support::cwd_caller(&rig.server);
    let mut wire = McpWire::open(&rig.server, caller, mcp_era::Era::Modern);
    wire.wait_loaded();
    wire
}

#[test]
fn only_an_approved_page_hands_out_files() {
    let rig = PluginRig::new();
    let mut app = rig.app();
    rig.install(&plugin("acme", "1.0.0", "one"));
    rig.declare(ITEMS);
    let waits = app.page(|page| page.ask == Some(PageAskReason::Panel) && page.key.is_some());
    let (version, key) = (waits.version.clone().unwrap(), waits.key.clone().unwrap());
    let told = waits.plugin.clone().expect("it is a plugin's page");
    assert_eq!(
        (told.selects, told.follows),
        (vec!["item".to_owned()], vec!["day".to_owned()])
    );
    assert_eq!(told.without_pages.as_deref(), Some("rows"));
    app.edition = Some(told.edition);
    let no = ErrorCode::NotApproved;
    assert_eq!(app.files(&version).unwrap_err(), no);
    assert_eq!(app.read(&version, "index.html"), Err(no));
    assert_eq!(app.save(&key, b"1"), Err(no));
    assert_eq!(app.load(&key), Err(no));
    // It has no approval of its own.
    let invalid = Err(ErrorCode::InvalidRequest);
    assert_eq!(app.approve(&version), invalid);
    assert_eq!(app.allow_changes(&version), invalid);
    assert_eq!(app.revoke(), invalid);

    rig.approve(&mut app);
    let now = allowed(&mut app);
    assert_eq!(
        (now.version.as_ref(), now.key.as_ref()),
        (Some(&version), Some(&key))
    );
    let open = app.opens();
    let (files, size) = (open.files as usize, open.bytes as usize);
    assert_eq!((files, size), (2, INDEX.len() + SCRIPT.len()));
    let files = app.files(&version).unwrap();
    assert_eq!((&files.key, &files.edition), (&key, &now.edition));
    assert_eq!(files.hosts, Vec::<String>::new());
    let paths: Vec<_> = files.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(
        paths,
        ["index.html", "js/app.js"],
        "none of the other page's"
    );
    assert_eq!(app.read(&version, "index.html").unwrap(), INDEX.as_bytes());
    assert_eq!(app.read(&version, "js/app.js").unwrap(), SCRIPT.as_bytes());
    assert_eq!(
        app.read(&version, "../others/index.html"),
        Err(ErrorCode::InvalidRequest)
    );
    assert_eq!(app.read("0", "index.html"), Err(ErrorCode::VersionChanged));

    assert_eq!(app.load(&key).unwrap(), b"");
    app.save(&key, b"[1]").unwrap();
    assert_eq!(app.load(&key).unwrap(), b"[1]");
    assert_eq!(text(&rig).as_deref(), Some("[1]"));
    // As a page of another key, of another edition, or as an agent's.
    assert_eq!(app.save("0", b"2"), Err(no));
    for edition in [Some("0".to_owned()), None] {
        app.edition = edition;
        assert_eq!(app.save(&key, b"2"), Err(no));
        assert_eq!(app.load(&key), Err(no));
    }
    assert_eq!(text(&rig).as_deref(), Some("[1]"));
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Denial {
    TakenBack,
    Uninstalled,
    Updated,
}

/// Ends what the page may, and waits until the app has heard.
fn deny(rig: &PluginRig, app: &mut App, why: Denial, release: usize) {
    match why {
        Denial::TakenBack => rig.trust.set_file(TrustFile::empty()),
        Denial::Uninstalled => rig.trust.uninstall(&Scope::Host, "acme"),
        Denial::Updated => {
            let files = plugin("acme", &format!("1.{release}.0"), "one");
            rig.install(&files);
        }
    }
    let told = denied(app);
    assert_eq!(told.edition, app.edition, "it is told of the page that ran");
}

fn allow(rig: &PluginRig, app: &mut App, why: Denial) -> String {
    match why {
        Denial::TakenBack | Denial::Updated => rig.approve(app),
        Denial::Uninstalled => {
            rig.install(&plugin("acme", "1.0.0", "one"));
        }
    }
    allowed(app).key.unwrap()
}

#[test]
fn a_denial_ends_what_is_under_way() {
    let no = ErrorCode::NotApproved;
    for why in [Denial::TakenBack, Denial::Uninstalled, Denial::Updated] {
        let store = Arc::new(Held::default());
        let rig = PluginRig::with(Some(store.clone()), None);
        let mut app = rig.app();
        let now = rig.opened(&mut app);
        let (version, key) = (now.version.unwrap(), now.key.unwrap());
        app.save(&key, b"1").unwrap();

        // Nothing is under way.
        deny(&rig, &mut app, why, 1);
        assert_eq!(app.load(&key), Err(no), "{why:?}");
        assert_eq!(app.save(&key, b"2"), Err(no), "{why:?}");
        assert_eq!(app.files(&version).unwrap_err(), no, "{why:?}");
        if why == Denial::Uninstalled {
            app.gone();
        }
        assert_eq!(allow(&rig, &mut app, why), key, "the same page's data");

        // Between two parts of a text.
        let saving = app.announce(&key, 2);
        app.send_part(saving, b"2");
        assert!(matches!(
            app.reply(saving),
            DaemonMessage::PageDataArrived(_)
        ));
        deny(&rig, &mut app, why, 2);
        assert_eq!(app.done(saving), Err(no), "{why:?}");
        allow(&rig, &mut app, why);
        app.send_part(saving, b"2");
        assert_eq!(app.load(&key).unwrap(), b"1", "{why:?}");

        // While a text is saved.
        store.hold();
        let saving = app.send_save(&key, b"2");
        store.wait_stopped();
        deny(&rig, &mut app, why, 3);
        store.release();
        assert_eq!(app.done(saving), Err(no), "{why:?}");
        assert_eq!(text(&rig).as_deref(), Some("1"), "{why:?}");
        allow(&rig, &mut app, why);

        // Before what was read is answered.
        store.hold();
        let loading = app.send_load(&key);
        store.wait_stopped();
        deny(&rig, &mut app, why, 4);
        store.release();
        assert_eq!(app.loaded(loading), Err(no), "{why:?}");
        allow(&rig, &mut app, why);
        assert_eq!(app.load(&key).unwrap(), b"1", "{why:?}");

        // Also if what was read is no JSON.
        fs::write(saved(&rig), "{").unwrap();
        store.hold();
        let loading = app.send_load(&key);
        store.wait_stopped();
        deny(&rig, &mut app, why, 5);
        store.release();
        assert_eq!(app.loaded(loading), Err(no), "{why:?}");
    }
}

/// Saves and loads wait for the one before. A denial ends those too, and the same edition approved
/// again doesn't bring them back.
#[test]
fn a_denial_ends_what_waits_for_its_turn() {
    let no = ErrorCode::NotApproved;
    let store = Arc::new(Held::default());
    let rig = PluginRig::with(Some(store.clone()), None);
    let mut app = rig.app();
    let now = rig.opened(&mut app);
    let key = now.key.unwrap();
    app.save(&key, b"1").unwrap();
    store.hold();
    let runs = app.send_save(&key, b"2");
    store.wait_stopped();
    let saves = [app.send_save(&key, b"3"), app.send_save(&key, b"4")];
    let loads = app.send_load(&key);
    // The daemon has all of them.
    app.asked_nothing();
    deny(&rig, &mut app, Denial::TakenBack, 0);
    allow(&rig, &mut app, Denial::TakenBack);
    assert_eq!(app.edition, now.edition, "the same page again");
    store.release();
    assert_eq!(app.done(runs), Err(no));
    for save in saves {
        assert_eq!(app.done(save), Err(no));
    }
    assert_eq!(app.loaded(loads), Err(no));
    assert_eq!(app.load(&key).unwrap(), b"1");
    app.save(&key, b"5").unwrap();
}

/// The page's files go out one after another to a reader that is slower than the denial.
#[test]
fn a_denial_ends_the_reads_that_wait() {
    for again in [false, true] {
        reads_end(again);
    }
}

/// `again` approves the same edition again while the reads still wait.
fn reads_end(again: bool) {
    const READS: u64 = 8;
    let rig = PluginRig::new();
    let mut app = rig.app();
    let mut files = plugin("acme", "1.0.0", "one");
    let big = "x".repeat(PAGE_FILE_MAX_BYTES);
    files.push(("pages/items/big.txt".to_owned(), big));
    rig.install(&files);
    rig.declare(ITEMS);
    rig.approve(&mut app);
    let version = allowed(&mut app).version.unwrap();

    let mut slow = SlowReader::at(&rig.server.socket);
    for request in 1..=READS {
        let space = &rig.project.space.0;
        slow.send(&read_file(RequestId(request), space, &version, "big.txt"));
    }
    assert!(matches!(slow.next(), DaemonMessage::PageData(_)));
    deny(&rig, &mut app, Denial::TakenBack, 0);
    if again {
        let before = app.edition.clone();
        allow(&rig, &mut app, Denial::TakenBack);
        assert_eq!(app.edition, before);
    }
    let mut refused = 0;
    loop {
        match slow.next() {
            DaemonMessage::PageData(part) => assert_eq!(refused, 0, "{:?}", part.request),
            DaemonMessage::Error(error) => {
                assert_eq!(error.code, ErrorCode::NotApproved);
                refused += 1;
                if error.request == Some(RequestId(READS)) {
                    break;
                }
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(refused > 1, "only {refused} were refused");
}

/// Settings or a lockfile that can't be read now say nothing of the approval, and neither does a
/// daemon that has just started.
#[test]
fn an_unsettled_panel_is_not_a_denial() {
    let mut rig = PluginRig::new();
    let mut app = rig.app();
    let now = rig.opened(&mut app);
    let (version, key) = (now.version.clone().unwrap(), now.key.clone().unwrap());
    app.save(&key, b"1").unwrap();
    for file in ["settings.json", "plugins.lock.json"] {
        rig.write(file, "{");
        let told = app.notice(|page| !page.allowed);
        assert_eq!((&told.version, &told.key), (&None, &None), "{file}");
        assert_eq!(told.edition, now.edition, "{file}");
        let page = app.page(|page| page.version.is_none());
        assert_eq!(page.ask, None, "{file}");
        assert!(page.plugin.is_some(), "{file}");
        let unread = ErrorCode::InvalidRequest;
        assert_eq!(app.files(&version).unwrap_err(), unread, "{file}");
        assert_eq!(app.load(&key), Err(unread), "{file}");
        assert_eq!(app.save(&key, b"2"), Err(unread), "{file}");
        let at = format!("{}/.workspace/{file}", rig.project.space.0);
        fs::remove_file(at).unwrap();
        assert_eq!(allowed(&mut app), now, "{file}");
        assert_eq!(app.load(&key).unwrap(), b"1", "{file}");
    }

    drop(app);
    rig.server.restart();
    let mut app = rig.app();
    let page = app.page(|page| {
        assert_eq!(page.ask, None, "nobody took it back");
        page.version.is_some()
    });
    assert_eq!((page.version, page.key), (now.version, now.key));
    app.edition = page.plugin.map(|plugin| plugin.edition);
    assert_eq!(app.edition, now.edition);
    assert_eq!(app.load(&key).unwrap(), b"1");
}

/// What was under way when nobody could say any more ends too, but not as a denial does.
#[test]
fn nothing_is_saved_or_loaded_while_nobody_can_say() {
    let unread = ErrorCode::InvalidRequest;
    let store = Arc::new(Held::default());
    let rig = PluginRig::with(Some(store.clone()), None);
    let mut app = rig.app();
    let key = rig.opened(&mut app).key.unwrap();
    app.save(&key, b"1").unwrap();
    for held in ["a save", "a load"] {
        store.hold();
        let runs = match held {
            "a save" => app.send_save(&key, b"2"),
            _ => app.send_load(&key),
        };
        store.wait_stopped();
        let waits = app.send_save(&key, b"3");
        let comes = app.announce(&key, 2);
        app.asked_nothing();
        rig.write("settings.json", "{");
        app.notice(|page| !page.allowed && page.version.is_none());
        store.release();
        assert_eq!(app.done(waits), Err(unread), "{held}");
        assert_eq!(app.done(comes), Err(unread), "{held}");
        let ended = match held {
            "a save" => app.done(runs),
            _ => app.loaded(runs).map(|_| ()),
        };
        assert_eq!(ended, Err(unread), "{held}");
        assert_eq!(text(&rig).as_deref(), Some("1"), "{held}");
        rig.write("settings.json", r#"{"version": 1}"#);
        allowed(&mut app);
        assert_eq!(app.load(&key).unwrap(), b"1", "{held}");
    }

    // Also if what was read is no JSON.
    fs::write(saved(&rig), "{").unwrap();
    store.hold();
    let loading = app.send_load(&key);
    store.wait_stopped();
    rig.write("settings.json", "{");
    app.notice(|page| !page.allowed && page.version.is_none());
    store.release();
    assert_eq!(app.loaded(loading), Err(unread));
}

/// The panel can't be evaluated with the update, but the release that ran isn't installed any more.
#[test]
fn an_update_that_needs_a_parameter_is_a_denial() {
    let store = Arc::new(Held::default());
    let rig = PluginRig::with(Some(store.clone()), None);
    let mut app = rig.app();
    let first = rig.opened(&mut app);
    let key = first.key.clone().unwrap();
    app.save(&key, b"1").unwrap();
    let mut agent = agent(&rig);
    let id = agent.send_call("page_check", json!({"panel": PAGE}));
    let run = app.asked().run;
    store.hold();
    let saving = app.send_save(&key, b"2");
    store.wait_stopped();

    let mut files = plugin("acme", "1.1.0", "one");
    let mut manifest: Value = serde_json::from_str(&files[0].1).unwrap();
    let params = &mut manifest["panels"]["items"]["params"];
    params["properties"]["zone"] = json!({"type": "string"});
    params["required"] = json!(["zone"]);
    files[0].1 = manifest.to_string();
    rig.install(&files);

    let told = denied(&mut app);
    assert_eq!(
        (told.edition, told.version),
        (first.edition, first.version.clone())
    );
    app.asks(PageAskReason::Panel);
    store.release();
    assert_eq!(app.done(saving), Err(ErrorCode::NotApproved));
    assert_eq!(text(&rig).as_deref(), Some("1"));
    assert_eq!(app.load(&key), Err(ErrorCode::NotApproved));
    let version = first.version.unwrap();
    assert_eq!(app.files(&version).unwrap_err(), ErrorCode::NotApproved);
    let answer = agent.recv();
    assert_eq!(answer["id"], json!(id));
    assert_eq!(tool_result(&answer).code(), "not_approved");
    match app.drive() {
        DaemonMessage::StopPageDrive(stop) => assert_eq!(stop.run, run),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_uninstall_is_a_denial_whatever_the_lockfile_says() {
    let rig = PluginRig::new();
    let mut app = rig.app();
    let now = rig.opened(&mut app);
    let key = now.key.unwrap();
    rig.write("plugins.lock.json", "{");
    app.notice(|page| !page.allowed && page.version.is_none());
    assert_eq!(app.load(&key), Err(ErrorCode::InvalidRequest));
    rig.trust.uninstall(&Scope::Host, "acme");
    assert_eq!(denied(&mut app).edition, now.edition);
    app.gone();
    assert_eq!(app.load(&key), Err(ErrorCode::NotApproved));
}

/// The panels' folders, whose looks stop once they are held. The first one held finds another
/// folder.
#[derive(Default)]
struct HeldLooks {
    /// Whether they are held, how many began since and how many may end.
    gate: Mutex<(bool, usize, usize)>,
    turned: Condvar,
}

impl HeldLooks {
    fn hold(&self) {
        self.gate.lock().unwrap().0 = true;
    }

    fn wait_begun(&self, count: usize) {
        let gate = self.gate.lock().unwrap();
        let early = |gate: &mut (bool, usize, usize)| gate.1 < count;
        let (_gate, late) = self
            .turned
            .wait_timeout_while(gate, ANSWER_WAIT, early)
            .unwrap();
        assert!(!late.timed_out(), "look {count} never began");
    }

    fn release(&self, count: usize) {
        self.gate.lock().unwrap().2 = count;
        self.turned.notify_all();
    }
}

impl PageFiles for HeldLooks {
    fn scan(&self, space: &SpaceId, panel: &str) -> PageScan {
        FsPageFiles.scan(space, panel)
    }

    fn identity(&self, space: &SpaceId, panel: &str) -> PanelIdentity {
        let mut gate = self.gate.lock().unwrap();
        if gate.0 {
            gate.1 += 1;
            let look = gate.1;
            self.turned.notify_all();
            let _gate = self.turned.wait_while(gate, |gate| gate.2 < look).unwrap();
            if look == 1 {
                return PanelIdentity::Is("another".to_owned());
            }
        }
        FsPageFiles.identity(space, panel)
    }

    fn read(&self, _: &SpaceId, _: &str, _: &str, _: &PageFile) -> Option<Vec<u8>> {
        None
    }

    fn remove(&self, _: &SpaceId, _: &str, _: &[PageFile]) {}

    fn random_key(&self) -> io::Result<String> {
        FsPageFiles.random_key()
    }
}

#[test]
fn a_look_that_a_change_overtook_tells_nothing() {
    let looks = Arc::new(HeldLooks::default());
    let rig = PluginRig::with(None, Some(looks.clone()));
    let mut app = rig.app();
    let key = rig.opened(&mut app).key.unwrap();
    app.save(&key, b"1").unwrap();
    looks.hold();
    rig.declare_as(ITEMS, "Two");
    looks.wait_begun(1);
    rig.declare_as(ITEMS, "Three");
    app.titled("Three");
    looks.release(1);
    looks.wait_begun(2);
    assert_eq!(app.load(&key).unwrap(), b"1", "the folder is as before");
    looks.release(usize::MAX);
    assert_eq!(app.load(&key).unwrap(), b"1");
}

#[test]
fn a_changed_store_file_is_refused() {
    let rig = PluginRig::new();
    let mut app = rig.app();
    let version = rig.opened(&mut app).version.unwrap();
    let hash = rig.trust.current().plugins[0].install.hash.clone();
    let index = "pages/items/index.html";
    for other in ["<h1>ITEMS</h1>", "<h1>items</h1><script></script>", ""] {
        rig.trust.change_stored(&hash, index, other);
        let refused = app.read(&version, "index.html");
        assert_eq!(refused, Err(ErrorCode::PageProblem), "{other:?}");
        assert_eq!(app.read(&version, "js/app.js").unwrap(), SCRIPT.as_bytes());
    }
    rig.trust.change_stored(&hash, index, INDEX);
    assert_eq!(app.read(&version, "index.html").unwrap(), INDEX.as_bytes());
}

/// The panels' folders on a disk that doesn't say when a folder was made.
struct NoIdentity;

impl PageFiles for NoIdentity {
    fn scan(&self, space: &SpaceId, panel: &str) -> PageScan {
        PageScan {
            folder: None,
            ..FsPageFiles.scan(space, panel)
        }
    }

    fn identity(&self, space: &SpaceId, panel: &str) -> PanelIdentity {
        match FsPageFiles.identity(space, panel) {
            PanelIdentity::Is(_) => PanelIdentity::Unknown,
            other => other,
        }
    }

    fn read(&self, _: &SpaceId, _: &str, _: &str, _: &PageFile) -> Option<Vec<u8>> {
        None
    }

    fn remove(&self, _: &SpaceId, _: &str, _: &[PageFile]) {}

    fn random_key(&self) -> io::Result<String> {
        FsPageFiles.random_key()
    }
}

#[test]
fn no_identity_no_page() {
    let rig = PluginRig::with(None, Some(Arc::new(NoIdentity)));
    let mut app = rig.app();
    rig.install(&plugin("acme", "1.0.0", "one"));
    rig.declare(ITEMS);
    rig.approve(&mut app);
    let page = app.asks(PageAskReason::NoIdentity);
    assert_eq!(page.key, None);
    let version = page.version.unwrap();
    app.edition = page.plugin.map(|plugin| plugin.edition);
    let no = ErrorCode::NotSupported;
    assert_eq!(app.files(&version).unwrap_err(), no);
    assert_eq!(app.read(&version, "index.html"), Err(no));
    assert_eq!(app.save("0", b"1"), Err(no));
    assert_eq!(text(&rig), None);
}

/// Has the user approve two releases with the same page, and leaves the panel at the first. An
/// install of the second then takes effect in one step, with no denial between. Answers the files
/// of both, and the page as it runs.
fn two_releases(
    rig: &PluginRig,
    app: &mut App,
) -> ([Vec<(String, String)>; 2], combine_protocol::PageChanged) {
    let releases = [("1.0.0", "one"), ("1.1.0", "two")];
    let [one, two] = releases.map(|(release, loader)| plugin("acme", release, loader));
    rig.declare(ITEMS);
    rig.install(&two);
    rig.approve(app);
    allowed(app);
    rig.install(&one);
    rig.approve(app);
    let now = allowed(app);
    ([one, two], now)
}

#[test]
fn a_save_belongs_to_the_edition_it_began_in() {
    let rig = PluginRig::new();
    let mut app = rig.app();
    let ([_, two], first) = two_releases(&rig, &mut app);
    let key = first.key.clone().unwrap();
    app.save(&key, b"1").unwrap();

    let saving = app.announce(&key, 2);
    app.send_part(saving, b"2");
    assert!(matches!(
        app.reply(saving),
        DaemonMessage::PageDataArrived(_)
    ));
    rig.install(&two);
    let now = app.notice(|page| page.edition != first.edition);
    assert!(now.allowed, "it was approved all along");
    assert_eq!((&now.version, &now.key), (&first.version, &first.key));
    app.send_part(saving, b"2");
    assert_eq!(app.done(saving), Err(ErrorCode::NotApproved));
    assert_eq!(text(&rig).as_deref(), Some("1"));
    // A view of the release before still asks as that.
    assert_eq!(app.save(&key, b"2"), Err(ErrorCode::NotApproved));
    assert_eq!(app.load(&key), Err(ErrorCode::NotApproved));
    app.edition = now.edition;
    assert_eq!(app.load(&key).unwrap(), b"1", "its data stays");
    app.save(&key, b"2").unwrap();
}

#[test]
fn every_app_hears_of_a_new_edition() {
    let rig = PluginRig::new();
    let elsewhere = rig.second_project();
    let mut app = rig.app();
    let ([_, two], first) = two_releases(&rig, &mut app);
    let mut other = App::open(&rig.server.socket, &elsewhere);
    rig.install(&two);
    for app in [&mut app, &mut other] {
        let now = app.notice(|page| page.edition != first.edition);
        assert_eq!(
            (now.space.as_str(), now.panel.as_str()),
            (&*rig.project.space.0, PAGE)
        );
        assert!(now.allowed);
        assert_eq!(now.version, first.version);
    }
}

#[test]
fn an_agents_run_ends_with_the_edition() {
    let rig = PluginRig::new();
    let mut app = rig.app();
    let ([_, two], first) = two_releases(&rig, &mut app);
    let mut agent = agent(&rig);
    let version = first.version.clone().unwrap();
    let report = PageReport {
        version: version.clone(),
        loaded: true,
        ..PageReport::default()
    };

    let id = agent.send_call("page_check", json!({"panel": PAGE}));
    let ask = app.asked();
    let DrivenPage::Panel {
        edition, version, ..
    } = &ask.page
    else {
        panic!("{:?}", ask.page);
    };
    assert_eq!(
        (edition, version),
        (&first.edition, first.version.as_ref().unwrap())
    );
    app.answer(ask.run, report, &[]);
    let answer = agent.recv();
    assert_eq!(answer["id"], json!(id));
    assert!(!tool_result(&answer).is_error, "{answer}");

    let id = agent.send_call("page_check", json!({"panel": PAGE}));
    let run = app.asked().run;
    rig.install(&two);
    let answer = agent.recv();
    assert_eq!(answer["id"], json!(id));
    assert_eq!(tool_result(&answer).code(), "not_approved");
    // The run it still works at, and the copy that the first check left.
    let (mut stopped, mut gone) = (false, false);
    while !(stopped && gone) {
        match app.drive() {
            DaemonMessage::StopPageDrive(stop) => stopped = stop.run == run,
            DaemonMessage::PageAgentGone(_) => gone = true,
            other => panic!("{other:?}"),
        }
    }
}

/// The page has its data only in an app that shows its space.
#[test]
fn a_plugin_page_needs_its_space() {
    let rig = PluginRig::new();
    let mut app = rig.app();
    rig.install(&plugin("acme", "1.0.0", "one"));
    rig.declare(ITEMS);
    let mut agent = agent(&rig);
    let check = |agent: &mut McpWire| agent.send_call("page_check", json!({"panel": PAGE}));
    let code = |agent: &mut McpWire, id: u64| {
        let answer = agent.recv();
        assert_eq!(answer["id"], json!(id));
        tool_result(&answer).code().to_owned()
    };
    app.asks(PageAskReason::Panel);
    let id = check(&mut agent);
    assert_eq!(code(&mut agent, id), "not_approved");
    rig.approve(&mut app);
    allowed(&mut app);

    // The app the user used last shows another space, so the other one is asked.
    let other = rig.second_project();
    let mut elsewhere = App::open(&rig.server.socket, &other);
    elsewhere.used();
    let id = check(&mut agent);
    let run = app.asked().run;
    let report = PageReport {
        loaded: true,
        ..PageReport::default()
    };
    app.answer(run, report, &[]);
    let answer = agent.recv();
    assert_eq!(answer["id"], json!(id));
    assert!(!tool_result(&answer).is_error, "{answer}");

    // Its copy is used where it is, and none is made where the space isn't shown.
    drop(app);
    let id = loop {
        let id = check(&mut agent);
        let answer = agent.recv();
        assert_eq!(answer["id"], json!(id));
        if tool_result(&answer).code() != "app_gone" {
            break answer;
        }
    };
    assert_eq!(tool_result(&id).code(), "space_not_open");
    assert!(elsewhere.asked_nothing());
}

/// In the agent's copy and in the page the user has open.
#[test]
fn a_denied_plugin_page_ends_the_run() {
    let rig = PluginRig::new();
    let mut app = rig.app();
    rig.opened(&mut app);
    let mut agent = agent(&rig);
    let done = || PageReport {
        loaded: true,
        ..PageReport::default()
    };
    for target in ["test", "shown"] {
        agent.send_call("page_check", json!({"panel": PAGE}));
        let run = app.asked().run;
        app.answer(run, done(), &[]);
        agent.recv();
        let id = agent.send_call("page_read", json!({"panel": PAGE, "target": target}));
        let run = app.asked().run;
        deny(&rig, &mut app, Denial::TakenBack, 0);
        let answer = agent.recv();
        assert_eq!(answer["id"], json!(id));
        assert_eq!(tool_result(&answer).code(), "not_approved", "{target}");
        let (mut stopped, mut gone) = (false, false);
        while !(stopped && gone) {
            match app.drive() {
                DaemonMessage::StopPageDrive(stop) => stopped = stop.run == run,
                DaemonMessage::PageAgentGone(_) => gone = true,
                other => panic!("{other:?}"),
            }
        }
        allow(&rig, &mut app, Denial::TakenBack);
    }
}

/// Only a panel that is gone is told of without a version and an edition: the app deletes what the
/// page stored in it then.
#[test]
fn only_a_panel_that_is_gone_is_told_of_as_gone() {
    let rig = PluginRig::new();
    let mut app = rig.app();
    let now = rig.opened(&mut app);
    let space = rig.project.space.0.clone();

    let revision = app.revision().unwrap();
    let closed = app.ask(|request| {
        ClientMessage::ClosePanel(ClosePanel {
            request,
            space: space.clone(),
            panel: PAGE.to_owned(),
            revision,
        })
    });
    assert!(
        matches!(closed, DaemonMessage::PanelClosed(_)),
        "{closed:?}"
    );
    let told = app.notice(|_| true);
    assert!(!told.allowed);
    assert_eq!((&told.version, &told.edition), (&now.version, &now.edition));
    let key = now.key.clone().unwrap();
    assert_eq!(app.load(&key), Err(ErrorCode::NotApproved));

    let reopened = app.ask(|request| {
        ClientMessage::ReopenPanel(ReopenPanel {
            request,
            space: space.clone(),
            panel: PAGE.to_owned(),
            tile: None,
        })
    });
    assert!(
        matches!(reopened, DaemonMessage::PanelReopened(_)),
        "{reopened:?}"
    );
    let again = app.notice(|page| {
        assert!(page.edition.is_some(), "{page:?}");
        page.allowed
    });
    assert_eq!(again, now);

    fs::remove_dir_all(rig.project.panel()).unwrap();
    let told = app.notice(|page| page.edition.is_none());
    assert_eq!((told.version, told.allowed), (None, false));
}

/// A page that never ran since the daemon started may have run before.
#[test]
fn an_uninstall_is_not_told_as_gone_when_the_page_never_ran() {
    let rig = PluginRig::new();
    let mut app = rig.app();
    rig.install(&plugin("acme", "1.0.0", "one"));
    rig.declare(ITEMS);
    app.asks(PageAskReason::Panel);
    rig.trust.uninstall(&Scope::Host, "acme");
    app.gone();
    rig.install(&plugin("acme", "1.0.0", "one"));
    app.asks(PageAskReason::Panel);
    while let Some(told) = app.changed.pop() {
        assert!(told.version.is_some() && told.edition.is_some(), "{told:?}");
    }

    ok(agent(&rig).tool("remove_panel", json!({"panel": PAGE})));
    let told = app.notice(|page| page.edition.is_none());
    assert_eq!((told.version, told.allowed), (None, false));
}

/// A plugin panel whose type draws no page is none, whoever asks.
#[test]
fn a_panel_without_a_page_is_no_page() {
    let rig = PluginRig::new();
    let mut app = rig.app();
    rig.install(&plugin("acme", "1.0.0", "one"));
    rig.declare("acme@1/rows");
    rig.approve(&mut app);
    assert_eq!(app.files("0").unwrap_err(), ErrorCode::UnknownPanel);
    assert_eq!(app.load("0"), Err(ErrorCode::UnknownPanel));
    let space = rig.project.space.0.clone();
    let asked = app.ask(|request| read_file(request, &space, "0", "index.html"));
    assert!(matches!(asked, DaemonMessage::Error(error) if error.code == ErrorCode::UnknownPanel));
    let mut agent = agent(&rig);
    let answer = agent.tool("page_check", json!({"panel": PAGE}));
    assert_eq!(answer.code(), "invalid_arguments");
}
