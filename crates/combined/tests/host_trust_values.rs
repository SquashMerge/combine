#![cfg(feature = "test-support")]
//! `HostTrust::record_value`: `FsHostTrust` writes a value approval under the file's lock, and
//! `NoHostTrust` and `FixedHostTrust` answer it. `FsHostTrust` also loads a plugin's kind files.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::{collections::BTreeMap, fs};

use combined::adapters::fs::host_trust::FsHostTrust;
use combined::model::{
    parse_trust_file, plugin_hash, ContentHash, ManifestApproval, Origin, PluginInstall,
    PopupApproval, Release, Scope, TrustFile, ValueApproval, TRUST_MAX_BYTES,
};
use combined::ports::{
    HostTrust, NoHostTrust, PageFile, TrustState, TrustWriteError, ViewCheck, ViewCheckError,
    ViewDiagnostic,
};
use combined::testing::{FixedHostTrust, ShortTempDir};
use combined::wiring::loader::build_view_check;
use serde_json::json;
use sha2::{Digest, Sha256};

fn approval(key: &str, value: serde_json::Value, at_ms: u64) -> ValueApproval {
    ValueApproval {
        space: "/work/p".to_owned(),
        key: key.to_owned(),
        value,
        at_ms,
    }
}

fn open(dir: &std::path::Path) -> Arc<FsHostTrust> {
    FsHostTrust::unwatched_checked(dir, Arc::new(|_: &str| {}), build_view_check())
}

#[test]
fn record_value_writes_under_the_lock_and_rereads() {
    let dir = ShortTempDir::new();
    let trust = open(dir.path());
    let generation = trust.current().generation;
    trust
        .record_value(approval("jira.project", json!("PROJ"), 5))
        .unwrap();
    let snapshot = trust.current();
    assert!(snapshot.generation > generation);
    assert_eq!(snapshot.file.values().len(), 1);
    let written = fs::read(dir.path().join("trust.json")).unwrap();
    assert_eq!(parse_trust_file(&written).unwrap(), *snapshot.file);
    let mode = |name: &str| {
        fs::metadata(dir.path().join(name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode("trust.json"), 0o600);
    assert_eq!(mode(".trust.json.lock"), 0o600);

    // The same value writes nothing; a newer time or another value does.
    let again = trust.current().generation;
    trust
        .record_value(approval("jira.project", json!("PROJ"), 5))
        .unwrap();
    assert_eq!(trust.current().generation, again);
    trust
        .record_value(approval("jira.project", json!("PROJ"), 9))
        .unwrap();
    trust
        .record_value(approval("jira.project", json!("NEW"), 9))
        .unwrap();
    let values = trust.current().file.values().to_vec();
    assert_eq!(values.len(), 2);
    assert_eq!(
        values
            .iter()
            .find(|v| v.value == json!("PROJ"))
            .unwrap()
            .at_ms,
        9
    );
}

#[test]
fn a_popup_approval_is_written_beside_the_others_and_ends_with_its_record() {
    let dir = ShortTempDir::new();
    let trust = open(dir.path());
    trust
        .record_value(approval("jira.project", json!("PROJ"), 5))
        .unwrap();
    let old = fs::read(dir.path().join("trust.json")).unwrap();
    let popup = PopupApproval {
        plugin: "github".to_owned(),
        release: Release {
            major: 2,
            minor: 5,
            patch: 0,
        },
        panel_type: "pr-detail".to_owned(),
        hash: "a".repeat(64),
        at_ms: 7,
    };
    trust.record_popup(popup.clone()).unwrap();
    assert_eq!(trust.current().file.popups(), std::slice::from_ref(&popup));
    assert_eq!(trust.current().file.values().len(), 1);
    let written = fs::read(dir.path().join("trust.json")).unwrap();
    assert_eq!(parse_trust_file(&written).unwrap(), *trust.current().file);
    // The user takes the record out of the file.
    fs::write(dir.path().join("trust.json"), old).unwrap();
    trust.reread();
    assert!(trust.current().file.popups().is_empty());
    assert_eq!(
        NoHostTrust.record_popup(popup),
        Err(TrustWriteError::NoFile)
    );
}

#[test]
fn a_full_file_keeps_the_popup_approval_just_given() {
    let dir = ShortTempDir::new();
    // 66 user approvals, with the settings of the last one `short` bytes smaller.
    let full = |short: usize| {
        let records: Vec<_> = (0..66)
            .map(|n| {
                let mut left = 128_000 - if n == 65 { short } else { 0 };
                let settings: BTreeMap<_, _> = (0..32)
                    .map(|i| {
                        let len = left.min(4_000);
                        left -= len;
                        (format!("a.k{i:02}"), "v".repeat(len))
                    })
                    .collect();
                json!({ "hash": format!("{n:064x}"), "space": "/work/p", "panel": "i".repeat(60),
                    "origin": "user", "at_ms": 1_000 + n, "settings": settings })
            })
            .collect();
        json!({ "version": 1, "manifests": records }).to_string()
    };
    let parsed = parse_trust_file(full(128_000).as_bytes()).unwrap();
    let room = TRUST_MAX_BYTES - parsed.encode().len();
    assert!((20..128_000).contains(&room), "{room}");
    let full = parse_trust_file(full(128_000 + 20 - room).as_bytes()).unwrap();
    assert_eq!(TRUST_MAX_BYTES - full.encode().len(), 20, "nothing fits");
    let users = full.manifests().len();
    fs::write(dir.path().join("trust.json"), full.encode()).unwrap();
    let trust = open(dir.path());
    let popup = PopupApproval {
        plugin: "github".to_owned(),
        release: Release {
            major: 2,
            minor: 5,
            patch: 0,
        },
        panel_type: "pr-detail".to_owned(),
        hash: "f".repeat(64),
        // The clock runs behind every record of the file.
        at_ms: 1,
    };
    trust.record_popup(popup.clone()).unwrap();
    let file = trust.current().file;
    assert_eq!(file.popups(), std::slice::from_ref(&popup));
    assert_eq!(file.manifests().len(), users - 1);
}

#[test]
fn a_value_that_is_taken_back_leaves_the_others() {
    let dir = ShortTempDir::new();
    let trust = open(dir.path());
    let one = approval("jira.project", json!("PROJ"), 5);
    let others = [
        approval("jira.project", json!("NEW"), 5),
        approval("jira.board", json!("PROJ"), 5),
        ValueApproval {
            space: "/work/q".to_owned(),
            ..one.clone()
        },
    ];
    for value in others.iter().chain([&one]) {
        trust.record_value(value.clone()).unwrap();
    }
    // When it was approved doesn't matter.
    let asked = ValueApproval {
        at_ms: 9,
        ..one.clone()
    };
    trust.forget_value(&asked).unwrap();
    let left = trust.current();
    assert_eq!(left.file.values().len(), 3);
    assert!(others
        .iter()
        .all(|other| left.file.values().contains(other)));
    let written = fs::read(dir.path().join("trust.json")).unwrap();
    assert_eq!(parse_trust_file(&written).unwrap(), *left.file);
    // One that isn't there writes nothing.
    trust.forget_value(&asked).unwrap();
    assert_eq!(trust.current().generation, left.generation);
}

#[test]
fn record_value_never_writes_an_invalid_file() {
    let dir = ShortTempDir::new();
    fs::write(dir.path().join("trust.json"), "{ not json").unwrap();
    let error = open(dir.path())
        .record_value(approval("a.b", json!(1), 1))
        .unwrap_err();
    assert!(matches!(error, TrustWriteError::Invalid(_)), "{error:?}");
    assert_eq!(
        fs::read(dir.path().join("trust.json")).unwrap(),
        b"{ not json"
    );

    let none = FsHostTrust::unwatched_checked(
        PathBuf::from("/nonexistent-combined-trust/inner"),
        Arc::new(|_: &str| {}),
        build_view_check(),
    );
    assert!(none.record_value(approval("a.b", json!(1), 1)).is_err());
}

#[test]
fn no_host_trust_has_no_file_to_record_to() {
    assert_eq!(
        NoHostTrust.record_value(approval("a.b", json!(1), 1)),
        Err(TrustWriteError::NoFile)
    );
}

#[test]
fn the_fixed_host_trust_records_values_and_can_fail() {
    let trust = FixedHostTrust::new();
    let woken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = woken.clone();
    trust.on_change(Box::new(move || {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    let first = approval("a.b", json!("x"), 3);
    trust.record_value(first.clone()).unwrap();
    assert_eq!(trust.recorded_values(), vec![first.clone()]);
    assert!(trust.recorded().is_empty());
    assert_eq!(trust.current().file.values(), [first]);
    assert_eq!(woken.load(std::sync::atomic::Ordering::SeqCst), 1);

    trust.fail_records(true);
    assert!(matches!(
        trust.record_value(approval("a.b", json!("y"), 4)),
        Err(TrustWriteError::Io(_))
    ));
    assert_eq!(trust.recorded_values().len(), 1);
    assert_eq!(trust.current().file.values().len(), 1);
}

const KIND: &str = r#"{"version":1,"title":"List","record":"combine/issue@1","selection":{"sets":"selected_issue","value":"/ref","schema":{"type":"object"}},"view":{}}"#;
const MANIFEST: &str = r#"{"version":1,"name":"acme","release":"1.0.0","kinds":["list"],"panels":{"mine":{"title":"Mine","kind":"acme@1/list","loader":"l.js"}}}"#;
const LOADER: &str = "export default async () => [];";
const UNKNOWN: &str = "the kind acme/list: the view at /node names no node the view language has";

/// Writes a plugin `acme` 1.0.0 with the kind `list` holding `kind`, installs it in trust.json
/// and returns the folder holding both.
fn kind_plugin(kind: &str) -> ShortTempDir {
    let dir = ShortTempDir::new();
    let install = store(
        &dir,
        &[
            ("kinds/list.json", kind.as_bytes()),
            ("l.js", LOADER.as_bytes()),
            ("plugin.json", MANIFEST.as_bytes()),
        ],
    );
    write(&dir, &TrustFile::empty().with_install(install).unwrap());
    dir
}

fn store(dir: &ShortTempDir, files: &[(&str, &[u8])]) -> PluginInstall {
    let hash = plugin_hash(files);
    let folder = dir.path().join("plugins").join(&hash);
    for (path, text) in files {
        let target = folder.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, text).unwrap();
    }
    PluginInstall {
        scope: Scope::Host,
        name: "acme".to_owned(),
        release: Release::parse("1.0.0").unwrap(),
        hash,
        at_ms: 1,
    }
}

fn write(dir: &ShortTempDir, file: &TrustFile) {
    fs::write(dir.path().join("trust.json"), file.encode()).unwrap();
}

#[test]
fn a_plugin_with_kinds_loads_its_kind_files() {
    let dir = kind_plugin(KIND);
    let trust = open(dir.path());
    let approved = trust.current().plugins[0].approved.clone().unwrap();
    assert_eq!(approved.kinds.keys().collect::<Vec<_>>(), ["list"]);
    assert_eq!(&*approved.kinds["list"], KIND.as_bytes());
    assert_eq!(approved.loaders.keys().collect::<Vec<_>>(), ["l.js"]);
}

const PAGE_MANIFEST: &str = r#"{"version":1,"name":"acme","release":"1.0.0","panels":{"board":{"title":"Board","page":"pages/board","loader":"l.js"}}}"#;

fn page_plugin(more: &[(&str, &[u8])]) -> ShortTempDir {
    let dir = ShortTempDir::new();
    let mut files: Vec<(&str, &[u8])> = vec![
        ("l.js", LOADER.as_bytes()),
        ("plugin.json", PAGE_MANIFEST.as_bytes()),
    ];
    files.extend(more);
    let install = store(&dir, &files);
    write(&dir, &TrustFile::empty().with_install(install).unwrap());
    dir
}

#[test]
fn a_plugin_with_a_page_keeps_the_size_and_hash_of_the_pages_files() {
    let large = vec![0xff; 1_048_576];
    let dir = page_plugin(&[
        ("pages/board/index.html", b"<p>board</p>"),
        ("pages/board/img/map.png", &large),
        // Beside the folder, not in it.
        ("pages/board.txt", b"x"),
    ]);
    let trust = open(dir.path());
    let approved = trust.current().plugins[0].approved.clone().unwrap();
    let kept: Vec<(&str, u32)> = approved
        .page_files
        .iter()
        .map(|(path, info)| (path.as_str(), info.size))
        .collect();
    assert_eq!(
        kept,
        [
            ("pages/board/img/map.png", 1_048_576),
            ("pages/board/index.html", 12)
        ]
    );
    assert_eq!(
        approved.page_files["pages/board/img/map.png"].hash,
        ContentHash(Sha256::digest(&large).into())
    );
    assert_eq!(approved.loaders.keys().collect::<Vec<_>>(), ["l.js"]);
}

#[test]
fn a_page_file_is_read_only_while_it_is_the_approved_one() {
    let path = "pages/board/index.html";
    let dir = page_plugin(&[(path, b"<p>board</p>")]);
    let trust = open(dir.path());
    let approved = trust.current().plugins[0].approved.clone().unwrap();
    let file = PageFile {
        path: "index.html".to_owned(),
        size: 12,
        hash: approved.page_files[path].hash,
    };
    let read = || trust.read_page_file(&approved.hash, path, &file);
    assert_eq!(read().as_deref(), Some(&b"<p>board</p>"[..]));
    assert_eq!(trust.read_page_file("0", path, &file), None);
    let at = dir.path().join("plugins").join(&approved.hash).join(path);
    for other in ["<p>BOARD</p>", "<p>board</p> ", ""] {
        fs::write(&at, other).unwrap();
        assert_eq!(read(), None, "{other:?}");
    }
    fs::remove_file(&at).unwrap();
    assert_eq!(read(), None);
    let aside = dir.path().join("aside.html");
    fs::write(&aside, "<p>board</p>").unwrap();
    std::os::unix::fs::symlink(&aside, &at).unwrap();
    assert_eq!(read(), None, "never through a link");
}

#[test]
fn an_invalid_kind_file_makes_the_plugin_unavailable() {
    let dir = kind_plugin(r#"{"version":2}"#);
    let trust = open(dir.path());
    let reason = trust.current().plugins[0].approved.clone().unwrap_err();
    assert!(
        reason.contains("the kind acme/list: /version must be 1"),
        "{reason}"
    );
}

#[test]
fn v2_initial_snapshot_refuses_an_unknown_node() {
    let invalid = KIND.replace(r#""view":{}"#, r#""view":{"node":"unknown"}"#);
    let dir = kind_plugin(&invalid);
    let trust = open(dir.path());
    assert_eq!(
        trust.current().plugins[0].approved.as_ref().unwrap_err(),
        UNKNOWN
    );
}

#[test]
fn v2_initial_snapshot_reports_only_the_first_ordered_authored_error() {
    let checker = build_view_check();
    for (view, pointer, expected) in [
        (
            r#"{"node":"stack","aardvark":true}"#,
            "/aardvark",
            "the kind acme/list: the view at /aardvark ",
        ),
        (
            r#"{"node":"stack","zebra":true}"#,
            "",
            "the kind acme/list: the view needs children",
        ),
    ] {
        let diagnostics = checker
            .check(view, Arc::new(|| false), Arc::default())
            .unwrap();
        assert_eq!(diagnostics.len(), 2);
        assert_eq!(diagnostics[0].pointer, pointer);
        let kind = KIND.replace(r#""view":{}"#, &format!(r#""view":{view}"#));
        let dir = kind_plugin(&kind);
        let trust = open(dir.path());
        let reason = trust.current().plugins[0].approved.clone().unwrap_err();
        assert!(reason.starts_with(expected), "{reason}");
        let first = &diagnostics[0];
        let at = if first.pointer.is_empty() {
            String::new()
        } else {
            format!(" at {}", first.pointer)
        };
        assert_eq!(
            reason,
            format!("the kind acme/list: the view{at} {}", first.message)
        );
        assert!(!reason.contains(&diagnostics[1].message));
    }
}

#[test]
fn v2_checks_and_approves_the_captured_bytes_even_if_a_later_kind_file_is_edited() {
    struct EditDuringCheck {
        edit: Mutex<Option<PathBuf>>,
        real: Arc<dyn ViewCheck>,
        seen: Mutex<Vec<String>>,
    }

    impl ViewCheck for EditDuringCheck {
        fn check(
            &self,
            view: &str,
            expired: Arc<dyn Fn() -> bool + Send + Sync>,
            stop: Arc<AtomicBool>,
        ) -> Result<Vec<ViewDiagnostic>, ViewCheckError> {
            if let Some(file) = self.edit.lock().unwrap().take() {
                let edited = KIND.replace(r#""view":{}"#, r#""view":{"node":"unknown"}"#);
                fs::write(file, edited).unwrap();
            }
            self.seen.lock().unwrap().push(view.to_owned());
            self.real.check(view, expired, stop)
        }
    }

    let dir = ShortTempDir::new();
    let manifest = MANIFEST.replace(r#"["list"]"#, r#"["zeta","list"]"#);
    // Whitespace is deliberate: the check receives the actual captured View JSON text.
    let later = KIND.replace(
        r#""view":{}"#,
        r#""view":{ "node":"markdown", "value":"before" }"#,
    );
    let install = store(
        &dir,
        &[
            ("plugin.json", manifest.as_bytes()),
            ("l.js", LOADER.as_bytes()),
            ("kinds/zeta.json", KIND.as_bytes()),
            ("kinds/list.json", later.as_bytes()),
        ],
    );
    let file = dir
        .path()
        .join("plugins")
        .join(&install.hash)
        .join("kinds/list.json");
    write(&dir, &TrustFile::empty().with_install(install).unwrap());
    let checker = Arc::new(EditDuringCheck {
        edit: Mutex::new(Some(file.clone())),
        real: build_view_check(),
        seen: Mutex::default(),
    });
    let trust = FsHostTrust::unwatched_checked(dir.path(), Arc::new(|_| {}), checker.clone());
    let snapshot = trust.current();
    let approved = snapshot.plugins[0].approved.as_ref().unwrap();
    assert_eq!(
        checker.seen.lock().unwrap().as_slice(),
        ["{}", r#"{ "node":"markdown", "value":"before" }"#]
    );
    assert_eq!(&*approved.kinds["list"], later.as_bytes());
    assert!(fs::read_to_string(file)
        .unwrap()
        .contains(r#""node":"unknown""#));

    trust.reread();
    let changed = trust.current();
    assert!(changed.plugins[0]
        .approved
        .as_ref()
        .unwrap_err()
        .contains("no longer match"));
    assert_eq!(
        checker.seen.lock().unwrap().len(),
        2,
        "hash mismatch wins before checking"
    );
}

#[test]
fn v2_unreadable_trust_reuses_file_records_but_not_a_previously_verified_install() {
    let dir = kind_plugin(KIND);
    let trust = open(dir.path());
    let value = approval("acme.test", json!("prior"), 1);
    trust.record_value(value.clone()).unwrap();
    let before = trust.current();
    assert!(before.plugins[0].approved.is_ok());
    let path = dir.path().join("trust.json");
    let saved = dir.path().join("saved.json");
    fs::rename(&path, &saved).unwrap();
    fs::create_dir(&path).unwrap();
    let kind = dir
        .path()
        .join("plugins")
        .join(&before.plugins[0].install.hash)
        .join("kinds/list.json");
    fs::write(&kind, b"{}").unwrap();
    trust.reread();
    let unreadable = trust.current();
    let TrustState::Invalid(error) = unreadable.state else {
        panic!("expected unreadable trust");
    };
    assert!(error.detail.contains("couldn't be read"), "{error}");
    assert!(Arc::ptr_eq(&unreadable.file, &before.file));
    assert_eq!(unreadable.file.values(), [value]);
    assert!(unreadable.plugins[0]
        .approved
        .as_ref()
        .unwrap_err()
        .contains("no longer match"));

    fs::remove_dir(&path).unwrap();
    fs::rename(saved, path).unwrap();
    fs::write(&kind, KIND).unwrap();
    trust.reread();
    assert_eq!(trust.current().state, TrustState::Loaded);
    assert!(trust.current().plugins[0].approved.is_ok());
}

#[test]
fn v2_initial_snapshot_bounds_and_escapes_authored_pointers() {
    let reason = |member: &str| {
        let view = json!({
            "node": "stack", "children": [{"node": "stack", "children": [], (member): true}]
        });
        let kind = KIND.replace(r#""view":{}"#, &format!(r#""view":{view}"#));
        let dir = kind_plugin(&kind);
        open(dir.path()).current().plugins[0]
            .approved
            .clone()
            .unwrap_err()
    };
    let long = reason(&"é".repeat(1024));
    assert!(long.len() <= 1024);
    assert!(
        long.starts_with("the kind acme/list: the view at /children/0 isn't"),
        "{long}"
    );
    let control = reason("a\nb");
    assert!(!control.contains('\n'));
    assert!(control.contains(r"at /children/0/a\nb"), "{control}");
}

#[test]
fn v2_initial_snapshot_runs_after_all_old_checks_and_in_declaration_order() {
    let dir = ShortTempDir::new();
    let manifest = MANIFEST.replace(r#"["list"]"#, r#"["zeta","list"]"#);
    let wrong_node = KIND.replace(r#""view":{}"#, r#""view":{"node":"unknown"}"#);
    let case = |name: &str, release: &str, loader: &[u8], list: &[u8], expected: &str| {
        let mut install = store(
            &dir,
            &[
                ("plugin.json", manifest.as_bytes()),
                ("l.js", loader),
                ("kinds/list.json", list),
                ("kinds/zeta.json", wrong_node.as_bytes()),
            ],
        );
        install.name = name.to_owned();
        install.release = Release::parse(release).unwrap();
        write(&dir, &TrustFile::empty().with_install(install).unwrap());
        let snapshot = open(dir.path()).current();
        let reason = snapshot.plugins[0].approved.as_ref().unwrap_err();
        assert!(reason.contains(expected), "{reason}");
    };
    case(
        "acme",
        "1.0.0",
        LOADER.as_bytes(),
        wrong_node.as_bytes(),
        "the kind acme/zeta: the view at /node names no node the view language has",
    );
    case(
        "acme",
        "1.0.0",
        LOADER.as_bytes(),
        br#"{"version":2}"#,
        "the kind acme/list: /version must be 1",
    );
    case(
        "acme",
        "1.0.0",
        b"\xff",
        wrong_node.as_bytes(),
        "panels.mine.loader isn't UTF-8 text",
    );
    case(
        "not-acme",
        "1.0.0",
        LOADER.as_bytes(),
        wrong_node.as_bytes(),
        "its plugin.json names acme 1.0.0, not the installed not-acme 1.0.0",
    );
    case(
        "acme",
        "1.2.0",
        LOADER.as_bytes(),
        wrong_node.as_bytes(),
        "its plugin.json names acme 1.0.0, not the installed acme 1.2.0",
    );
}

struct CountingCheck {
    real: Arc<dyn ViewCheck>,
    calls: AtomicUsize,
    fail: AtomicBool,
}

impl ViewCheck for CountingCheck {
    fn check(
        &self,
        view: &str,
        expired: Arc<dyn Fn() -> bool + Send + Sync>,
        stop: Arc<AtomicBool>,
    ) -> Result<Vec<ViewDiagnostic>, ViewCheckError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if self.fail.swap(false, Ordering::Relaxed) {
            return Err(ViewCheckError::MemoryLimit);
        }
        self.real.check(view, expired, stop)
    }
}

#[test]
fn v2_cache_and_recovery_rechecks_changed_or_unverified_inputs() {
    let invalid = KIND.replace(r#""view":{}"#, r#""view":{"node":"unknown"}"#);
    let dir = kind_plugin(&invalid);
    let path = dir.path().join("trust.json");
    let bad_file = parse_trust_file(&fs::read(&path).unwrap()).unwrap();
    let bad_hash = &bad_file.plugins()[0].hash;
    let bad_kind = dir
        .path()
        .join("plugins")
        .join(bad_hash)
        .join("kinds/list.json");
    let checker = Arc::new(CountingCheck {
        real: build_view_check(),
        calls: AtomicUsize::new(0),
        fail: AtomicBool::new(false),
    });
    let calls = || checker.calls.load(Ordering::Relaxed);
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = lines.clone();
    let trust = FsHostTrust::unwatched_checked(
        dir.path(),
        Arc::new(move |line| log.lock().unwrap().push(line.to_string())),
        checker.clone(),
    );
    let reason = || trust.current().plugins[0].approved.clone().unwrap_err();
    assert_eq!(reason(), UNKNOWN);
    let generation = trust.current().generation;
    trust.reread();
    assert_eq!(calls(), 1);
    assert_eq!(trust.current().generation, generation);
    {
        let lines = lines.lock().unwrap();
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.ends_with("the kind acme/list: invalid view"))
                .count(),
            1
        );
        assert!(!lines.iter().any(|line| line.contains("/node")));
    }

    let value = approval("acme.test", json!("kept"), 4);
    let prior = ManifestApproval {
        hash: "a".repeat(64),
        space: value.space.clone(),
        panel: "mine".into(),
        origin: Origin::User,
        at_ms: 4,
        settings: BTreeMap::new(),
    };
    trust.record(prior.clone()).unwrap();
    trust.record_value(value.clone()).unwrap();
    assert_eq!(calls(), 1);

    // Invalid trust falls back to the file's records, not to previous verification.
    fs::write(&path, b"{ no trust file").unwrap();
    fs::remove_file(&bad_kind).unwrap();
    trust.reread();
    assert!(matches!(trust.current().state, TrustState::Invalid(_)));
    assert!(reason().contains("no longer match"), "{}", reason());
    assert_eq!(
        trust.current().file.manifests(),
        std::slice::from_ref(&prior)
    );
    assert_eq!(trust.current().file.values(), [value]);
    assert_eq!(calls(), 1);
    fs::write(&bad_kind, &invalid).unwrap();
    trust.reread();
    assert_eq!(reason(), UNKNOWN);
    assert_eq!(calls(), 2);

    let valid = store(
        &dir,
        &[
            ("plugin.json", MANIFEST.as_bytes()),
            ("kinds/list.json", KIND.as_bytes()),
            ("l.js", LOADER.as_bytes()),
        ],
    );
    let good_file = trust.current().file.with_install(valid.clone()).unwrap();
    checker.fail.store(true, Ordering::Relaxed);
    write(&dir, &good_file);
    trust.reread();
    assert_eq!(
        reason(),
        "the kind acme/list: the view check could not finish (memory limit)"
    );
    assert_eq!(calls(), 3);
    trust.reread();
    assert_eq!(calls(), 4);
    let approved = trust.current().plugins[0].approved.clone().unwrap();
    trust.reread();
    assert_eq!(calls(), 4);
    assert!(Arc::ptr_eq(
        &approved,
        trust.current().plugins[0].approved.as_ref().unwrap()
    ));
    assert_eq!(trust.current().file.manifests(), [prior]);

    let project = PluginInstall {
        scope: Scope::Project("/work/p".into()),
        ..valid
    };
    write(&dir, &good_file.with_install(project).unwrap());
    trust.reread();
    assert_eq!(
        calls(),
        5,
        "the same files under a new install identity need a check"
    );
    assert!(trust
        .current()
        .plugins
        .iter()
        .all(|plugin| plugin.approved.is_ok()));

    fs::remove_file(&path).unwrap();
    trust.reread();
    assert_eq!(trust.current().state, TrustState::Missing);
    assert!(trust.current().plugins.is_empty());
    assert!(trust.current().file.manifests().is_empty());
    assert!(trust.current().file.values().is_empty());

    write(&dir, &good_file);
    trust.reread();
    assert_eq!(calls(), 6, "a removed install loses its verdict");
    assert!(trust.current().plugins[0].approved.is_ok());
}
