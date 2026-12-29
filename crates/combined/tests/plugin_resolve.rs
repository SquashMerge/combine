//! Resolving a plugin reference, and the descriptor check of a manifest.

use std::collections::BTreeMap;
use std::sync::Arc;

use combined::core::{check_plugin, resolve, Availability, LockInput, ProblemCode};
use combined::model::{
    parse_plugin_lock, parse_plugin_manifest, ApprovedPlugin, ManifestErrorKind, PluginInstall,
    PluginRef, Release, Scope,
};
use combined::ports::LoadedPlugin;
use serde_json::{json, Value};

type Edit = Box<dyn Fn(&mut Value)>;

const SPACE: &str = "/work/p";

fn manifest_json(name: &str, release: &str) -> Value {
    json!({ "version": 1, "name": name, "release": release, "panels": {
        "issue-list": { "title": "Issues", "produces": "combine/issue@1", "loader": "l.js",
            "paging": { "mode": "snapshot", "key": "/ref" } } } })
}

fn loaded(scope: Scope, name: &str, release: &str, hash: char) -> LoadedPlugin {
    let manifest =
        parse_plugin_manifest(manifest_json(name, release).to_string().as_bytes()).unwrap();
    let hash = hash.to_string().repeat(64);
    LoadedPlugin {
        install: PluginInstall {
            scope,
            name: name.to_owned(),
            release: Release::parse(release).unwrap(),
            hash: hash.clone(),
            at_ms: 1,
        },
        approved: Ok(Arc::new(ApprovedPlugin {
            manifest,
            hash,
            loaders: BTreeMap::from([("l.js".to_owned(), Arc::from("export default 1;"))]),
            page_files: BTreeMap::new(),
            kinds: BTreeMap::new(),
        })),
    }
}

fn reference(text: &str) -> PluginRef {
    PluginRef::parse(text).unwrap()
}

fn lock(entries: &[(&str, &str, char)]) -> combined::model::PluginLock {
    let plugins: serde_json::Map<String, Value> = entries
        .iter()
        .map(|(name, release, hash)| {
            (
                (*name).to_owned(),
                json!({ "release": release, "hash": hash.to_string().repeat(64) }),
            )
        })
        .collect();
    parse_plugin_lock(
        json!({ "version": 1, "plugins": plugins })
            .to_string()
            .as_bytes(),
    )
    .unwrap()
}

#[test]
fn project_install_wins_over_host_when_both_satisfy_the_major() {
    let plugins = [
        loaded(Scope::Host, "jira", "1.2.0", 'a'),
        loaded(Scope::Project(SPACE.into()), "jira", "1.3.0", 'b'),
        loaded(Scope::Project("/other".into()), "jira", "1.9.0", 'c'),
    ];
    let resolved = resolve(
        &reference("jira@1/issue-list"),
        SPACE,
        &plugins,
        &LockInput::Missing,
    )
    .unwrap();
    assert_eq!(resolved.install.scope, Scope::Project(SPACE.into()));
    assert_eq!(
        resolved.facts.release,
        Some(Release {
            major: 1,
            minor: 3,
            patch: 0
        })
    );
    assert_eq!(resolved.facts.availability, Some(Availability::Installed));
    assert_eq!(resolved.facts.reference, "jira@1/issue-list");
    assert_eq!(resolved.panel_type.title, "Issues");
    assert_eq!(resolved.panel_type_name, "issue-list");
    // Another space sees only the host's install.
    let other = resolve(
        &reference("jira@1/issue-list"),
        "/else",
        &plugins,
        &LockInput::Missing,
    )
    .unwrap();
    assert_eq!(other.install.scope, Scope::Host);
    // The project install of another major doesn't hide the host's.
    let plugins = [
        loaded(Scope::Host, "jira", "1.2.0", 'a'),
        loaded(Scope::Project(SPACE.into()), "jira", "2.0.0", 'b'),
    ];
    let resolved = resolve(
        &reference("jira@1/issue-list"),
        SPACE,
        &plugins,
        &LockInput::Missing,
    )
    .unwrap();
    assert_eq!(resolved.install.scope, Scope::Host);
    let resolved = resolve(
        &reference("jira@2/issue-list"),
        SPACE,
        &plugins,
        &LockInput::Missing,
    )
    .unwrap();
    assert_eq!(resolved.install.scope, Scope::Project(SPACE.into()));
}

#[test]
fn a_major_mismatch_names_the_installed_releases() {
    let plugins = [
        loaded(Scope::Host, "jira", "1.2.0", 'a'),
        loaded(Scope::Project(SPACE.into()), "jira", "2.0.1", 'b'),
    ];
    let (facts, problem) = *resolve(
        &reference("jira@3/issue-list"),
        SPACE,
        &plugins,
        &LockInput::Missing,
    )
    .unwrap_err();
    assert_eq!(problem.code, ProblemCode::PluginWrongMajor);
    assert_eq!(
        problem.message,
        "jira@3 isn't installed: this host has jira 1.2.0 for this host and 2.0.1 for this project"
    );
    assert_eq!(facts.availability, Some(Availability::WrongMajor));
    let host_only = [loaded(Scope::Host, "jira", "1.2.0", 'a')];
    let (_, problem) = *resolve(
        &reference("jira@2/x"),
        SPACE,
        &host_only,
        &LockInput::Missing,
    )
    .unwrap_err();
    assert_eq!(
        problem.message,
        "jira@2 isn't installed: this host has jira 1.2.0 for this host"
    );
    assert_eq!(problem.code.as_str(), "plugin_wrong_major");
}

#[test]
fn a_missing_plugin_is_missing() {
    let plugins = [
        loaded(Scope::Host, "other", "1.0.0", 'a'),
        loaded(Scope::Project("/elsewhere".into()), "jira", "1.0.0", 'b'),
    ];
    let (facts, problem) = *resolve(
        &reference("jira@1/issue-list"),
        SPACE,
        &plugins,
        &LockInput::Missing,
    )
    .unwrap_err();
    assert_eq!(problem.code.as_str(), "plugin_missing");
    assert_eq!(
        problem.message,
        "the plugin jira isn't installed on this host; the user installs it with combine plugin install"
    );
    assert_eq!(facts.availability, Some(Availability::Missing));
    assert_eq!((facts.scope, facts.release, facts.hash), (None, None, None));
    assert!(problem.param.is_none() && problem.level.is_none() && problem.setting.is_none());
}

#[test]
fn an_unknown_panel_type_is_refused() {
    let plugins = [loaded(Scope::Host, "jira", "1.2.0", 'a')];
    let (facts, problem) = *resolve(
        &reference("jira@1/nope"),
        SPACE,
        &plugins,
        &LockInput::Missing,
    )
    .unwrap_err();
    assert_eq!(problem.code.as_str(), "unknown_panel_type");
    assert_eq!(
        problem.message,
        "jira 1.2.0 (for this host) has no panel type nope"
    );
    assert_eq!(facts.availability, Some(Availability::UnknownPanelType));
    assert_eq!(facts.hash, Some("a".repeat(64)));
}

#[test]
fn an_unavailable_plugin_is_checked_before_the_lockfile_and_the_type() {
    let mut broken = loaded(Scope::Host, "jira", "1.2.0", 'a');
    broken.approved = Err("a file changed".to_owned());
    let pinned = lock(&[("jira", "9.9.9", 'f')]);
    let (facts, problem) = *resolve(
        &reference("jira@1/nope"),
        SPACE,
        &[broken],
        &LockInput::Loaded(&pinned),
    )
    .unwrap_err();
    assert_eq!(problem.code.as_str(), "plugin_unavailable");
    assert_eq!(
        problem.message,
        "jira 1.2.0 (for this host) can't be used: a file changed"
    );
    assert_eq!(facts.availability, Some(Availability::Unavailable));
}

#[test]
fn a_lockfile_mismatch_names_both_releases_and_hashes() {
    let plugins = [loaded(Scope::Project(SPACE.into()), "jira", "1.3.0", 'b')];
    let pinned = lock(&[("jira", "1.2.0", 'a')]);
    // The lockfile is checked before the panel type.
    let (facts, problem) = *resolve(
        &reference("jira@1/nope"),
        SPACE,
        &plugins,
        &LockInput::Loaded(&pinned),
    )
    .unwrap_err();
    assert_eq!(problem.code.as_str(), "lockfile_mismatch");
    assert_eq!(
        problem.message,
        "the project's plugins.lock.json pins jira 1.2.0 with plugin hash aaaaaaaaaaaa\u{2026}, but the installed jira is 1.3.0 with plugin hash bbbbbbbbbbbb\u{2026} (for this project)"
    );
    assert_eq!(facts.availability, Some(Availability::LockfileMismatch));
    // The same release with another hash, and another release with the same hash, both mismatch.
    for (release, hash) in [("1.3.0", 'a'), ("1.2.0", 'b')] {
        let pinned = lock(&[("jira", release, hash)]);
        assert!(resolve(
            &reference("jira@1/issue-list"),
            SPACE,
            &plugins,
            &LockInput::Loaded(&pinned)
        )
        .is_err());
    }
    let pinned = lock(&[("jira", "1.3.0", 'b')]);
    assert!(resolve(
        &reference("jira@1/issue-list"),
        SPACE,
        &plugins,
        &LockInput::Loaded(&pinned)
    )
    .is_ok());
}

#[test]
fn a_lockfile_without_the_plugin_constrains_nothing() {
    let plugins = [loaded(Scope::Host, "jira", "1.2.0", 'a')];
    let pinned = lock(&[("other", "1.0.0", 'f')]);
    assert!(resolve(
        &reference("jira@1/issue-list"),
        SPACE,
        &plugins,
        &LockInput::Loaded(&pinned)
    )
    .is_ok());
    assert!(resolve(
        &reference("jira@1/issue-list"),
        SPACE,
        &plugins,
        &LockInput::Loaded(&lock(&[]))
    )
    .is_ok());
}

#[test]
fn an_unusable_lockfile_makes_plugin_panels_unavailable() {
    let plugins = [loaded(Scope::Host, "jira", "1.2.0", 'a')];
    let input = LockInput::Unusable("plugins.lock.json must be an object whose version is 1");
    for text in ["jira@1/issue-list", "nobody@1/x"] {
        let (facts, problem) = *resolve(&reference(text), SPACE, &plugins, &input).unwrap_err();
        assert_eq!(problem.code.as_str(), "lockfile_unusable");
        assert_eq!(
            problem.message,
            "the plugin lockfile can't be used: plugins.lock.json must be an object whose version is 1"
        );
        assert_eq!(facts.availability, Some(Availability::Unavailable));
    }
}

fn check(edit: impl FnOnce(&mut Value)) -> Result<(), (ManifestErrorKind, String)> {
    let mut value = manifest_json("jira", "1.0.0");
    edit(&mut value["panels"]["issue-list"]);
    let manifest = parse_plugin_manifest(value.to_string().as_bytes()).unwrap();
    check_plugin(&manifest).map_err(|error| (error.kind, error.detail))
}

#[test]
fn check_plugin_refuses_a_bad_descriptor() {
    assert_eq!(check(|_| {}), Ok(()));
    let columns = json!([{ "id": "a", "label": "A", "type": "text" }]);
    assert_eq!(
        check(|p| {
            p["produces"] = json!("combine/row@1");
            p["paging"] = json!({ "mode": "append", "key": "/key" });
            p["columns"] = columns.clone();
        }),
        Ok(())
    );
    let object = |p: &mut Value| {
        p["produces"] = json!("combine/object@1");
        p.as_object_mut().unwrap().remove("paging");
    };
    assert_eq!(check(object), Ok(()));
    let panel = ManifestErrorKind::Panel;
    let cases: Vec<(Edit, String)> = vec![
        (Box::new(|p| { p["produces"] = json!("combine/row@1"); p["paging"] = Value::Null; p.as_object_mut().unwrap().remove("paging"); }),
            "panels.issue-list: combine/row@1 needs columns: 1 to 32 of {id, label, type}".into()),
        (Box::new(|p| { p["produces"] = json!("combine/series@1"); }),
            "panels.issue-list: combine/series@1 needs x_axis: time or category".into()),
        (Box::new(|p| { p["produces"] = json!("combine/series@1"); p["x_axis"] = json!("time"); }),
            "panels.issue-list: combine/log@1 and combine/series@1 take no paging".into()),
        (Box::new(|p| p["produces"] = json!("combine/object@1")),
            "panels.issue-list: combine/object@1 takes no paging".into()),
        (Box::new(|p| p["paging"]["key"] = json!("/key")),
            "panels.issue-list: paging key is /key for combine/row@1 and /ref for combine/issue@1, combine/pull_request@1 and combine/check@1".into()),
        (Box::new(|p| p["columns"] = json!([{ "id": "a", "label": "A", "type": "text" }])),
            "panels.issue-list: columns are only for combine/row@1".into()),
        (Box::new(|p| p["paging"] = json!("snapshot")),
            "panels.issue-list: paging must be an object with a string mode and key".into()),
        (Box::new(|p| p["x_axis"] = json!(1)), "panels.issue-list: x_axis must be a string".into()),
        (Box::new(|p| { p["produces"] = json!("combine/row@1"); p["columns"] = json!([1]); }),
            "panels.issue-list: columns must be a list of objects with a string id, label and type".into()),
        (Box::new(|p| p["produces"] = json!("combine/nope@1")),
            "panels.issue-list.produces must be one of combine/row@1, combine/issue@1, combine/pull_request@1, combine/check@1, combine/log@1, combine/series@1, combine/issue_detail@1, combine/pull_request_detail@1, combine/diff@1, combine/object@1".into()),
        (Box::new(|p| p["min_minor"] = json!(1)),
            "panels.issue-list.min_minor is 1; this daemon ships minor 0 of combine/issue@1".into()),
    ];
    for (edit, detail) in cases {
        let (kind, got) = check(edit).unwrap_err();
        assert_eq!((kind, got.as_str()), (panel, detail.as_str()));
    }
}

#[cfg(feature = "test-support")]
mod event_namespace {
    use super::*;
    use combined::core::{DependentCacheLimits, Scheduler, SchedulerSettings};
    use combined::model::{ContentHash, Millis, SpaceFile, SpaceId, SpaceSettings};
    use combined::ports::{HostTrust, StoreRevision, StoredFile};
    use combined::testing::FixedHostTrust;

    fn install(trust: &FixedHostTrust, scope: Scope, release: &str, name: Option<&str>) -> String {
        let mut manifest = manifest_json("jira", release);
        if let Some(name) = name {
            manifest["events"] = json!({
                name: {"description":"A test event","schema":{"type":"object"},"emitters":["agent"]}
            });
        }
        trust.install(scope, &[("plugin.json", &manifest.to_string())])
    }

    fn lock(release: &str, hash: &str) -> StoredFile {
        let bytes = json!({"version":1, "plugins":{"jira":{"release":release,"hash":hash}}})
            .to_string()
            .into_bytes();
        StoredFile {
            bytes,
            revision: StoreRevision(0),
            hash: ContentHash([0; 32]),
            read_only: false,
        }
    }

    #[test]
    fn a_pin_selects_a_major_before_matching_the_winning_install() {
        let mut scheduler = Scheduler::new_selection_aware(
            SchedulerSettings::production(),
            DependentCacheLimits::default(),
        );
        let space = SpaceId(SPACE.into());
        let project = Scope::Project(SPACE.into());
        let trust = FixedHostTrust::new();
        let host_hash = install(&trust, Scope::Host, "1.1.0", Some("host"));
        let project_hash = install(&trust, project.clone(), "2.0.0", Some("project"));

        scheduler.add_space(&space);
        scheduler.trust_changed(trust.current(), Millis(0), 0);
        assert!(scheduler
            .plugin_events(&space)
            .unwrap()
            .declarations
            .is_empty());
        scheduler.apply_space_file(&space, SpaceFile::Lock, Ok(None), Millis(0), 0);
        let topics = &scheduler.plugin_events(&space).unwrap().declarations;
        assert_eq!(topics.keys().collect::<Vec<_>>(), ["plugin/jira/project"]);
        let install_id = &topics["plugin/jira/project"].install;
        assert_eq!(
            (&install_id.scope, &install_id.hash),
            (&project, &project_hash)
        );

        scheduler.space_file_changed(&space, SpaceFile::Lock);
        scheduler.apply_space_file(
            &space,
            SpaceFile::Lock,
            Ok(Some(lock("1.1.0", &host_hash))),
            Millis(0),
            0,
        );
        let topics = &scheduler.plugin_events(&space).unwrap().declarations;
        assert_eq!(topics.keys().collect::<Vec<_>>(), ["plugin/jira/host"]);
        assert_eq!(topics["plugin/jira/host"].install.scope, Scope::Host);

        // At the same major the project wins first, even when the pin matches the host exactly.
        let project_hash = install(&trust, project.clone(), "1.1.0", Some("project"));
        scheduler.trust_changed(trust.current(), Millis(0), 0);
        assert!(scheduler
            .plugin_events(&space)
            .unwrap()
            .declarations
            .is_empty());
        scheduler.space_file_changed(&space, SpaceFile::Lock);
        scheduler.apply_space_file(
            &space,
            SpaceFile::Lock,
            Ok(Some(lock("1.1.0", &project_hash))),
            Millis(0),
            0,
        );
        assert_eq!(
            scheduler
                .plugin_events(&space)
                .unwrap()
                .declarations
                .keys()
                .collect::<Vec<_>>(),
            ["plugin/jira/project"]
        );

        scheduler.space_file_changed(&space, SpaceFile::Lock);
        scheduler.apply_space_file(&space, SpaceFile::Lock, Ok(None), Millis(0), 0);
        trust.break_plugin(&project_hash, "unavailable");
        scheduler.trust_changed(trust.current(), Millis(0), 0);
        assert!(scheduler
            .plugin_events(&space)
            .unwrap()
            .declarations
            .is_empty());
        install(&trust, project, "1.1.0", None);
        scheduler.trust_changed(trust.current(), Millis(0), 0);
        assert!(scheduler
            .plugin_events(&space)
            .unwrap()
            .declarations
            .is_empty());
    }

    #[test]
    fn equivalent_catalogues_keep_the_digest_but_not_old_install_authority() {
        let mut scheduler = Scheduler::new_selection_aware(
            SchedulerSettings::production(),
            DependentCacheLimits::default(),
        );
        let space = SpaceId(SPACE.into());
        let no_project = SpaceId("unplaced".into());
        let trust = FixedHostTrust::new();
        let hash = install(&trust, Scope::Host, "1.0.0", Some("ready"));
        let topic = "plugin/jira/ready";
        scheduler.add_space(&space);
        scheduler.add_space(&no_project);
        scheduler.apply_space_file(&space, SpaceFile::Lock, Ok(None), Millis(0), 0);
        assert!(scheduler
            .plugin_events(&space)
            .unwrap()
            .declarations
            .is_empty());
        scheduler.trust_changed(trust.current(), Millis(0), 0);
        let accepted = scheduler.plugin_events(&space).unwrap();
        let digest = accepted.digest.unwrap();
        let original = accepted.declarations[topic].clone();
        assert_eq!(original.install.hash, hash);
        assert!(Arc::ptr_eq(
            &original,
            &scheduler.plugin_events(&no_project).unwrap().declarations[topic],
        ));

        // A direct trust refresh sees the new install, but a lock read in flight holds the
        // previous projection in its own space until that read is accepted.
        scheduler.space_file_changed(&space, SpaceFile::Lock);
        let new_hash = install(&trust, Scope::Host, "1.0.1", Some("ready"));
        scheduler.setting_saved(
            &space,
            SpaceSettings::default(),
            ContentHash([0; 32]),
            Some(trust.current()),
            Millis(0),
            0,
        );
        assert!(Arc::ptr_eq(
            &original,
            &scheduler.plugin_events(&space).unwrap().declarations[topic]
        ));
        assert_eq!(
            scheduler.plugin_events(&no_project).unwrap().declarations[topic]
                .install
                .hash,
            new_hash
        );
        scheduler.apply_space_file(&space, SpaceFile::Lock, Ok(None), Millis(0), 0);
        let accepted = scheduler.plugin_events(&space).unwrap();
        assert_eq!(accepted.digest, Some(digest));
        assert_eq!(accepted.declarations[topic].install.hash, new_hash);

        // A defensive compile refusal disables the whole winner, including declarations
        // that would otherwise still compile. A prior valid copy isn't a fallback.
        let snapshot = trust.current();
        let mut broken = (*snapshot.plugins).clone();
        let approved = Arc::make_mut(broken[0].approved.as_mut().unwrap());
        let mut bad = approved.manifest.events[topic].clone();
        bad.schema = json!({"type":"string"});
        approved
            .manifest
            .events
            .insert("plugin/jira/z-bad".to_owned(), bad);
        trust.set((*snapshot.file).clone(), broken);
        scheduler.trust_changed(trust.current(), Millis(0), 0);
        let refused = scheduler.plugin_events(&space).unwrap();
        assert!(refused.declarations.is_empty());
        assert_eq!(refused.digest, None);
    }
}

fn page_manifest(release: &str) -> Value {
    json!({ "version": 1, "name": "board", "release": release, "panels": {
        "week": { "title": "Week", "page": "pages/week", "loader": "l.js" } } })
}

#[test]
fn a_page_type_goes_without_the_checks_of_record_types() {
    let manifest = parse_plugin_manifest(page_manifest("1.0.0").to_string().as_bytes()).unwrap();
    assert_eq!(check_plugin(&manifest), Ok(()));
    // A plugin says it with `page`, never by the type's name.
    let named = json!({ "title": "Week", "produces": "combine/page@1", "loader": "l.js" });
    let mut manifest = page_manifest("1.0.0");
    manifest["panels"]["week"] = named;
    let manifest = parse_plugin_manifest(manifest.to_string().as_bytes()).unwrap();
    let refused = check_plugin(&manifest).unwrap_err().detail;
    assert!(
        refused.starts_with("panels.week.produces must be one of "),
        "{refused}"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn a_page_type_is_not_ready() {
    use combine_protocol::PanelState;
    use combined::core::{
        DependentCacheLimits, PluginPanelEntry, Scheduler, SchedulerEffect, SchedulerSettings,
    };
    use combined::model::{Millis, PluginPanelFile, SpaceFile, SpaceId};
    use combined::ports::HostTrust;
    use combined::testing::FixedHostTrust;

    const NOT_READY: &str =
        "week of board 1.0.0 (for this host) draws its own page, which isn't ready in this Combine";
    let trust = FixedHostTrust::new();
    let hash = trust.install(
        Scope::Host,
        &[
            ("plugin.json", &page_manifest("1.0.0").to_string()),
            ("l.js", "export default () => 1;"),
            ("pages/week/index.html", "<p>week</p>"),
        ],
    );
    let plugins = trust.current().plugins;
    let (facts, problem) = *resolve(
        &reference("board@1/week"),
        SPACE,
        &plugins,
        &LockInput::Missing,
    )
    .unwrap_err();
    assert_eq!(problem.code, ProblemCode::PluginUnavailable);
    assert_eq!(problem.message, NOT_READY);
    // It is installed, so nothing says the plugin is missing.
    assert_eq!(facts.availability, Some(Availability::Installed));
    assert_eq!(facts.hash.as_deref(), Some(hash.as_str()));

    let mut scheduler = Scheduler::new_selection_aware(
        SchedulerSettings::production(),
        DependentCacheLimits::default(),
    );
    let space = SpaceId(SPACE.into());
    scheduler.add_space(&space);
    scheduler.trust_changed(trust.current(), Millis(0), 0);
    for file in [SpaceFile::Lock, SpaceFile::Settings] {
        scheduler.apply_space_file(&space, file, Ok(None), Millis(0), 0);
    }
    let file = PluginPanelFile {
        reference: reference("board@1/week"),
        params: BTreeMap::new(),
    };
    // An agent makes one, and the user places one.
    for refused in [
        scheduler.check_create(&space, &file),
        scheduler.check_place(&space, &file),
    ] {
        let refused = refused.unwrap_err();
        assert_eq!(
            (refused.field, refused.message.as_str()),
            ("plugin", NOT_READY)
        );
    }
    // One found in a repository.
    scheduler.set_panels(
        &space,
        vec![PluginPanelEntry {
            id: "week".to_owned(),
            revision: 1,
            file,
            created_by: None,
        }],
        Millis(0),
        0,
    );
    let status = scheduler.statuses(&space, Millis(0)).remove(0);
    assert_eq!(status.state, PanelState::Failed);
    assert_eq!(status.problem.unwrap().message, NOT_READY);
    assert!(status.trust.is_none() && status.run.is_none());
    let effects = scheduler.drain_effects();
    let runs = effects
        .iter()
        .any(|effect| matches!(effect, SchedulerEffect::Run(_)));
    assert!(!runs, "nothing runs");
}
