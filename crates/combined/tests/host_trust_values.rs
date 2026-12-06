#![cfg(feature = "test-support")]
//! `HostTrust::record_value`: `FsHostTrust` writes a value approval under the file's lock, and
//! `NoHostTrust` and `FixedHostTrust` answer it. `FsHostTrust` also loads a plugin's kind files.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;

use combined::adapters::fs::host_trust::FsHostTrust;
use combined::model::{
    parse_trust_file, plugin_hash, PluginInstall, Release, Scope, TrustFile, ValueApproval,
};
use combined::ports::{HostTrust, NoHostTrust, TrustWriteError};
use combined::testing::{FixedHostTrust, ShortTempDir};
use serde_json::json;

fn approval(key: &str, value: serde_json::Value, at_ms: u64) -> ValueApproval {
    ValueApproval {
        space: "/work/p".to_owned(),
        key: key.to_owned(),
        value,
        at_ms,
    }
}

fn open(dir: &std::path::Path) -> Arc<FsHostTrust> {
    FsHostTrust::unwatched(dir, Arc::new(|_: &str| {}))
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

    let none = FsHostTrust::unwatched(
        PathBuf::from("/nonexistent-combined-trust/inner"),
        Arc::new(|_: &str| {}),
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

/// Writes a plugin `acme` 1.0.0 with the kind `list` holding `kind`, installs it in trust.json
/// and returns the folder holding both.
fn kind_plugin(kind: &str) -> ShortTempDir {
    let dir = ShortTempDir::new();
    let manifest = r#"{"version":1,"name":"acme","release":"1.0.0","kinds":["list"],"panels":{"mine":{"title":"Mine","kind":"acme@1/list","loader":"l.js"}}}"#;
    let files = [
        ("kinds/list.json", kind),
        ("l.js", "export default async () => [];"),
        ("plugin.json", manifest),
    ];
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, text)| (*path, text.as_bytes()))
        .collect();
    let hash = plugin_hash(&refs);
    let folder = dir.path().join("plugins").join(&hash);
    for (path, text) in files {
        let target = folder.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, text).unwrap();
    }
    let install = PluginInstall {
        scope: Scope::Host,
        name: "acme".to_owned(),
        release: Release::parse("1.0.0").unwrap(),
        hash,
        at_ms: 1,
    };
    let file = TrustFile::empty().with_install(install).unwrap();
    fs::write(dir.path().join("trust.json"), file.encode()).unwrap();
    dir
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
