//! Independent README and Rust tree-hash checks for the release's actual starter files.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use combine_cli::plugin_manifest::{parse_plugin_manifest, plugin_hash};
use combine_cli::settings::{self, EntryState};
use serde_json::{json, Value};

fn starter(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins")
        .join(name)
}

fn inputs(name: &str) -> (String, Value) {
    let dir = starter(name);
    let readme = fs::read_to_string(dir.join("README.md")).unwrap();
    let sidecar = serde_json::from_slice(&fs::read(dir.join("sources.json")).unwrap()).unwrap();
    (readme, sidecar)
}

fn reference(readme: &str) -> Value {
    let block = readme
        .split_once("```json\n")
        .unwrap()
        .1
        .split_once("```")
        .unwrap()
        .0;
    serde_json::from_str(block).unwrap()
}

fn cli_reference(name: &str, expected: &[&str]) {
    let (readme, sidecar) = inputs(name);
    assert_eq!(readme.matches("```json\n").count(), 1);
    let readme = reference(&readme);
    let mut cli = sidecar["cli"].clone();
    assert_eq!(sidecar["mcp"], json!([]));
    let entries = cli.as_array_mut().unwrap();
    let labels: BTreeSet<_> = entries
        .iter()
        .map(|entry| entry["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, expected.iter().copied().collect());
    assert_eq!(entries.len(), expected.len());
    for entry in entries {
        let example = match entry["program"].as_str().unwrap() {
            "gh" => "/opt/homebrew/bin/gh",
            "acli" => "/opt/homebrew/bin/acli",
            other => panic!("unexpected logical executable {other}"),
        };
        entry["program"] = json!(example);
    }
    let resolved = json!({"version": 1, "cli": cli});
    assert_eq!(
        resolved, readme,
        "the sidecar preserves all README fields and their presence"
    );
    let checked = settings::parse(&resolved.to_string()).unwrap();
    assert_eq!(checked, settings::parse(&readme.to_string()).unwrap());
}

#[test]
fn github_reference_matches() {
    cli_reference(
        "github",
        &[
            "github-issues",
            "github-issues-repo",
            "github-issues-assigned",
            "github-issues-assigned-repo",
            "github-issues-unassigned",
            "github-issues-unassigned-repo",
            "github-prs",
            "github-prs-repo",
            "github-prs-assigned",
            "github-prs-assigned-repo",
            "github-prs-unassigned",
            "github-prs-unassigned-repo",
            "github-runs",
            "github-runs-repo",
            "github-issue-detail",
            "github-pr-detail",
            "github-pr-checks",
            "github-pr-diff",
            "github-pr-files",
            "github-pr-review",
            "github-branch-pr",
            "github-file",
        ],
    );
}

/// Frozen definition hashes of the sources GitHub 2.2.1 shipped, with the README's path to `gh`.
/// People approved exactly these, so an update may add a source but never change one.
const APPROVED_2_2_1: [(&str, &str); 18] = [
    (
        "github-issues",
        "e82c5c7d652be5df9471ac690ed03ab1f7728bba94ada79dbce7b41893b83c2f",
    ),
    (
        "github-issues-repo",
        "1f4a15cdfa03f1fa9bebabe37d3ab9e7598d95facc5bce8ea338b24c940f7400",
    ),
    (
        "github-issues-assigned",
        "57edd067545689653a2b9d24bf81ebf0b3f97804c145c878be292db15caca9b7",
    ),
    (
        "github-issues-assigned-repo",
        "1704c26ed802cafc8f9c213e838c58a78f5ca5701b71838a2027f7769891706d",
    ),
    (
        "github-issues-unassigned",
        "9ae9004ee6a9717c27fe94abdfa730f7d95b28e0162c63c19b77e0f76442b21c",
    ),
    (
        "github-issues-unassigned-repo",
        "c8a5d6814aa6b59a27f15b83b668700dda8706639cbc18aaf435a96c6cc543d9",
    ),
    (
        "github-prs",
        "021a375d6872b01bea2c38dacf277436df9e513cd611704f680c43a91fd994fe",
    ),
    (
        "github-prs-repo",
        "e23bcd0cffbfe0aaf408c95fc6317efb767ef92ee84f85ff8886c54c40e9fced",
    ),
    (
        "github-prs-assigned",
        "5cb343e53ef00e34796dd9315bb8c261b6f64527d49fbb9346f5598799a3fcc6",
    ),
    (
        "github-prs-assigned-repo",
        "5b74b83027445f7bcf184d208ec86c023fc498d17b710ae5c9a9fa3737ca9c9b",
    ),
    (
        "github-prs-unassigned",
        "9797128182165456276b0d18d8a2e52e72bb047904fda84810e188a63ed4e9d3",
    ),
    (
        "github-prs-unassigned-repo",
        "59bf097a1f80b6b4baa98d3b1af23d77d856a7f3cdce445879113f5fe378a9d1",
    ),
    (
        "github-runs",
        "bc5b9a5296b9f5867b5e8e748c0c177bf98568f6d9d983a3ebabd0c0f7fab732",
    ),
    (
        "github-runs-repo",
        "cfdd0257b200dbf8e24ae776f26b97c873aac23cc5204d7829c2023363f0ce4d",
    ),
    (
        "github-issue-detail",
        "4d55ec176ffe44453956617d8e0e7a665a0f5440d0a534b5a045e33d399e77f4",
    ),
    (
        "github-pr-detail",
        "58e9d9e8dbd2603b271e94a5b1330295b71e7b260648ca313030e525dafc00a4",
    ),
    (
        "github-pr-checks",
        "5bf7b8932e3e850b074264c851a8af4185fea79c948e601dc555a9ad4da56308",
    ),
    (
        "github-pr-diff",
        "3a4397e5487e518c9e42088ca8b3ff038914a0422f6813ee0c8c2b7f1b5dd823",
    ),
];

#[test]
fn an_update_adds_one_source() {
    let (readme, _) = inputs("github");
    let mut updated = reference(&readme);
    let approvals: BTreeMap<_, _> = APPROVED_2_2_1.into_iter().collect();
    assert_eq!(approvals.len(), 18);
    updated["approvals"] = json!(approvals);
    let settings = settings::parse(&updated.to_string()).unwrap();
    let state = |wanted| {
        settings
            .entries()
            .iter()
            .filter(|entry| settings.state(entry) == wanted)
            .map(|entry| entry.label.as_str())
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(state(EntryState::Changed), BTreeSet::new());
    assert_eq!(
        state(EntryState::Approved),
        approvals.keys().copied().collect()
    );
    assert_eq!(
        state(EntryState::Pending),
        BTreeSet::from([
            "github-branch-pr",
            "github-file",
            "github-pr-files",
            "github-pr-review",
        ])
    );
}

#[test]
fn jira_reference_matches() {
    cli_reference(
        "jira",
        &[
            "jira-issues",
            "jira-issue-detail",
            "jira-auth-status",
            "jira-pr-view",
        ],
    );
}

#[test]
fn linear_reference_matches() {
    let (readme, sidecar) = inputs("linear");
    let reference = reference(&readme);
    assert_eq!(sidecar["cli"], json!([]));
    let [entry] = sidecar["mcp"].as_array().unwrap().as_slice() else {
        panic!("expected one MCP definition")
    };
    assert_eq!(entry["server"], reference);
    let server = settings::McpServer::parse(&reference.to_string()).unwrap();
    assert_eq!(server.timeout_ms, 8000);
    assert_eq!(server.ttl_ms, 0);
    let from_d2 = include_str!("../../../docs/m4-acceptance.md")
        .lines()
        .find(|line| {
            line.trim_start()
                .starts_with("{\"label\":\"linear\",\"transport\"")
        })
        .unwrap();
    assert_eq!(settings::McpServer::parse(from_d2.trim()).unwrap(), server);
    assert_eq!(
        entry["tools"],
        json!(["get_issue", "list_comments", "list_issues"])
    );
}

#[test]
fn inventory_hashes_the_current_release_trees() {
    let inventory: Value =
        serde_json::from_str(include_str!("../src/plugins/starter_resources.json")).unwrap();
    let mut count = 0;
    for item in inventory["starters"].as_array().unwrap() {
        let name = item["name"].as_str().unwrap();
        let mut files = fs::read_dir(starter(name))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                assert!(entry.file_type().unwrap().is_file());
                (
                    entry.file_name().into_string().unwrap(),
                    fs::read(entry.path()).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        count += files.len();
        assert_eq!(
            item["files"],
            json!(files.iter().map(|(name, _)| name).collect::<Vec<_>>())
        );
        let manifest = parse_plugin_manifest(
            &files
                .iter()
                .find(|(name, _)| name == "plugin.json")
                .unwrap()
                .1,
        )
        .unwrap();
        assert_eq!(item["name"], manifest.name);
        assert_eq!(item["release"], manifest.release.to_string());
        let refs = files
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
            .collect::<Vec<_>>();
        assert_eq!(item["tree_hash"], plugin_hash(&refs));
    }
    assert_eq!(count, 20);
}
