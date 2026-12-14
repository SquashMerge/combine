//! The first-party github plugin in `plugins/github/` passes the `combine` CLI's own copy of the
//! plugin checks, the ones `combine plugin install` runs: the file walk, the three phases of
//! manifest checks and the plugin hash. tests/github_plugin.rs in `combined` holds the daemon's
//! side and the loader tests.

use std::fs;
use std::path::PathBuf;

use combine_cli::plugin_manifest::{plugin_hash, Release};
use combine_cli::plugin_store::load_folder;
use combine_cli::trust_file::{PluginInstall, Scope};

#[test]
fn the_cli_checks_accept_the_shipped_plugin_folder() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/github");
    let mut files: Vec<(String, Vec<u8>)> = fs::read_dir(&dir)
        .expect("plugins/github exists")
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            (name, fs::read(entry.path()).unwrap())
        })
        .collect();
    files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect();
    let install = PluginInstall {
        scope: Scope::Host,
        name: "github".to_owned(),
        release: Release::parse("2.0.0").unwrap(),
        hash: plugin_hash(&refs),
        at_ms: 1,
    };
    let stored = load_folder(&dir, &install)
        .unwrap_or_else(|refusal| panic!("{}", refusal.reason(&install)));
    assert_eq!(stored.files, files);
    assert_eq!(stored.manifest.name, "github");
    assert_eq!(stored.manifest.release, Release::parse("2.0.0").unwrap());
    assert_eq!(
        stored.manifest.capabilities,
        [
            "github-issues",
            "github-issues-assigned",
            "github-issues-assigned-repo",
            "github-issues-repo",
            "github-issues-unassigned",
            "github-issues-unassigned-repo",
            "github-prs",
            "github-prs-assigned",
            "github-prs-assigned-repo",
            "github-prs-repo",
            "github-prs-unassigned",
            "github-prs-unassigned-repo",
            "github-runs",
            "github-runs-repo"
        ]
    );
    let types: Vec<&str> = stored.manifest.panels.keys().map(String::as_str).collect();
    assert_eq!(types, ["action-runs", "issues", "pull-requests"]);
    for (name, kind) in [
        ("issues", "combine@1/issue-list"),
        ("pull-requests", "combine@1/pr-list"),
    ] {
        let panel = &stored.manifest.panels[name];
        assert_eq!(panel.kind.as_ref().unwrap().to_string(), kind);
        assert!(panel.produces.is_none());
        assert!(panel.columns.is_none());
        assert!(panel.paging.is_none());
        assert!(panel.reads.is_none());
    }
    let runs = &stored.manifest.panels["action-runs"];
    assert_eq!(runs.produces.as_deref(), Some("combine/row@1"));
    assert!(runs.kind.is_none());
    assert!(runs.paging.is_none());
}
