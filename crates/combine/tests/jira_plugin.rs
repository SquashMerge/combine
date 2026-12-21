//! The first-party jira plugin in `plugins/jira/` passes the `combine` CLI's own copy of the
//! plugin checks, the ones `combine plugin install` runs: the file walk, the three phases of
//! manifest checks and the plugin hash. tests/jira_plugin.rs in `combined` holds the daemon's
//! side and the loader tests.

use std::fs;
use std::path::PathBuf;

use combine_cli::plugin_manifest::{plugin_hash, Release};
use combine_cli::plugin_store::load_folder;
use combine_cli::trust_file::{PluginInstall, Scope};

#[test]
fn the_cli_checks_accept_the_shipped_plugin_folder() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/jira");
    let mut files: Vec<(String, Vec<u8>)> = fs::read_dir(&dir)
        .expect("plugins/jira exists")
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            (name, fs::read(entry.path()).unwrap())
        })
        .collect();
    files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    assert_eq!(
        files
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        [
            "README.md",
            "issue-detail.js",
            "issue-list.js",
            "plugin.json",
            "sources.json"
        ],
    );
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect();
    let install = PluginInstall {
        scope: Scope::Host,
        name: "jira".to_owned(),
        release: Release::parse("2.1.1").unwrap(),
        hash: plugin_hash(&refs),
        at_ms: 1,
    };
    let stored = load_folder(&dir, &install)
        .unwrap_or_else(|refusal| panic!("{}", refusal.reason(&install)));
    assert_eq!(stored.files, files);
    assert_eq!(stored.manifest.name, "jira");
    assert_eq!(stored.manifest.release, Release::parse("2.1.1").unwrap());
    assert_eq!(
        stored.manifest.capabilities,
        [
            "jira-auth-status",
            "jira-issue-detail",
            "jira-issues",
            "jira-pr-view"
        ]
    );
    let types: Vec<&str> = stored.manifest.panels.keys().map(String::as_str).collect();
    assert_eq!(types, ["issue-detail", "issue-list"]);
    let panel = &stored.manifest.panels["issue-list"];
    assert_eq!(
        panel.kind.as_ref().unwrap().to_string(),
        "combine@1/issue-list"
    );
    assert!(panel.produces.is_none());
    assert!(panel.columns.is_none());
    assert!(panel.paging.is_none());
    assert!(panel.reads.is_none());
    let detail = &stored.manifest.panels["issue-detail"];
    assert_eq!(
        detail.kind.as_ref().unwrap().to_string(),
        "combine@1/issue-detail"
    );
    assert!(detail.reads.is_some());
}
