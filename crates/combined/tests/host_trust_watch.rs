#![cfg(feature = "test-support")]
//! `FsHostTrust`: trust.json, the plugin store and the approved copies.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use combined::adapters::fs::host_trust::FsHostTrust;
use combined::model::{
    parse_trust_file, plugin_hash, ManifestApproval, Origin, PluginInstall, Release, Scope,
    TrustFile,
};
use combined::ports::{
    HostTrust, TrustState, TrustWriteError, ViewCheck, ViewCheckError, ViewDiagnostic,
};
use combined::testing::{wait_until, ShortTempDir};
use combined::wiring::loader::build_view_check;
use serde_json::json;

const LOADER: &str = "export default async () => [];";

type Lines = Arc<Mutex<Vec<String>>>;

fn manifest(name: &str, release: &str) -> String {
    json!({ "version": 1, "name": name, "release": release, "panels": {
        "issue-list": { "title": "Issues", "produces": "combine/issue@1", "loader": "l.js",
            "paging": { "mode": "snapshot", "key": "/ref" } } } })
    .to_string()
}

fn files(name: &str, release: &str) -> Vec<(String, String)> {
    vec![
        ("plugin.json".to_string(), manifest(name, release)),
        ("l.js".to_string(), LOADER.to_string()),
    ]
}

fn hash_of(files: &[(String, String)]) -> String {
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_bytes()))
        .collect();
    plugin_hash(&refs)
}

fn store(dir: &Path, files: &[(String, String)]) -> String {
    let hash = hash_of(files);
    let folder = dir.join("plugins").join(&hash);
    for (path, text) in files {
        let target = folder.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, text).unwrap();
    }
    hash
}

fn install(name: &str, release: &str, hash: &str) -> PluginInstall {
    PluginInstall {
        scope: Scope::Host,
        name: name.to_string(),
        release: Release::parse(release).unwrap(),
        hash: hash.to_string(),
        at_ms: 1,
    }
}

fn write_trust(dir: &Path, file: &TrustFile) {
    fs::write(dir.join("trust.json"), file.encode()).unwrap();
}

fn approval(hash: &str, origin: Origin) -> ManifestApproval {
    ManifestApproval {
        hash: hash.to_string(),
        space: "/work/p".to_string(),
        panel: "issues".to_string(),
        origin,
        at_ms: 5,
        settings: BTreeMap::new(),
    }
}

fn open(dir: &Path) -> (Arc<FsHostTrust>, Lines) {
    let lines: Lines = Arc::default();
    let sink = lines.clone();
    let trust = FsHostTrust::unwatched_checked(
        dir,
        Arc::new(move |line: &str| sink.lock().unwrap().push(line.to_string())),
        build_view_check(),
    );
    (trust, lines)
}

fn installed(dir: &Path, name: &str, release: &str) -> (String, TrustFile) {
    let hash = store(dir, &files(name, release));
    let file = TrustFile::empty()
        .with_install(install(name, release, &hash))
        .unwrap();
    write_trust(dir, &file);
    (hash, file)
}

fn reason(trust: &FsHostTrust) -> String {
    trust.current().plugins[0].approved.clone().unwrap_err()
}

#[test]
fn a_missing_trust_file_installs_and_approves_nothing() {
    let dir = ShortTempDir::new();
    let (trust, lines) = open(dir.path());
    let snapshot = trust.current();
    assert_eq!(snapshot.state, TrustState::Missing);
    assert!(snapshot.plugins.is_empty());
    assert!(snapshot.file.plugins().is_empty() && snapshot.file.manifests().is_empty());
    assert_eq!(snapshot.generation, 0);
    assert!(lines.lock().unwrap().is_empty());
}

#[test]
fn an_install_loads_its_approved_copy() {
    let dir = ShortTempDir::new();
    let (hash, _) = installed(dir.path(), "jira", "1.2.0");
    let (trust, lines) = open(dir.path());
    let snapshot = trust.current();
    assert_eq!(snapshot.state, TrustState::Loaded);
    assert_eq!(snapshot.generation, 1);
    let approved = snapshot.plugins[0].approved.clone().unwrap();
    assert_eq!(approved.hash, hash);
    assert_eq!(approved.manifest.name, "jira");
    assert_eq!(&*approved.loaders["l.js"], LOADER);
    let lines = lines.lock().unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].ends_with("loaded: 1 plugin installs (0 unavailable), 0 panel approvals"));
    drop(lines);
    trust.reread();
    assert_eq!(
        trust.current().generation,
        1,
        "an unchanged read changes nothing"
    );
}

#[test]
fn last_good_trust_keeps_only_hash_verified_event_declarations() {
    let dir = ShortTempDir::new();
    let mut files = files("jira", "1.2.0");
    let mut plugin: serde_json::Value = serde_json::from_str(&files[0].1).unwrap();
    let schema = json!({"type":"object","required":["key"],"properties":{"key":{"type":"string"}}});
    plugin["events"] = json!({
        "changed": {"description":"Changed","schema":schema,"emitters":["loader"]},
    });
    files[0].1 = plugin.to_string();
    let hash = store(dir.path(), &files);
    let file = TrustFile::empty()
        .with_install(install("jira", "1.2.0", &hash))
        .unwrap();
    write_trust(dir.path(), &file);
    let (trust, _) = open(dir.path());
    let accepted = trust.current();
    assert_eq!(
        accepted.plugins[0]
            .approved
            .as_ref()
            .unwrap()
            .manifest
            .events["plugin/jira/changed"]
            .schema,
        schema
    );

    fs::write(dir.path().join("trust.json"), b"{ broken").unwrap();
    trust.reread();
    let invalid = trust.current();
    assert!(matches!(invalid.state, TrustState::Invalid(_)));
    assert_eq!(invalid.file, accepted.file);
    assert_eq!(invalid.plugins, accepted.plugins);

    plugin["events"]["changed"]["schema"] = json!({"type":"array"});
    files[0].1 = plugin.to_string();
    let new_hash = store(dir.path(), &files);
    write_trust(
        dir.path(),
        &file
            .with_install(install("jira", "1.2.0", &new_hash))
            .unwrap(),
    );
    trust.reread();
    assert_eq!(trust.current().state, TrustState::Loaded);
    assert_eq!(trust.current().plugins[0].install.hash, new_hash);
    assert_eq!(
        reason(&trust),
        "its plugin.json can't be used (events): events.changed.schema: must have type object at its root"
    );
}

#[test]
fn files_changed_after_install_make_the_plugin_unavailable() {
    let dir = ShortTempDir::new();
    let (hash, _) = installed(dir.path(), "jira", "1.2.0");
    let (trust, _) = open(dir.path());
    let woken = Arc::new(Mutex::new(0u32));
    let count = woken.clone();
    trust.on_change(Box::new(move || *count.lock().unwrap() += 1));
    assert!(trust.current().plugins[0].approved.is_ok());

    let loader = dir.path().join("plugins").join(&hash).join("l.js");
    trust.reread();
    trust.reread();
    assert_eq!(
        *woken.lock().unwrap(),
        0,
        "an unchanged re-read wakes no one"
    );

    fs::write(&loader, "export default async () => [{}]; // changed").unwrap();
    trust.reread();
    assert_eq!(
        reason(&trust),
        "its installed files no longer match the approved plugin hash; reinstall it"
    );
    assert_eq!(*woken.lock().unwrap(), 1);
    trust.reread();
    assert_eq!(
        *woken.lock().unwrap(),
        1,
        "the same unavailable plugin wakes no one again"
    );

    fs::write(&loader, LOADER).unwrap();
    trust.reread();
    assert!(
        trust.current().plugins[0].approved.is_ok(),
        "restored bytes load again"
    );

    fs::remove_file(&loader).unwrap();
    trust.reread();
    assert_eq!(
        reason(&trust),
        "its installed files no longer match the approved plugin hash; reinstall it"
    );
    fs::remove_dir_all(dir.path().join("plugins").join(&hash)).unwrap();
    trust.reread();
    assert_eq!(
        reason(&trust),
        "its installed files are missing; reinstall it"
    );
}

#[test]
fn a_symlink_in_the_store_is_refused() {
    let dir = ShortTempDir::new();
    let (hash, _) = installed(dir.path(), "jira", "1.2.0");
    let folder = dir.path().join("plugins").join(&hash);
    let real = dir.path().join("elsewhere.js");
    fs::rename(folder.join("l.js"), &real).unwrap();
    symlink(&real, folder.join("l.js")).unwrap();
    let (trust, _) = open(dir.path());
    assert_eq!(
        reason(&trust),
        "its store folder holds a file the installer didn't write"
    );
}

#[test]
fn a_symlinked_store_folder_is_refused() {
    let dir = ShortTempDir::new();
    let (hash, _) = installed(dir.path(), "jira", "1.2.0");
    let folder = dir.path().join("plugins").join(&hash);
    let real = dir.path().join("elsewhere");
    fs::rename(&folder, &real).unwrap();
    symlink(&real, &folder).unwrap();
    let (trust, _) = open(dir.path());
    assert_eq!(
        reason(&trust),
        "its store folder holds a file the installer didn't write"
    );
}

#[test]
fn a_symlinked_plugin_store_is_refused() {
    let dir = ShortTempDir::new();
    let config = dir.path().join("cfg");
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir_all(&config).unwrap();
    // A valid store, reached only through a symlink at `<config>/plugins`.
    let hash = store(&elsewhere, &files("jira", "1.2.0"));
    symlink(elsewhere.join("plugins"), config.join("plugins")).unwrap();
    let file = TrustFile::empty()
        .with_install(install("jira", "1.2.0", &hash))
        .unwrap();
    write_trust(&config, &file);
    let (trust, _) = open(&config);
    assert_eq!(
        reason(&trust),
        "its plugin store folder is a symlink or isn't a folder"
    );
}

#[test]
fn a_same_size_change_with_its_mtime_restored_is_noticed() {
    let dir = ShortTempDir::new();
    let (hash, _) = installed(dir.path(), "jira", "1.2.0");
    let (trust, _) = open(dir.path());
    assert!(trust.current().plugins[0].approved.is_ok());

    let loader = dir.path().join("plugins").join(&hash).join("l.js");
    let before = fs::metadata(&loader).unwrap();
    let changed = LOADER.replace("[]", "[1]").replace("async ", "async");
    assert_eq!(changed.len(), LOADER.len());
    fs::write(&loader, &changed).unwrap();
    fs::File::options()
        .write(true)
        .open(&loader)
        .unwrap()
        .set_modified(before.modified().unwrap())
        .unwrap();
    let after = fs::metadata(&loader).unwrap();
    assert_eq!(
        (after.len(), after.modified().unwrap()),
        (before.len(), before.modified().unwrap())
    );

    trust.reread();
    assert_eq!(
        reason(&trust),
        "its installed files no longer match the approved plugin hash; reinstall it"
    );
}

/// A store whose hash matches, with `plugin.json` replaced by `manifest`.
fn broken_manifest(manifest: &str) -> String {
    let dir = ShortTempDir::new();
    let files = vec![
        ("plugin.json".to_string(), manifest.to_string()),
        ("l.js".to_string(), LOADER.to_string()),
    ];
    let hash = store(dir.path(), &files);
    let file = TrustFile::empty()
        .with_install(install("jira", "1.2.0", &hash))
        .unwrap();
    write_trust(dir.path(), &file);
    let (trust, lines) = open(dir.path());
    let reason = reason(&trust);
    let logged = lines.lock().unwrap().join("\n");
    assert!(
        logged.contains(&format!("is unavailable: {reason}")),
        "{logged}"
    );
    reason
}

#[test]
fn a_plugin_json_that_fails_its_checks_gives_the_pinned_reason() {
    let parse = r#"{"version":1}"#;
    let error = combined::model::parse_plugin_manifest(parse.as_bytes()).unwrap_err();
    assert_eq!(
        broken_manifest(parse),
        format!(
            "its plugin.json can't be used ({}): {}",
            error.kind.as_str(),
            error.detail
        )
    );

    let produces = manifest("jira", "1.2.0").replace("combine/issue@1", "combine/nope@1");
    let parsed = combined::model::parse_plugin_manifest(produces.as_bytes()).unwrap();
    let error = combined::core::check_plugin(&parsed).unwrap_err();
    let reason = broken_manifest(&produces);
    assert_eq!(
        reason,
        format!(
            "its plugin.json can't be used ({}): {}",
            error.kind.as_str(),
            error.detail
        )
    );
    assert!(
        reason.starts_with(
            "its plugin.json can't be used (panel): panels.issue-list.produces must be one of"
        ),
        "{reason}"
    );
    assert!(!reason.ends_with(')'), "{reason}");
}

#[test]
fn a_plugin_json_naming_another_release_is_unavailable() {
    let dir = ShortTempDir::new();
    let files = files("jira", "1.2.0");
    let hash = store(dir.path(), &files);
    let file = TrustFile::empty()
        .with_install(install("jira", "1.3.0", &hash))
        .unwrap();
    write_trust(dir.path(), &file);
    let (trust, _) = open(dir.path());
    assert_eq!(
        reason(&trust),
        "its plugin.json names jira 1.2.0, not the installed jira 1.3.0"
    );
}

#[test]
fn an_invalid_trust_file_keeps_the_last_good() {
    let dir = ShortTempDir::new();
    let (_, file) = installed(dir.path(), "jira", "1.2.0");
    let (trust, lines) = open(dir.path());
    let good = trust.current();
    fs::write(dir.path().join("trust.json"), "{ not json").unwrap();
    trust.reread();
    trust.reread();
    let snapshot = trust.current();
    assert!(matches!(snapshot.state, TrustState::Invalid(_)));
    assert_eq!(*snapshot.file, file);
    assert_eq!(snapshot.plugins, good.plugins);
    let invalid: Vec<_> = lines
        .lock()
        .unwrap()
        .iter()
        .filter(|line| line.contains("can't be used"))
        .cloned()
        .collect();
    assert_eq!(
        invalid.len(),
        1,
        "logged once per distinct bytes: {invalid:?}"
    );

    fs::remove_file(dir.path().join("trust.json")).unwrap();
    trust.reread();
    assert_eq!(trust.current().state, TrustState::Missing);
    assert!(trust.current().plugins.is_empty());
    assert!(lines
        .lock()
        .unwrap()
        .iter()
        .any(|line| line.contains("is gone")));
}

// #329: under heavy file activity elsewhere on the host, `fseventsd` delivers the watch's events
// minutes late, so a change to trust.json went unseen until the 30 s re-read. The watch here
// never reports anything; only the check of the file's identity every second can see the
// changes within `CHECKED`.

/// How soon a change the watch never reports must be read: the 1 s identity check with slack for
/// a loaded host, well short of the 30 s re-read.
const CHECKED: Duration = Duration::from_secs(10);

fn watch_without_events(dir: &Path) -> Arc<FsHostTrust> {
    FsHostTrust::start_without_events(dir, Arc::new(|_: &str| {}), build_view_check())
}

struct SlowView {
    real: Arc<dyn ViewCheck>,
    entered: Mutex<Option<mpsc::Sender<()>>>,
}

impl ViewCheck for SlowView {
    fn check(
        &self,
        view: &str,
        expired: Arc<dyn Fn() -> bool + Send + Sync>,
        stop: Arc<AtomicBool>,
    ) -> Result<Vec<ViewDiagnostic>, ViewCheckError> {
        if view.contains("slow view") {
            if let Some(entered) = self.entered.lock().unwrap().take() {
                entered.send(()).unwrap();
            }
            while !expired() && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            // Even a late pass from a checker must not become a verified verdict.
            return Ok(Vec::new());
        }
        self.real.check(view, expired, stop)
    }
}

#[test]
fn v2_scan_budget_rotates_uncached_checks_and_publishes_only_whole_snapshots() {
    let dir = ShortTempDir::new();
    let add = |file: TrustFile, name: &str, kind: serde_json::Value| {
        let hash = store(
            dir.path(),
            &[
                (
                    "plugin.json".into(),
                    json!({
                        "version": 1, "name": name, "release": "1.0.0", "kinds": ["list"]
                    })
                    .to_string(),
                ),
                ("kinds/list.json".into(), kind.to_string()),
            ],
        );
        file.with_install(install(name, "1.0.0", &hash)).unwrap()
    };
    let kind = |view: serde_json::Value| {
        json!({
            "version": 1, "title": "List", "record": "combine/issue@1", "view": view
        })
    };
    let valid = kind(json!({}));
    let initial = add(
        add(TrustFile::empty(), "y", valid.clone()),
        "z",
        valid.clone(),
    );
    write_trust(dir.path(), &initial);
    let (entered, entering) = mpsc::channel();
    let trust = FsHostTrust::start_without_events(
        dir.path(),
        Arc::new(|_| {}),
        Arc::new(SlowView {
            real: build_view_check(),
            entered: Mutex::new(Some(entered)),
        }),
    );
    let before = trust.current();
    let last = before.plugins[1].approved.clone().unwrap();
    assert!(before.plugins[0].approved.is_ok());
    let changed = add(
        initial,
        "a",
        kind(json!({"node": "text", "text": "slow view"})),
    );
    let changed = add(changed, "b", valid);
    let changed = add(changed, "x", json!({"version": 2}));

    // Replace Y with the exact bytes but a new inode. Its old success must not be used.
    let folder = dir
        .path()
        .join("plugins")
        .join(&before.plugins[0].install.hash)
        .join("kinds");
    let path = folder.join("list.json");
    let replacement = folder.join("replacement");
    fs::copy(&path, &replacement).unwrap();
    fs::rename(replacement, path).unwrap();

    let (hook, published) = mpsc::channel();
    trust.on_change(Box::new(move || {
        let _ = hook.send(());
    }));
    write_trust(dir.path(), &changed);
    entering.recv_timeout(CHECKED).unwrap();
    assert_eq!(trust.current().generation, before.generation);
    assert!(Arc::ptr_eq(&trust.current().plugins, &before.plugins));
    assert!(published.try_recv().is_err());

    published.recv_timeout(CHECKED).unwrap();
    let first = trust.current();
    assert_eq!(first.generation, before.generation + 1);
    assert_eq!(
        first
            .plugins
            .iter()
            .map(|p| p.install.name.as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "x", "y", "z"]
    );
    let reason = |at: usize| first.plugins[at].approved.as_ref().unwrap_err().as_str();
    assert_eq!(
        reason(0),
        "the kind a/list: the view check could not finish (time limit)"
    );
    assert_eq!(
        reason(1),
        "its view check could not finish (scan budget exhausted)"
    );
    assert!(reason(2).contains("the kind x/list: /version must be 1"));
    assert_eq!(reason(3), reason(1));
    assert!(Arc::ptr_eq(
        &last,
        first.plugins[4].approved.as_ref().unwrap()
    ));

    // A later watcher read has a fresh budget; B and Y get a turn ahead of A.
    fs::write(
        dir.path().join("trust.json"),
        format!("{}\n", changed.encode()),
    )
    .unwrap();
    published.recv_timeout(CHECKED).unwrap();
    let next = trust.current();
    assert_eq!(next.generation, first.generation + 1);
    assert_eq!(next.plugins[0].approved.as_ref().unwrap_err(), reason(0));
    assert!(next.plugins[1].approved.is_ok());
    assert!(next.plugins[3].approved.is_ok());
    assert!(Arc::ptr_eq(
        &last,
        next.plugins[4].approved.as_ref().unwrap()
    ));
}

#[test]
fn v2_scan_budget_shares_the_remainder_restarts_an_install_and_forgets_a_removed_cursor() {
    struct ScriptedWork {
        ms: Arc<AtomicU64>,
        second_kind_calls: AtomicUsize,
        seen: Mutex<Vec<String>>,
        real: Arc<dyn ViewCheck>,
    }

    impl ViewCheck for ScriptedWork {
        fn check(
            &self,
            view: &str,
            expired: Arc<dyn Fn() -> bool + Send + Sync>,
            stop: Arc<AtomicBool>,
        ) -> Result<Vec<ViewDiagnostic>, ViewCheckError> {
            let view_json: serde_json::Value = serde_json::from_str(view).unwrap();
            let marker = view_json["value"].as_str().unwrap();
            self.seen.lock().unwrap().push(marker.to_owned());
            assert!(!expired(), "a check was started after expiry: {marker}");
            let result = self.real.check(view, expired.clone(), stop);
            let spent = match marker {
                "a" => 600,
                "b-first" => 250,
                "b-second" => {
                    let first = self.second_kind_calls.fetch_add(1, Ordering::Relaxed) == 0;
                    self.ms.fetch_add(149, Ordering::Relaxed);
                    assert!(
                        !expired(),
                        "the deadline is inclusive of the last millisecond"
                    );
                    self.ms.fetch_add(1, Ordering::Relaxed);
                    assert_eq!(
                        expired(),
                        first,
                        "B inherits A's spent time on the first pass only"
                    );
                    0
                }
                _ => 0,
            };
            self.ms.fetch_add(spent, Ordering::Relaxed);
            result
        }
    }

    let dir = ShortTempDir::new();
    let put = |name: &str, kinds: &[(&str, &str)]| {
        let manifest = json!({
            "version": 1, "name": name, "release": "1.0.0",
            "kinds": kinds.iter().map(|(name, _)| name).collect::<Vec<_>>()
        });
        let mut files = vec![("plugin.json".to_owned(), manifest.to_string())];
        files.extend(kinds.iter().map(|(name, marker)| {
            (
                format!("kinds/{name}.json"),
                json!({
                    "version": 1, "title": "View", "record": "combine/issue@1",
                    "view": {"node": "markdown", "value": marker}
                })
                .to_string(),
            )
        }));
        install(name, "1.0.0", &store(dir.path(), &files))
    };
    let a = put("a", &[("list", "a")]);
    let b = put(
        "b",
        &[
            ("first", "b-first"),
            ("second", "b-second"),
            ("third", "b-third"),
        ],
    );
    let c = put("c", &[("list", "c")]);
    let trust_file = |installs: &[&PluginInstall]| {
        installs.iter().fold(TrustFile::empty(), |file, install| {
            file.with_install((*install).clone()).unwrap()
        })
    };
    write_trust(dir.path(), &trust_file(&[&a, &b, &c]));
    let ms = Arc::new(AtomicU64::new(0));
    let check = Arc::new(ScriptedWork {
        ms: ms.clone(),
        second_kind_calls: AtomicUsize::new(0),
        seen: Mutex::default(),
        real: build_view_check(),
    });
    let origin = Instant::now();
    let trust = FsHostTrust::unwatched_with_view_clock(
        dir.path(),
        Arc::new(|_| {}),
        check.clone(),
        Arc::new(move || origin + Duration::from_millis(ms.load(Ordering::Relaxed))),
    );
    let take_calls = || std::mem::take(&mut *check.seen.lock().unwrap());
    let first = trust.current();
    assert_eq!(take_calls(), ["a", "b-first", "b-second"]);
    assert!(first.plugins[0].approved.is_ok());
    assert_eq!(
        first.plugins[1].approved.as_ref().unwrap_err(),
        "the kind b/second: the view check could not finish (time limit)"
    );
    assert_eq!(
        first.plugins[2].approved.as_ref().unwrap_err(),
        "its view check could not finish (scan budget exhausted)"
    );

    trust.reread();
    assert_eq!(take_calls(), ["c", "b-first", "b-second", "b-third"]);
    assert!(trust.current().plugins.iter().all(|p| p.approved.is_ok()));

    // Remove the last attempted identity on a scan that checks nothing. Reintroducing
    // it must not pick up the old cursor and let the new D go ahead of B.
    write_trust(dir.path(), &trust_file(&[&a, &c]));
    trust.reread();
    assert!(take_calls().is_empty());
    let d = put("d", &[("list", "d")]);
    write_trust(dir.path(), &trust_file(&[&a, &b, &c, &d]));
    trust.reread();
    assert_eq!(take_calls(), ["b-first", "b-second", "b-third", "d"]);
    assert!(trust.current().plugins.iter().all(|p| p.approved.is_ok()));
}

#[test]
fn a_rename_over_trust_json_is_read() {
    let dir = ShortTempDir::new();
    let trust = watch_without_events(dir.path());
    assert_eq!(trust.current().state, TrustState::Missing);
    let hash = store(dir.path(), &files("jira", "1.2.0"));
    let rename_over = |file: &TrustFile| {
        let temp = dir.path().join(".trust.json.tmp");
        fs::write(&temp, file.encode()).unwrap();
        fs::rename(&temp, dir.path().join("trust.json")).unwrap();
    };
    let first = TrustFile::empty()
        .with_install(install("jira", "1.2.0", &hash))
        .unwrap();
    rename_over(&first);
    assert!(
        wait_until(CHECKED, || trust.current().state == TrustState::Loaded),
        "the first rename was never read"
    );
    let second = first.with_approval(approval(&"c".repeat(64), Origin::User));
    rename_over(&second);
    assert!(
        wait_until(CHECKED, || trust.current().file.manifests().len() == 1),
        "the rename over trust.json was never read"
    );
    assert!(trust.current().plugins[0].approved.is_ok());
}

#[test]
fn an_edit_in_place_of_the_same_size_is_read() {
    let dir = ShortTempDir::new();
    let (hash, file) = installed(dir.path(), "jira", "1.2.0");
    let before = file.with_approval(approval(&"c".repeat(64), Origin::User));
    let after = file.with_approval(approval(&"d".repeat(64), Origin::User));
    assert_eq!(before.encode().len(), after.encode().len());
    write_trust(dir.path(), &before);
    let trust = watch_without_events(dir.path());
    assert_eq!(trust.current().file.manifests()[0].hash, "c".repeat(64));
    // Each callback records the approval it was told of. The write truncates and then writes,
    // so a check between the two can publish, and call back for, an invalid file first.
    let told = Arc::new(Mutex::new(Vec::<String>::new()));
    let record = told.clone();
    let watched = Arc::downgrade(&trust);
    trust.on_change(Box::new(move || {
        if let Some(trust) = watched.upgrade() {
            let current = trust.current();
            let hash = current.file.manifests().first().map(|m| m.hash.clone());
            record.lock().unwrap().extend(hash);
        }
    }));

    write_trust(dir.path(), &after);
    assert!(
        wait_until(CHECKED, || told.lock().unwrap().contains(&"d".repeat(64))),
        "no callback was told of the edit in place; told {:?}",
        told.lock().unwrap()
    );
    assert_eq!(trust.current().file.manifests()[0].hash, "d".repeat(64));
    assert_eq!(
        trust.current().plugins[0].approved.as_ref().unwrap().hash,
        hash
    );
}

#[test]
fn a_removal_of_trust_json_empties_the_installs() {
    let dir = ShortTempDir::new();
    installed(dir.path(), "jira", "1.2.0");
    let trust = watch_without_events(dir.path());
    assert_eq!(trust.current().state, TrustState::Loaded);
    assert_eq!(trust.current().plugins.len(), 1);

    fs::remove_file(dir.path().join("trust.json")).unwrap();
    assert!(
        wait_until(CHECKED, || trust.current().state == TrustState::Missing),
        "the removal was never read"
    );
    assert!(trust.current().plugins.is_empty());
}

#[test]
fn record_adds_an_approval_under_the_lock_and_rereads() {
    let dir = ShortTempDir::new();
    let (hash, _) = installed(dir.path(), "jira", "1.2.0");
    let (trust, _) = open(dir.path());
    let generation = trust.current().generation;
    trust
        .record(approval(&"a".repeat(64), Origin::Agent))
        .unwrap();
    let snapshot = trust.current();
    assert!(snapshot.generation > generation);
    assert_eq!(snapshot.file.manifests().len(), 1);
    assert_eq!(snapshot.file.plugins()[0].hash, hash, "the install is kept");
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

    let again = trust.current().generation;
    trust
        .record(approval(&"a".repeat(64), Origin::Agent))
        .unwrap();
    assert_eq!(
        trust.current().generation,
        again,
        "a known hash writes nothing"
    );
    trust
        .record(approval(&"b".repeat(64), Origin::Agent))
        .unwrap();
    assert_eq!(trust.current().file.manifests().len(), 2);
    assert!(
        dir.path().join(".trust.json.lock").exists(),
        "the lock is never removed"
    );
}

#[test]
fn record_never_writes_an_invalid_file() {
    let dir = ShortTempDir::new();
    fs::write(dir.path().join("trust.json"), "{ not json").unwrap();
    let (trust, _) = open(dir.path());
    let error = trust
        .record(approval(&"a".repeat(64), Origin::Agent))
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
    assert!(none
        .record(approval(&"a".repeat(64), Origin::Agent))
        .is_err());
}

#[test]
fn log_lines_hold_no_file_text() {
    let dir = ShortTempDir::new();
    let secret_loader = "SECRET-LOADER-TEXT";
    let secret_manifest = "SECRET-MANIFEST-TEXT";
    let secret_pattern = "SECRET-EVENT-REGEX-245";
    let mut files = files("jira", "1.2.0");
    files[1].1 = format!("export default () => '{secret_loader}';");
    let hash = store(dir.path(), &files);
    let file = TrustFile::empty()
        .with_install(install("jira", "1.2.0", &hash))
        .unwrap();
    write_trust(dir.path(), &file);
    let (trust, lines) = open(dir.path());
    let folder = dir.path().join("plugins").join(&hash);
    fs::write(
        folder.join("plugin.json"),
        format!("{{\"x\":\"{secret_manifest}\""),
    )
    .unwrap();
    trust.reread();

    let mut plugin: serde_json::Value = serde_json::from_str(&files[0].1).unwrap();
    plugin["events"] = json!({
        "changed": {
            "description": "Changed",
            "emitters": ["loader"],
            "schema": {"type": "object", "properties": {
                "key": {"type": "string", "pattern": format!("(?={secret_pattern})")}
            }},
        },
    });
    files[0].1 = plugin.to_string();
    let invalid_hash = store(dir.path(), &files);
    let file = file
        .with_install(install("jira", "1.2.0", &invalid_hash))
        .unwrap();
    write_trust(dir.path(), &file);
    trust.reread();
    assert_eq!(trust.current().plugins[0].install.hash, invalid_hash);
    let refusal = reason(&trust);
    assert!(refusal.starts_with("its plugin.json can't be used (events): "));
    assert!(refusal.contains(secret_pattern), "{refusal}");
    assert!(!refusal.contains('\n'), "{refusal}");

    fs::write(dir.path().join("trust.json"), "{\"SECRET-TRUST-TEXT\":1").unwrap();
    trust.reread();
    let lines = lines.lock().unwrap();
    assert!(lines.iter().any(|line| line.contains("is unavailable")));
    assert!(lines.iter().any(|line| line.contains("can't be used")));
    for line in lines.iter() {
        for secret in [
            secret_loader,
            secret_manifest,
            secret_pattern,
            "SECRET-TRUST-TEXT",
        ] {
            assert!(!line.contains(secret), "{line}");
        }
    }
    assert!(lines.iter().any(|line| {
        line == "plugin jira 1.2.0 (host) is unavailable: its plugin.json can't be used (events)"
    }));
}

#[test]
fn record_all_adds_every_approval_in_one_write_or_none() {
    let dir = ShortTempDir::new();
    let (trust, _) = open(dir.path());
    let generation = trust.current().generation;
    let approvals = |letters: &str| -> Vec<ManifestApproval> {
        let hashes = letters.chars().map(|letter| letter.to_string().repeat(64));
        hashes.map(|hash| approval(&hash, Origin::User)).collect()
    };
    trust.record_all(approvals("abc")).unwrap();
    let snapshot = trust.current();
    assert_eq!(snapshot.generation, generation + 1);
    assert_eq!(snapshot.file.manifests().len(), 3);
    let written = fs::read(dir.path().join("trust.json")).unwrap();
    assert_eq!(parse_trust_file(&written).unwrap(), *snapshot.file);

    fs::write(dir.path().join("trust.json"), "{ not json").unwrap();
    assert!(trust.record_all(approvals("de")).is_err());
    assert_eq!(
        fs::read(dir.path().join("trust.json")).unwrap(),
        b"{ not json"
    );
}

#[test]
fn approvals_that_dont_all_fit_are_refused_with_nothing_written() {
    let dir = ShortTempDir::new();
    let (trust, _) = open(dir.path());
    trust
        .record(approval(&"a".repeat(64), Origin::User))
        .unwrap();
    let before = fs::read(dir.path().join("trust.json")).unwrap();
    let held = trust.current();
    let settings: BTreeMap<_, _> = (0..260)
        .map(|i| (format!("a.k{i}"), json!("v".repeat(4_076))))
        .collect();
    let fat = |letter: char| ManifestApproval {
        settings: settings.clone(),
        ..approval(&letter.to_string().repeat(64), Origin::User)
    };
    let refused = trust.record_all("01234567".chars().map(fat).collect());
    assert_eq!(refused, Err(TrustWriteError::Full));
    assert_eq!(fs::read(dir.path().join("trust.json")).unwrap(), before);
    assert_eq!(trust.current().file, held.file);
}

/// The folder an update is installed from isn't in the store, and can hold names an install skips.
#[test]
fn read_copy_loads_a_folder_only_with_the_files_named() {
    let dir = ShortTempDir::new();
    let (trust, _) = open(dir.path());
    let folder = dir.path().join("src");
    let next = files("jira", "1.3.0");
    for (path, text) in &next {
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(path), text).unwrap();
    }
    fs::create_dir(folder.join(".git")).unwrap();
    fs::write(folder.join(".git/config"), "x").unwrap();
    let wanted = install("jira", "1.3.0", &hash_of(&next));
    let copy = trust.read_copy(&folder, &wanted).expect("the same files");
    assert_eq!(copy.install, wanted);
    assert!(copy.approved.is_ok());
    assert!(trust.current().plugins.is_empty(), "nothing is installed");

    let other = install("jira", "1.3.0", &"0".repeat(64));
    assert!(trust.read_copy(&folder, &other).is_none());
    fs::write(folder.join("l.js"), "export default 1;").unwrap();
    assert!(trust.read_copy(&folder, &wanted).is_none());
    assert!(trust.read_copy(&dir.path().join("gone"), &wanted).is_none());
}
