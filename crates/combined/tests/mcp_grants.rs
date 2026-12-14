//! MCP grants as settings publication makes and revokes them (`ports::settings_watch`).

use std::sync::Arc;

use combined::model::{parse_host_settings, HostSettings};
use combined::ports::{McpGrants, McpTool, SettingsSnapshot, SettingsState, SettingsWatch};

fn approved(tools: &[&str]) -> HostSettings {
    let mut file = serde_json::json!({
        "version":1, "mcp":{"servers":[{"label":"host","transport":"http","url":"https://example.test/mcp"}]}
    });
    let bare = parse_host_settings(&file.to_string()).unwrap();
    file["mcp"]["approvals"]["host"] = serde_json::json!({
        "hash":bare.mcp().servers()[0].definition_hash, "tools":tools
    });
    parse_host_settings(&file.to_string()).unwrap()
}

#[tokio::test]
async fn publication_invalidates_only_removed_tools_and_renewal_has_a_new_identity() {
    let mut grants = McpGrants::default();
    let read = McpTool::new("host", "Read").unwrap();
    let other = McpTool::new("host", "Other").unwrap();
    let both = approved(&["Read", "Other"]);
    grants.publish(&both, || {});
    let read_first = grants.get(&read).unwrap();
    let other_first = grants.get(&other).unwrap();
    assert!(read_first.try_admit_start(|| true).unwrap());
    let wait = tokio::spawn({
        let read_first = read_first.clone();
        async move { read_first.revoked().await }
    });
    grants.publish(&approved(&["Other"]), || {});
    tokio::time::timeout(std::time::Duration::from_secs(2), wait)
        .await
        .unwrap()
        .unwrap();
    assert!(!read_first.is_current());
    assert!(read_first
        .try_admit_start(|| panic!("old grant admitted a start"))
        .is_none());
    assert!(grants.get(&read).is_none());
    assert!(other_first.is_current());
    assert_eq!(
        grants.get(&other).unwrap().generation(),
        other_first.generation()
    );
    grants.publish(&both, || {});
    assert_ne!(
        grants.get(&read).unwrap().generation(),
        read_first.generation()
    );
    assert!(!read_first.is_current());
    let read_renewed = grants.get(&read).unwrap();
    assert!(read_renewed.is_current());
    assert!(read_first
        .definition()
        .same_lifetime(read_renewed.definition()));

    grants.publish(&HostSettings::empty(), || {});
    grants.publish(&both, || {});
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        read_renewed.definition().revoked(),
    )
    .await
    .unwrap();
    let next = grants.get(&read).unwrap();
    assert_eq!(
        read_renewed.server().definition_hash,
        next.server().definition_hash
    );
    assert!(!read_renewed.definition().same_lifetime(next.definition()));
    assert!(next.definition().is_current());
}

#[test]
fn snapshot_only_provider_cannot_admit_an_mcp_start() {
    struct SnapshotOnly(SettingsSnapshot);
    impl SettingsWatch for SnapshotOnly {
        fn current(&self) -> SettingsSnapshot {
            self.0.clone()
        }
    }
    let watch = SnapshotOnly(SettingsSnapshot {
        settings: Arc::new(approved(&["Read"])),
        state: SettingsState::Loaded,
        generation: 1,
    });
    assert!(watch
        .mcp_grant(&McpTool::new("host", "Read").unwrap())
        .is_none());
}
