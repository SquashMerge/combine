//! The execution manifest, its canonical text and hash, and the trust lookups.

use std::collections::BTreeMap;

use combined::core::{agent_approval, ExecutionManifest, TrustView};
use combined::model::{ManifestApproval, Origin, Release, Scope, TrustFile};
use serde_json::{json, Value};

type Edit = Box<dyn Fn(&mut ExecutionManifest)>;

fn manifest() -> ExecutionManifest {
    ExecutionManifest {
        space: "/work/p".into(),
        plugin_name: "jira".into(),
        plugin_release: Release {
            major: 1,
            minor: 2,
            patch: 0,
        },
        scope: Scope::Host,
        plugin_hash: "a".repeat(64),
        panel_type: "issue-list".into(),
        capabilities: vec!["jira-search".into()],
        paging: Some(("snapshot".into(), "/ref".into())),
        params: BTreeMap::from([
            ("jql".to_owned(), json!("statusCategory != Done")),
            ("limit".to_owned(), json!(100)),
            ("project".to_owned(), json!("PROJ")),
        ]),
        settings: BTreeMap::from([("jira.project".to_owned(), json!("PROJ"))]),
    }
}

#[test]
fn the_manifest_is_canonical_json_with_a_pinned_hash() {
    let text = format!(
        "{{\"capabilities\":{{\"cli\":[\"jira-search\"]}},\"paging\":{{\"key\":\"/ref\",\"mode\":\"snapshot\"}},\"panel_type\":\"issue-list\",\"params\":{{\"jql\":\"statusCategory != Done\",\"limit\":100,\"project\":\"PROJ\"}},\"plugin\":{{\"hash\":\"{}\",\"name\":\"jira\",\"release\":\"1.2.0\",\"scope\":\"host\"}},\"selection\":null,\"settings\":{{\"jira.project\":\"PROJ\"}},\"space\":\"/work/p\",\"version\":1}}",
        "a".repeat(64)
    );
    assert_eq!(manifest().canonical_json(), text);
    // Pinned: a change to the canonical form changes every approval on every host.
    assert_eq!(
        manifest().manifest_hash(),
        "e68ac72c165a553e11a7aa8b15aa6286b2ceaeb44297a5e5cb3cf41a40de6e98"
    );
    assert_eq!(manifest().manifest_hash(), sha256_hex(text.as_bytes()));
    assert_eq!(manifest().manifest_hash().len(), 64);
    let mut bare = manifest();
    bare.paging = None;
    bare.capabilities.clear();
    bare.params.clear();
    bare.settings.clear();
    assert_eq!(
        bare.canonical_json(),
        format!("{{\"capabilities\":{{\"cli\":[]}},\"paging\":null,\"panel_type\":\"issue-list\",\"params\":{{}},\"plugin\":{{\"hash\":\"{}\",\"name\":\"jira\",\"release\":\"1.2.0\",\"scope\":\"host\"}},\"selection\":null,\"settings\":{{}},\"space\":\"/work/p\",\"version\":1}}", "a".repeat(64))
    );
    // Text that needs escaping is escaped.
    let mut quoted = manifest();
    quoted.space = "/w\"x".into();
    assert!(quoted.canonical_json().contains("\"space\":\"/w\\\"x\""));
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn every_input_changes_the_hash() {
    let base = manifest();
    let edits: Vec<(&str, Edit)> = vec![
        (
            "loader file or another plugin file (the plugin hash)",
            Box::new(|m| m.plugin_hash = "b".repeat(64)),
        ),
        (
            "a capability",
            Box::new(|m| m.capabilities.push("gh".into())),
        ),
        ("release", Box::new(|m| m.plugin_release.patch = 1)),
        (
            "scope",
            Box::new(|m| m.scope = Scope::Project("/work/p".into())),
        ),
        ("plugin name", Box::new(|m| m.plugin_name = "jira2".into())),
        ("panel type", Box::new(|m| m.panel_type = "other".into())),
        (
            "a panel value",
            Box::new(|m| {
                m.params.insert("limit".into(), json!(101));
            }),
        ),
        (
            "a new param",
            Box::new(|m| {
                m.params.insert("extra".into(), json!(true));
            }),
        ),
        (
            "a setting value",
            Box::new(|m| {
                m.settings.insert("jira.project".into(), json!("OTHER"));
            }),
        ),
        ("space", Box::new(|m| m.space = "/work/q".into())),
        (
            "paging mode",
            Box::new(|m| m.paging = Some(("append".into(), "/ref".into()))),
        ),
        (
            "paging key",
            Box::new(|m| m.paging = Some(("snapshot".into(), "/key".into()))),
        ),
        ("no paging", Box::new(|m| m.paging = None)),
    ];
    let mut seen = vec![base.manifest_hash()];
    for (what, edit) in edits {
        let mut changed = base.clone();
        edit(&mut changed);
        let hash = changed.manifest_hash();
        assert!(!seen.contains(&hash), "{what} left the hash as it was");
        seen.push(hash);
    }
}

#[test]
fn title_placement_and_panel_id_dont_change_the_hash() {
    // The manifest has no field for them, so nothing a caller does with them can reach it.
    let text = manifest().canonical_json();
    for outside in ["title", "placement", "panel", "id", "columns", "x_axis"] {
        assert!(!text.contains(&format!("\"{outside}\"")), "{outside}");
    }
    assert_eq!(
        manifest().manifest_hash(),
        manifest().clone().manifest_hash()
    );
}

fn record(hash: &str, origin: Origin, space: &str, key: &str, value: Value) -> ManifestApproval {
    ManifestApproval {
        hash: hash.to_owned(),
        space: space.to_owned(),
        panel: "issues".into(),
        origin,
        at_ms: 1,
        settings: BTreeMap::from([(key.to_owned(), value)]),
    }
}

#[test]
fn approving_one_manifest_trusts_no_other() {
    let approved = manifest();
    let file = TrustFile::empty().with_approval(ManifestApproval {
        settings: approved.settings.clone(),
        ..record(
            &approved.manifest_hash(),
            Origin::User,
            "/work/p",
            "jira.project",
            json!("PROJ"),
        )
    });
    let overlay = BTreeMap::new();
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    assert_eq!(view.approval(&approved.manifest_hash()), Some(Origin::User));
    let mut other = manifest();
    other.params.insert("limit".into(), json!(101));
    assert_eq!(view.approval(&other.manifest_hash()), None);
    other = manifest();
    other.plugin_hash = "b".repeat(64);
    assert_eq!(view.approval(&other.manifest_hash()), None);
    assert_eq!(view.approval("nothing"), None);
}

#[test]
fn approval_lookup_and_approved_values() {
    let m = manifest();
    let file = TrustFile::empty()
        .with_approval(record(
            &"1".repeat(64),
            Origin::Agent,
            "/work/p",
            "jira.project",
            json!("PROJ"),
        ))
        .with_approval(record(
            &"2".repeat(64),
            Origin::User,
            "/other",
            "jira.project",
            json!("PROJ"),
        ));
    let mut overlay = BTreeMap::new();
    overlay.insert(
        "3".repeat(64),
        record(
            &"3".repeat(64),
            Origin::Agent,
            "/work/p",
            "jira.project",
            json!("PROJ"),
        ),
    );
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    // Agent records approve no value; another space's user record approves none here.
    assert!(!view.value_approved("/work/p", "jira.project", &json!("PROJ")));
    assert!(view.value_approved("/other", "jira.project", &json!("PROJ")));
    assert_eq!(view.unapproved_settings(&m), ["jira.project"]);
    assert_eq!(view.approval(&"3".repeat(64)), Some(Origin::Agent));
    assert_eq!(view.approval(&"1".repeat(64)), Some(Origin::Agent));
    assert_eq!(view.approval(&"2".repeat(64)), Some(Origin::User));

    let user = TrustFile::empty().with_approval(record(
        &"4".repeat(64),
        Origin::User,
        "/work/p",
        "jira.project",
        json!("PROJ"),
    ));
    let user_view = TrustView {
        file: &user,
        overlay: &overlay,
    };
    assert!(user_view.value_approved("/work/p", "jira.project", &json!("PROJ")));
    assert!(!user_view.value_approved("/work/p", "jira.project", &json!("OTHER")));
    assert!(!user_view.value_approved("/work/p", "jira.other", &json!("PROJ")));
    assert!(user_view.unapproved_settings(&m).is_empty());
    let mut two = m.clone();
    two.settings.insert("a.b".into(), json!(1));
    two.settings.insert("a.a".into(), json!(2));
    assert_eq!(user_view.unapproved_settings(&two), ["a.a", "a.b"]);
}

#[test]
fn an_agent_approval_needs_the_same_plugin_and_approved_values() {
    let m = manifest();
    let empty = TrustFile::empty();
    let overlay = BTreeMap::new();
    let none = TrustView {
        file: &empty,
        overlay: &overlay,
    };
    // The manifest read a setting value no user approved.
    assert!(agent_approval(&m, "issues", &"a".repeat(64), 5, &none).is_none());
    let mut plain = m.clone();
    plain.settings.clear();
    let made = agent_approval(&plain, "issues", &"a".repeat(64), 5, &none).unwrap();
    assert_eq!(made.origin, Origin::Agent);
    assert_eq!(
        (
            made.hash.as_str(),
            made.space.as_str(),
            made.panel.as_str(),
            made.at_ms
        ),
        (plain.manifest_hash().as_str(), "/work/p", "issues", 5)
    );
    // Another plugin hash than the one the create resolved.
    assert!(agent_approval(&plain, "issues", &"b".repeat(64), 5, &none).is_none());
    // Already approved.
    let file = TrustFile::empty().with_approval(made);
    let view = TrustView {
        file: &file,
        overlay: &overlay,
    };
    assert!(agent_approval(&plain, "issues", &"a".repeat(64), 6, &view).is_none());
    // With the value approved by a user, the agent's create is approved too.
    let user = TrustFile::empty().with_approval(record(
        &"9".repeat(64),
        Origin::User,
        "/work/p",
        "jira.project",
        json!("PROJ"),
    ));
    let view = TrustView {
        file: &user,
        overlay: &overlay,
    };
    let made = agent_approval(&m, "issues", &"a".repeat(64), 7, &view).unwrap();
    assert_eq!(made.settings, m.settings);
}
