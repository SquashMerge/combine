//! Independent README and Rust tree-hash checks for the release's actual starter files.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use combine_cli::plugin_manifest::{parse_plugin_manifest, plugin_hash};
use combine_cli::settings;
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
        ],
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
