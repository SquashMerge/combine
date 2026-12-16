#![cfg(feature = "test-support")]
//! `save_setting` on the client wire: compare before replace on the layout lane, the strict file
//! format, the read-only refusal, the approval of exactly the value written, and the refresh a
//! save gives the panels that read the key. Over the running server with in-memory stores.

mod common;
mod daemon_support;
mod panel_support;
mod picker_support;

use std::time::Instant;

use combine_protocol::{ClientMessage, ErrorCode, SaveSetting, SettingsState, SpacePlugins};
use combined::model::{encode_space_settings, parse_space_settings, Scope};
use panel_support::{watch_panels, PanelServerConfig, ANSWER_WAIT};
use picker_support::{scalar, settings_text, Outside, Picker, JIRA, LOADER, QUIET, SETTINGS};
use serde_json::json;

/// A picker whose first reads have landed and found what `setup` wrote.
fn ready_with(setup: impl FnOnce(&Outside)) -> Picker {
    let mut picker = Picker::start_after(PanelServerConfig::default(), setup);
    picker.watch();
    picker.settled_listing();
    picker
}

fn ready() -> Picker {
    ready_with(|_| {})
}

fn listing_until(picker: &Picker, until: impl Fn(&SpacePlugins) -> bool) -> SpacePlugins {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let listing = picker
            .client
            .space_plugins(left)
            .expect("the listing never matched");
        if until(&listing) {
            return listing;
        }
    }
}

#[test]
fn saves_into_a_missing_file_with_expected_null() {
    let mut picker = ready();
    assert!(picker.settings_bytes().is_none());
    assert!(picker.save("jira.project", json!("PROJ"), None).unwrap());

    let bytes = picker.settings_bytes().expect("settings.json was written");
    let settings = parse_space_settings(&bytes).unwrap();
    assert_eq!(settings.values["jira.project"], json!("PROJ"));
    let listing = listing_until(&picker, |listing| {
        listing.settings.state == SettingsState::Loaded
    });
    assert_eq!(
        listing.settings.values["jira.project"],
        scalar(json!("PROJ"))
    );
}

#[test]
fn a_mismatched_expected_is_setting_conflict_naming_the_key_and_writes_nothing() {
    let outside = settings_text(json!({"jira.project": "A"}));
    let mut picker = ready_with(|picker| picker.write(SETTINGS, &outside));
    for expected in [Some(json!("B")), None] {
        let error = picker
            .save("jira.project", json!("C"), expected)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::SettingConflict);
        assert_eq!(
            error.message,
            "the setting jira.project changed since it was shown, so it wasn't saved"
        );
    }
    assert_eq!(picker.settings_bytes().unwrap(), outside.as_bytes());
    assert!(picker.trust.recorded_values().is_empty());
}

#[test]
fn keeps_unknown_keys_and_writes_the_strict_format() {
    let outside = r#"{ "version": 1,   "settings": {"other.x": 1.0, "jira.project": "A"} }"#;
    let mut picker = ready_with(|picker| picker.write(SETTINGS, outside));
    assert!(picker
        .save("jira.project", json!("B"), Some(json!("A")))
        .unwrap());

    let bytes = picker.settings_bytes().unwrap();
    let settings = parse_space_settings(&bytes).unwrap();
    assert_eq!(settings.values["other.x"], json!(1.0));
    assert_eq!(settings.values["jira.project"], json!("B"));
    assert_eq!(bytes, encode_space_settings(&settings).into_bytes());
    assert!(bytes.ends_with(b"\n"));

    // A save of what the file already holds writes nothing more and is still approved.
    let writes = picker.rig.store.write_count(&picker.space, SETTINGS);
    assert!(picker
        .save("jira.project", json!("B"), Some(json!("B")))
        .unwrap());
    assert_eq!(
        picker.rig.store.write_count(&picker.space, SETTINGS),
        writes
    );
    assert_eq!(picker.trust.recorded_values().len(), 2);
}

#[test]
fn an_unusable_file_is_refused_and_never_overwritten() {
    let mut picker = ready_with(|picker| picker.write(SETTINGS, "not json"));
    let error = picker.save("jira.project", json!("A"), None).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(
        error
            .message
            .starts_with("the space settings can't be used, so jira.project wasn't saved: "),
        "{}",
        error.message
    );
    assert_eq!(picker.settings_bytes().unwrap(), b"not json");
    assert!(picker.trust.recorded_values().is_empty());
}

#[test]
fn refuses_a_bad_key_a_bad_value_and_a_space_not_watched_on_arrival() {
    let mut picker = ready();
    let error = picker.save("Jira.Project", json!("A"), None).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    let error = picker.save("combine.x", json!("A"), None).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    let error = picker
        .save("jira.long", json!("x".repeat(4_097)), None)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);

    let mut other = picker.rig.client();
    other.send(&ClientMessage::SaveSetting(SaveSetting {
        request: combine_protocol::RequestId(9),
        space: picker.space.0.clone(),
        key: "jira.project".to_owned(),
        value: scalar(json!("A")),
        expected: None,
    }));
    let error = loop {
        if let combine_protocol::DaemonMessage::Error(error) = other.recv() {
            break error;
        }
    };
    assert_eq!(error.message, "the connection isn't watching that space");
    assert!(picker.settings_bytes().is_none());
}

#[test]
fn a_save_whose_connection_closes_still_lands() {
    let picker = ready();
    let space = picker.space.0.clone();
    let mut leaver = picker.rig.client();
    watch_panels(&mut leaver, &picker.space, 3);
    leaver.send(&ClientMessage::SaveSetting(SaveSetting {
        request: combine_protocol::RequestId(1),
        space,
        key: "jira.project".to_owned(),
        value: scalar(json!("GONE")),
        expected: None,
    }));
    drop(leaver);

    listing_until(&picker, |listing| {
        listing.settings.values.get("jira.project") == Some(&scalar(json!("GONE")))
    });
    assert_eq!(picker.trust.recorded_values().len(), 1);
}

#[test]
fn a_read_only_project_is_read_only_naming_key_and_reason_and_no_fallback_is_written() {
    let mut picker = ready();
    picker.rig.store.set_read_only(&picker.space, true);
    let error = picker.save("jira.project", json!("A"), None).unwrap_err();
    assert_eq!(error.code, ErrorCode::ReadOnly);
    assert!(
        error
            .message
            .starts_with("Combine can't write the project's files, so jira.project wasn't saved: "),
        "{}",
        error.message
    );
    assert!(picker
        .rig
        .store
        .fallback_bytes(&picker.space, SETTINGS)
        .is_none());
    assert!(picker.settings_bytes().is_none());
    assert!(picker.trust.recorded_values().is_empty());
}

#[test]
fn the_save_approves_only_the_written_value() {
    let mut picker = ready();
    assert!(picker.save("jira.project", json!("PROJ"), None).unwrap());
    let values = picker.trust.recorded_values();
    assert_eq!(values.len(), 1);
    assert_eq!(
        (values[0].space.as_str(), values[0].key.as_str()),
        (picker.space.0.as_str(), "jira.project")
    );
    assert_eq!(values[0].value, json!("PROJ"));
    assert!(picker.trust.recorded().is_empty());

    picker.trust.fail_records(true);
    assert!(!picker.save("jira.board", json!("B"), None).unwrap());
    assert_eq!(picker.trust.recorded_values().len(), 1);
    let bytes = picker.settings_bytes().unwrap();
    assert_eq!(
        parse_space_settings(&bytes).unwrap().values["jira.board"],
        json!("B")
    );
}

/// A two-key panel approved with its settings `A` and `B`, run once.
fn approved_pair() -> Picker {
    let mut picker = ready_with(|picker| {
        picker.write(
            SETTINGS,
            &settings_text(json!({"jira.project": "A", "jira.board": "B"})),
        );
        picker.panel("p", "jira@1/pair");
    });
    picker.approve_directly("p");
    assert!(picker.engine.wait_for_runs(1));
    picker.finish(0);
    picker
}

#[test]
fn a_pending_outside_value_stays_unapproved() {
    let mut picker = approved_pair();
    picker.write(
        SETTINGS,
        &settings_text(json!({"jira.project": "OUT", "jira.board": "B"})),
    );
    picker.manifest_until("p", |manifest| !manifest.unapproved_settings.is_empty());

    assert!(picker
        .save("jira.board", json!("B2"), Some(json!("B")))
        .unwrap());
    let manifest = picker.manifest_until("p", |manifest| {
        manifest
            .params
            .iter()
            .any(|param| param.value == json!("B2"))
    });
    assert_eq!(manifest.unapproved_settings, ["jira.project"]);
    assert!(!manifest.approved);
    std::thread::sleep(QUIET);
    assert_eq!(picker.engine.runs(), 1);
}

#[test]
fn a_pending_plugin_update_is_not_approved_by_a_save() {
    let mut picker = ready_with(|picker| {
        picker.write(SETTINGS, &settings_text(json!({"jira.project": "A"})));
        picker.panel("p", "jira@1/proj");
    });
    picker.approve_directly("p");
    assert!(picker.engine.wait_for_runs(1));
    picker.finish(0);

    let updated = JIRA.replace("1.2.0", "1.3.0");
    picker
        .trust
        .install(Scope::Host, &[("plugin.json", &updated), ("l.js", LOADER)]);
    assert!(picker
        .save("jira.project", json!("B"), Some(json!("A")))
        .unwrap());
    let manifest = picker.manifest_until("p", |manifest| {
        manifest
            .params
            .iter()
            .any(|param| param.value == json!("B"))
    });
    assert!(!manifest.approved);
    std::thread::sleep(QUIET);
    assert_eq!(picker.engine.runs(), 1);
}

/// A panel of `plugin` approved with project `A`, run once and finished.
fn approved_project_panel(plugin: &str) -> Picker {
    let mut picker = ready_with(|picker| {
        picker.write(SETTINGS, &settings_text(json!({"jira.project": "A"})));
        picker.panel("p", plugin);
    });
    picker.approve_directly("p");
    assert!(picker.engine.wait_for_runs(1));
    picker.finish(0);
    picker
}

#[test]
fn a_save_refreshes_a_manual_panel_at_once() {
    let mut picker = approved_project_panel("jira@1/proj");
    assert!(picker
        .save("jira.project", json!("B"), Some(json!("A")))
        .unwrap());
    assert!(picker.engine.wait_for_runs(2));
    assert!(picker.wait_manifest("p").approved);
}

#[test]
fn a_save_refreshes_an_interval_panel_before_its_interval() {
    let mut picker = approved_project_panel("jira@1/tick");
    assert!(picker
        .save("jira.project", json!("B"), Some(json!("A")))
        .unwrap());
    assert!(picker.engine.wait_for_runs(2));
}

#[test]
fn the_echo_of_the_daemons_own_write_starts_no_second_run() {
    let mut picker = approved_project_panel("jira@1/proj");
    assert!(picker
        .save("jira.project", json!("B"), Some(json!("A")))
        .unwrap());
    assert!(picker.engine.wait_for_runs(2));
    picker.finish(1);
    std::thread::sleep(QUIET);
    assert_eq!(picker.engine.runs(), 2);
}

#[test]
fn a_save_that_changes_the_keys_a_panel_reads_leaves_it_untrusted() {
    let mut picker = ready_with(|picker| picker.panel("p", "jira@1/limited"));
    picker.approve_directly("p");
    assert!(picker.engine.wait_for_runs(1));
    picker.finish(0);

    assert!(picker.save("jira.limit", json!(7), None).unwrap());
    let manifest = picker.manifest_until("p", |manifest| {
        manifest.params.iter().any(|param| param.value == json!(7))
    });
    assert!(!manifest.approved);
    std::thread::sleep(QUIET);
    assert_eq!(picker.engine.runs(), 1);
}
