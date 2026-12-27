//! The first-party github plugin in `plugins/github/` passes the `combine` CLI's own copy of the
//! plugin checks, the ones `combine plugin install` runs: the file walk, the three phases of
//! manifest checks and the plugin hash. tests/github_plugin.rs in `combined` holds the daemon's
//! side and the loader tests.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use combine_cli::approvals::{self, ApprovalsAction, Confirm, ConfirmError};
use combine_cli::plugin_manifest::{plugin_hash, Release};
use combine_cli::plugin_store::load_folder;
use combine_cli::settings::{self, EntryState, Slot};
use combine_cli::trust_file::{PluginInstall, Scope};
use combined::testing::ShortTempDir;
use serde_json::{json, Value};

const DETAIL_SOURCE: &str = "github-issue-detail";
const PR_SOURCES: [&str; 7] = [
    "github-branch-pr",
    "github-file",
    "github-pr-checks",
    "github-pr-detail",
    "github-pr-diff",
    "github-pr-files",
    "github-pr-review",
];
const OLD_README: &str = include_str!("../../combined/tests/fixtures/github-g1/README.md");
const README: &str = include_str!("../../../plugins/github/README.md");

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
    assert_eq!(
        files
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        [
            "README.md",
            "action-runs.js",
            "checks.js",
            "diff.js",
            "issue-detail.js",
            "issues.js",
            "plugin.json",
            "pr-detail.js",
            "pull-requests.js",
            "sources.json",
        ]
    );
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect();
    let install = PluginInstall {
        scope: Scope::Host,
        name: "github".to_owned(),
        release: Release::parse("2.5.0").unwrap(),
        hash: plugin_hash(&refs),
        at_ms: 1,
    };
    let stored = load_folder(&dir, &install)
        .unwrap_or_else(|refusal| panic!("{}", refusal.reason(&install)));
    assert_eq!(stored.files, files);
    assert_eq!(stored.manifest.name, "github");
    assert_eq!(stored.manifest.release, Release::parse("2.5.0").unwrap());
    assert_eq!(
        stored.manifest.capabilities,
        [
            PR_SOURCES[0],
            PR_SOURCES[1],
            DETAIL_SOURCE,
            "github-issues",
            "github-issues-assigned",
            "github-issues-assigned-repo",
            "github-issues-repo",
            "github-issues-unassigned",
            "github-issues-unassigned-repo",
            PR_SOURCES[2],
            PR_SOURCES[3],
            PR_SOURCES[4],
            PR_SOURCES[5],
            PR_SOURCES[6],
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
    assert_eq!(
        types,
        [
            "action-runs",
            "branch-review",
            "checks",
            "diff",
            "issue-detail",
            "issues",
            "pr-detail",
            "pull-requests"
        ]
    );
    for (name, kind) in [
        ("issues", "combine@1/issue-list"),
        ("pull-requests", "combine@1/pr-list"),
        ("issue-detail", "combine@1/issue-detail"),
        ("pr-detail", "combine@1/pr-detail"),
        ("checks", "combine@1/checks"),
        ("diff", "combine@1/diff"),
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
    for (name, title) in [
        ("issue-detail", "Issue detail"),
        ("pr-detail", "Pull request detail"),
        ("checks", "Checks"),
        ("diff", "Diff"),
    ] {
        let panel = &stored.manifest.panels[name];
        assert_eq!(panel.title, title);
        assert_eq!(panel.loader, format!("{name}.js"));
        assert!(panel.params.properties.is_empty() && panel.params.required.is_empty());
    }
}

fn allowlist(readme: &str) -> &str {
    let (_, block) = readme.split_once("```json\n").unwrap();
    block.split_once("```").unwrap().0
}

struct Answer {
    approve: bool,
    shown: Vec<String>,
}

impl Confirm for Answer {
    fn confirm(&mut self, shown: &str) -> Result<bool, ConfirmError> {
        self.shown.push(shown.to_owned());
        Ok(self.approve)
    }
}

#[test]
fn owner_confirmation_approves_only_the_new_github_cli_definition() {
    let old = settings::parse(allowlist(OLD_README)).unwrap();
    let before: BTreeMap<_, _> = old
        .entries()
        .iter()
        .map(|entry| (entry.label.clone(), entry.definition_hash.clone()))
        .collect();
    assert_eq!(before.len(), 14);
    let mut merged: Value = serde_json::from_str(allowlist(README)).unwrap();
    merged["approvals"] = json!(before);
    let bytes = serde_json::to_vec_pretty(&merged).unwrap();
    let current = settings::parse(std::str::from_utf8(&bytes).unwrap()).unwrap();
    assert_eq!(current.entries().len(), 22);
    for entry in old.entries() {
        assert_eq!(current.entry(&entry.label), Some(entry));
        assert_eq!(current.state(entry), EntryState::Approved);
    }
    let entry = current.entry(DETAIL_SOURCE).unwrap();
    assert_eq!(current.state(entry), EntryState::Pending);
    for label in PR_SOURCES {
        assert_eq!(
            current.state(current.entry(label).unwrap()),
            EntryState::Pending
        );
    }

    let dir = ShortTempDir::new();
    let path = dir.path().join("settings.json");
    fs::write(&path, &bytes).unwrap();
    let action = ApprovalsAction::Approve(DETAIL_SOURCE.to_owned());
    let attempt = |approve| {
        let mut answer = Answer {
            approve,
            shown: Vec::new(),
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = approvals::run(&action, &path, &mut answer, &mut out, &mut err);
        let [shown] = answer.shown.as_slice() else {
            panic!("expected one confirmation, got {:?}", answer.shown);
        };
        assert!(shown.starts_with("github-issue-detail: pending\n"));
        assert!(shown
            .contains("/opt/homebrew/bin/gh issue view {number: integer from 1 to 2147483647}"));
        assert!(shown
            .contains("--json number,title,state,assignees,labels,updatedAt,url,body,comments"));
        let Slot::String(pattern) = &entry.slots["repo"] else {
            panic!("expected string repo slot");
        };
        assert!(shown.contains(&format!(
            "--repo {{repo: string matching {}}}",
            approvals::quote_word(pattern.text())
        )));
        assert!(shown.contains("output: json; timeout: 8000 ms; ttl: 0 ms"));
        assert!(shown.contains(&format!("definition hash: {}", entry.definition_hash)));
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    };
    let (code, out, err) = attempt(false);
    assert_eq!(code, 1);
    assert!(out.is_empty());
    assert!(err.contains("settings.json is unchanged"));
    assert_eq!(fs::read(&path).unwrap(), bytes);

    let (code, out, err) = attempt(true);
    assert_eq!(code, 0);
    assert!(err.is_empty());
    assert_eq!(
        out.trim(),
        format!("approved {DETAIL_SOURCE} ({})", entry.definition_hash)
    );
    let after = settings::parse(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(after.entries(), current.entries());
    for entry in after.entries() {
        let expected = if PR_SOURCES.contains(&entry.label.as_str()) {
            EntryState::Pending
        } else {
            EntryState::Approved
        };
        assert_eq!(after.state(entry), expected, "{}", entry.label);
    }
    let mut expected = before;
    expected.insert(DETAIL_SOURCE.to_owned(), entry.definition_hash.clone());
    assert_eq!(after.approvals(), &expected);
}
