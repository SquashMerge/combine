#![cfg(feature = "test-support")]
//! The scheduler and saving space settings: the stricter create check, the plugin listing, and
//! the refresh a save causes. Every test drives `Scheduler` with explicit times.

use std::collections::BTreeMap;
use std::sync::Arc;

use combine_protocol::PanelState;
use combined::core::{
    creation_approval, CreateRefusal, ExecutionManifest, ListedAvailability, PluginPanelEntry,
    PluginPanelStatus, RunOrder, Scheduler, SchedulerEffect, SchedulerLimits, SchedulerSettings,
    SchedulerTiming, SettingsView, TrustView, QUEUE_MAX, RESULTS_MAX_BYTES,
    VALUE_DERIVE_CANDIDATES_MAX,
};
use combined::model::{
    ContentHash, Millis, Origin, PluginPanelFile, PluginRef, Release, Scope, SpaceFile, SpaceId,
    SpaceSettings, TrustFile, ValueApproval,
};
use combined::ports::{HostTrust, StoreError, StoreRevision, StoredFile};
use combined::testing::FixedHostTrust;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const PLUGIN: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
"capabilities":{"cli":["jira-search"]},
"panels":{
 "list":{"title":"List","produces":"combine/issue@1","loader":"l.js","paging":{"mode":"snapshot","key":"/ref"}},
 "proj":{"title":"Proj","produces":"combine/issue@1","loader":"l.js","paging":{"mode":"snapshot","key":"/ref"},
  "params":{"type":"object","additionalProperties":false,"required":["project"],"properties":{
    "project":{"type":"string","pattern":"^[A-Z0-9]+$","x-combine-setting":"jira.project"},
    "limit":{"type":"integer","minimum":1,"maximum":500,"default":100}}}},
 "tick":{"title":"Tick","produces":"combine/issue@1","loader":"l.js","refresh":{"interval_secs":30},"paging":{"mode":"snapshot","key":"/ref"},
  "params":{"type":"object","additionalProperties":false,"required":["project"],"properties":{
    "project":{"type":"string","x-combine-setting":"jira.project"}}}}}}"#;

const LOADER: &str = "export default function load(ctx) { return ctx.params; }";

type Params<'a> = &'a [(&'a str, Value)];

const NONE: Params<'static> = &[];

fn settings(limits: (usize, usize)) -> SchedulerSettings {
    SchedulerSettings {
        limits: SchedulerLimits {
            host_permits: limits.0,
            space_permits: limits.1,
            queue_max: QUEUE_MAX,
            results_max_bytes: RESULTS_MAX_BYTES,
        },
        timing: SchedulerTiming {
            busy_retry_ms: 1_000,
        },
    }
}

fn space(path: &str) -> SpaceId {
    SpaceId(path.to_owned())
}

fn hash_of(text: &str) -> ContentHash {
    ContentHash(Sha256::digest(text.as_bytes()).into())
}

fn stored(text: &str) -> Result<Option<StoredFile>, StoreError> {
    Ok(Some(StoredFile {
        bytes: text.as_bytes().to_vec(),
        revision: StoreRevision(1),
        hash: hash_of(text),
        read_only: false,
    }))
}

fn settings_text(project: &str) -> String {
    json!({ "version": 1, "settings": {"jira.project": project} }).to_string()
}

fn file_of(reference: &str, params: &[(&str, Value)]) -> PluginPanelFile {
    PluginPanelFile {
        reference: PluginRef::parse(reference).unwrap(),
        params: params
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect::<BTreeMap<_, _>>(),
    }
}

struct Rig {
    sched: Scheduler,
    trust: FixedHostTrust,
    plugin_hash: String,
    now: u64,
    wall: u64,
    revision: u64,
    spaces: Vec<SpaceId>,
    runs: Vec<RunOrder>,
    other: Vec<SchedulerEffect>,
}

impl Rig {
    fn new(limits: (usize, usize)) -> Rig {
        let trust = FixedHostTrust::new();
        let plugin_hash = trust.install(Scope::Host, &[("plugin.json", PLUGIN), ("l.js", LOADER)]);
        let mut rig = Rig {
            sched: Scheduler::new(settings(limits)),
            trust,
            plugin_hash,
            now: 1_000,
            wall: 5_000_000,
            revision: 0,
            spaces: Vec::new(),
            runs: Vec::new(),
            other: Vec::new(),
        };
        rig.sync_trust();
        rig
    }

    fn sync_trust(&mut self) {
        self.sched
            .trust_changed(self.trust.current(), Millis(self.now), self.wall);
        self.step();
    }

    fn step(&mut self) {
        for effect in self.sched.drain_effects() {
            match effect {
                SchedulerEffect::Run(order) => self.runs.push(order),
                other => self.other.push(other),
            }
        }
        self.sched.queue_consistency().unwrap();
    }

    fn open(&mut self, path: &str, settings: Option<&str>, lock: Option<&str>) -> SpaceId {
        let id = space(path);
        self.spaces.push(id.clone());
        self.sched.add_space(&id);
        self.read(&id, SpaceFile::Settings, settings);
        self.read(&id, SpaceFile::Lock, lock);
        id
    }

    fn read(&mut self, id: &SpaceId, file: SpaceFile, text: Option<&str>) {
        self.sched.apply_space_file(
            id,
            file,
            text.map_or(Ok(None), stored),
            Millis(self.now),
            self.wall,
        );
        self.step();
    }

    fn panels(&mut self, id: &SpaceId, list: &[(&str, &str, Params<'_>)]) {
        self.revision += 1;
        let entries = list
            .iter()
            .map(|(panel, reference, params)| PluginPanelEntry {
                id: (*panel).to_owned(),
                revision: self.revision,
                file: file_of(reference, params),
                created_by: None,
            })
            .collect();
        self.sched
            .set_panels(id, entries, Millis(self.now), self.wall);
        self.step();
    }

    fn status(&self, id: &SpaceId, panel: &str) -> PluginPanelStatus {
        self.sched
            .statuses(id, Millis(self.now))
            .into_iter()
            .find(|status| status.panel == panel)
            .unwrap_or_else(|| panic!("no panel {panel}"))
    }

    /// Approves every unapproved manifest as a user would, with the setting values it read.
    fn approve_all(&mut self) {
        for id in self.spaces.clone() {
            for status in self.sched.statuses(&id, Millis(self.now)) {
                let Some(trust) = &status.trust else { continue };
                if trust.approved {
                    continue;
                }
                let read = status
                    .params
                    .iter()
                    .flatten()
                    .filter_map(|param| Some((param.setting.clone()?, param.value.clone())))
                    .collect();
                self.trust
                    .approve(&trust.manifest_hash, &id.0, &status.panel, read);
            }
        }
        self.sync_trust();
    }

    /// What the daemon does when a save lands: the value approval, then the scheduler.
    fn save(&mut self, id: &SpaceId, project: &str, approve: bool) -> ContentHash {
        let text = settings_text(project);
        let hash = hash_of(&text);
        let parsed = combined::model::parse_space_settings(text.as_bytes()).unwrap();
        let snapshot = approve.then(|| {
            self.trust
                .record_value(ValueApproval {
                    space: id.0.clone(),
                    key: "jira.project".to_owned(),
                    value: json!(project),
                    at_ms: self.wall,
                })
                .unwrap();
            self.trust.current()
        });
        self.sched
            .setting_saved(id, parsed, hash, snapshot, Millis(self.now), self.wall);
        self.step();
        hash
    }

    fn take_runs(&mut self) -> Vec<RunOrder> {
        std::mem::take(&mut self.runs)
    }

    fn finish(&mut self, order: &RunOrder) {
        use combined::core::{RunOutcome, ScheduledResult};
        let result = ScheduledResult {
            finished_unix_ms: self.wall,
            outcome: RunOutcome::Ok,
            code: None,
            message: None,
            records: Some(1),
            errors: Some(0),
            as_of_unix_ms: Some(self.wall),
            text: Some(Arc::from("[]")),
        };
        self.sched.apply_run(order.ticket, result, Millis(self.now));
        self.step();
    }
}

fn refusal(field: &'static str, message: &str) -> CreateRefusal {
    CreateRefusal {
        field,
        message: message.to_owned(),
    }
}

#[test]
fn check_place_refuses_a_space_whose_files_are_unread() {
    let mut rig = Rig::new((8, 3));
    let still = refusal(
        "plugin",
        "the space's settings and plugin lockfile are still being read; try again",
    );
    let unknown = space("/work/a");
    let file = file_of("jira@1/list", NONE);
    assert_eq!(rig.sched.check_place(&unknown, &file), Err(still.clone()));
    rig.sched.add_space(&unknown);
    assert_eq!(rig.sched.check_place(&unknown, &file), Err(still.clone()));
    rig.read(&unknown, SpaceFile::Settings, None);
    assert_eq!(rig.sched.check_place(&unknown, &file), Err(still));
    rig.read(&unknown, SpaceFile::Lock, None);
    assert_eq!(rig.sched.check_place(&unknown, &file), Ok(rig.plugin_hash));
}

#[test]
fn check_place_refuses_an_unresolved_required_param_naming_it() {
    let mut rig = Rig::new((8, 3));
    let a = rig.open("/work/a", None, None);
    assert_eq!(
        rig.sched.check_place(&a, &file_of("jira@1/proj", NONE)),
        Err(refusal(
            "params",
            "params.project is required and neither the panel, a space setting nor a default gives it"
        ))
    );
}

#[test]
fn check_place_resolves_from_the_panel_then_a_setting_then_the_default() {
    let mut rig = Rig::new((8, 3));
    let from_setting = rig.open("/work/a", Some(&settings_text("PROJ")), None);
    let hash = rig.plugin_hash.clone();
    assert_eq!(
        rig.sched
            .check_place(&from_setting, &file_of("jira@1/proj", NONE)),
        Ok(hash.clone())
    );
    let bare = rig.open("/work/b", None, None);
    assert_eq!(
        rig.sched.check_place(
            &bare,
            &file_of("jira@1/proj", &[("project", json!("MINE"))])
        ),
        Ok(hash.clone())
    );
    // `limit` has a default, so a panel that gives only the required parameter places.
    assert_eq!(
        rig.sched
            .check_place(&bare, &file_of("jira@1/proj", &[("project", json!("X"))])),
        Ok(hash)
    );
}

#[test]
fn check_place_refuses_a_value_failing_the_schema_and_an_undeclared_one() {
    let mut rig = Rig::new((8, 3));
    let a = rig.open("/work/a", Some(&settings_text("PROJ")), None);
    let bad = rig.sched.check_place(
        &a,
        &file_of("jira@1/proj", &[("project", json!("lower case"))]),
    );
    let bad = bad.unwrap_err();
    assert_eq!(bad.field, "params");
    assert!(
        bad.message.starts_with("params.project "),
        "{}",
        bad.message
    );
    assert!(bad.message.ends_with("(from the panel)"), "{}", bad.message);
    let undeclared = rig
        .sched
        .check_place(&a, &file_of("jira@1/list", &[("nope", json!(1))]));
    assert_eq!(
        undeclared,
        Err(refusal(
            "params",
            "params has a value the panel type doesn't declare"
        ))
    );
    // A setting value the schema refuses is named as coming from the setting.
    let b = rig.open("/work/b", Some(&settings_text("lower")), None);
    let from_setting = rig
        .sched
        .check_place(&b, &file_of("jira@1/proj", NONE))
        .unwrap_err();
    assert!(
        from_setting
            .message
            .ends_with("(from the space setting jira.project)"),
        "{}",
        from_setting.message
    );
    // An unusable settings file stops it too.
    let c = rig.open("/work/c", Some("{"), None);
    let unusable = rig
        .sched
        .check_place(&c, &file_of("jira@1/proj", NONE))
        .unwrap_err();
    assert_eq!(unusable.field, "params");
    assert!(
        unusable
            .message
            .starts_with("the space settings can't be used: "),
        "{}",
        unusable.message
    );
}

#[test]
fn check_place_refuses_a_missing_plugin_a_lockfile_mismatch_and_an_unavailable_plugin() {
    let mut rig = Rig::new((8, 3));
    let a = rig.open("/work/a", None, None);
    let missing = rig
        .sched
        .check_place(&a, &file_of("nope@1/list", NONE))
        .unwrap_err();
    assert_eq!(missing.field, "plugin");
    assert!(missing.message.contains("isn't installed"));
    let no_type = rig
        .sched
        .check_place(&a, &file_of("jira@1/zzz", NONE))
        .unwrap_err();
    assert_eq!(no_type.field, "plugin");
    assert!(no_type.message.ends_with("has no panel type zzz"));

    let pinned =
        json!({"version": 1, "plugins": {"jira": {"release": "1.2.0", "hash": "b".repeat(64)}}})
            .to_string();
    let b = rig.open("/work/b", None, Some(&pinned));
    let mismatch = rig
        .sched
        .check_place(&b, &file_of("jira@1/list", NONE))
        .unwrap_err();
    assert_eq!(mismatch.field, "plugin");
    assert!(
        mismatch
            .message
            .starts_with("the project's plugins.lock.json pins jira 1.2.0"),
        "{}",
        mismatch.message
    );

    let c = rig.open("/work/c", None, Some("{"));
    let unusable = rig
        .sched
        .check_place(&c, &file_of("jira@1/list", NONE))
        .unwrap_err();
    assert!(
        unusable
            .message
            .starts_with("the plugin lockfile can't be used: "),
        "{}",
        unusable.message
    );

    // `check_create` lets an unavailable plugin through; a place refuses it.
    let hash = rig.plugin_hash.clone();
    rig.trust.break_plugin(&hash, "a file changed");
    rig.sync_trust();
    let d = rig.open("/work/d", None, None);
    let broken = rig
        .sched
        .check_place(&d, &file_of("jira@1/list", NONE))
        .unwrap_err();
    assert_eq!(
        broken,
        refusal(
            "plugin",
            "jira 1.2.0 (for this host) can't be used: a file changed"
        )
    );
    assert!(rig
        .sched
        .check_create(&d, &file_of("jira@1/list", NONE))
        .is_ok());
}

#[test]
fn check_place_uses_the_files_as_last_read_while_a_newer_read_is_in_flight() {
    let mut rig = Rig::new((8, 3));
    let a = rig.open("/work/a", Some(&settings_text("PROJ")), None);
    let file = file_of("jira@1/proj", NONE);
    assert!(rig.sched.check_place(&a, &file).is_ok());
    rig.sched.space_file_changed(&a, SpaceFile::Settings);
    rig.step();
    assert!(rig.sched.check_place(&a, &file).is_ok());
    rig.read(&a, SpaceFile::Settings, None);
    assert_eq!(
        rig.sched.check_place(&a, &file).unwrap_err().field,
        "params"
    );
}

#[test]
fn the_listing_is_loading_until_both_files_have_been_read() {
    let mut rig = Rig::new((8, 3));
    let a = space("/work/a");
    assert_eq!(rig.sched.plugin_listing(&a).settings, SettingsView::Loading);
    rig.sched.add_space(&a);
    assert_eq!(rig.sched.plugin_listing(&a).settings, SettingsView::Loading);
    rig.read(&a, SpaceFile::Settings, Some(&settings_text("PROJ")));
    assert_eq!(
        rig.sched.plugin_listing(&a).settings,
        SettingsView::Loading,
        "the lockfile hasn't been read"
    );
    rig.read(&a, SpaceFile::Lock, None);
    assert_eq!(
        rig.sched.plugin_listing(&a).settings,
        SettingsView::Loaded(BTreeMap::from([("jira.project".to_owned(), json!("PROJ"))]))
    );
    // The other order: the lockfile first.
    let b = space("/work/b");
    rig.sched.add_space(&b);
    rig.read(&b, SpaceFile::Lock, None);
    assert_eq!(rig.sched.plugin_listing(&b).settings, SettingsView::Loading);
    rig.read(&b, SpaceFile::Settings, None);
    assert_eq!(rig.sched.plugin_listing(&b).settings, SettingsView::Missing);
    let c = rig.open("/work/c", Some("{"), None);
    assert!(matches!(
        rig.sched.plugin_listing(&c).settings,
        SettingsView::Unusable(_)
    ));
}

#[test]
fn the_listing_shows_the_plugins_against_the_lockfile_as_last_read() {
    let mut rig = Rig::new((8, 3));
    let a = rig.open("/work/a", None, None);
    let listing = rig.sched.plugin_listing(&a);
    assert_eq!(listing.plugins.len(), 1);
    assert_eq!(
        listing.plugins[0].availability,
        ListedAvailability::Available
    );
    assert_eq!(listing.plugins[0].types.len(), 3);
    rig.read(&a, SpaceFile::Lock, Some("{"));
    let listing = rig.sched.plugin_listing(&a);
    assert_eq!(
        listing.plugins[0].availability,
        ListedAvailability::LockfileUnusable
    );
    // A space that isn't tracked lists the host's plugins against no lockfile.
    let unknown = rig.sched.plugin_listing(&space("/work/z"));
    assert_eq!(unknown.settings, SettingsView::Loading);
    assert_eq!(
        unknown.plugins[0].availability,
        ListedAvailability::Available
    );
}

#[test]
fn listing_changes_are_taken_once_for_each_input_that_changes() {
    let mut rig = Rig::new((8, 3));
    rig.sched.take_listing_changes();
    let a = rig.open("/work/a", None, None);
    let b = rig.open("/work/b", None, None);
    assert_eq!(rig.sched.take_listing_changes(), [a.clone(), b.clone()]);
    assert!(rig.sched.take_listing_changes().is_empty());
    rig.read(&a, SpaceFile::Lock, None);
    assert_eq!(rig.sched.take_listing_changes(), std::slice::from_ref(&a));
    rig.sync_trust();
    assert_eq!(rig.sched.take_listing_changes(), [a.clone(), b]);
    rig.save(&a, "PROJ", false);
    assert_eq!(rig.sched.take_listing_changes(), [a]);
}

#[test]
fn setting_saved_admits_a_jump_whatever_the_policy() {
    let mut rig = Rig::new((8, 3));
    let a = rig.open("/work/a", Some(&settings_text("PROJ")), None);
    rig.panels(
        &a,
        &[
            ("manual", "jira@1/proj", NONE),
            ("tick", "jira@1/tick", NONE),
            ("plain", "jira@1/list", NONE),
        ],
    );
    rig.approve_all();
    for order in rig.take_runs() {
        rig.finish(&order);
    }
    let before = |rig: &Rig, panel: &str| rig.status(&a, panel).run.unwrap().generation;
    let (manual, tick, plain) = (
        before(&rig, "manual"),
        before(&rig, "tick"),
        before(&rig, "plain"),
    );
    rig.save(&a, "NEW", true);
    let runs = rig.take_runs();
    let mut ran: Vec<&str> = runs.iter().map(|order| order.panel.as_str()).collect();
    ran.sort_unstable();
    assert_eq!(ran, ["manual", "tick"], "only the panels that read the key");
    for order in &runs {
        assert!(
            order.params.contains("\"project\":\"NEW\""),
            "{}",
            order.params
        );
    }
    assert!(before(&rig, "manual") > manual);
    assert!(before(&rig, "tick") > tick);
    assert_eq!(before(&rig, "plain"), plain);
    // Still approved by value, so nothing is untrusted.
    assert_eq!(rig.status(&a, "manual").state, PanelState::Fetching);
    assert!(rig
        .status(&a, "manual")
        .trust
        .unwrap()
        .unapproved_settings
        .is_empty());
}

#[test]
fn a_save_without_a_recorded_approval_leaves_the_panels_untrusted() {
    let mut rig = Rig::new((8, 3));
    let a = rig.open("/work/a", Some(&settings_text("PROJ")), None);
    rig.panels(&a, &[("manual", "jira@1/proj", NONE)]);
    rig.approve_all();
    for order in rig.take_runs() {
        rig.finish(&order);
    }
    rig.save(&a, "NEW", false);
    assert!(rig.take_runs().is_empty());
    let status = rig.status(&a, "manual");
    assert_eq!(status.state, PanelState::Untrusted);
    assert_eq!(status.trust.unwrap().unapproved_settings, ["jira.project"]);
}

#[test]
fn rapid_saves_queue_one_refresh_per_panel() {
    let mut rig = Rig::new((1, 1));
    let a = rig.open("/work/a", None, None);
    rig.panels(&a, &[("blocker", "jira@1/list", NONE)]);
    rig.approve_all();
    let blocker = rig.take_runs().remove(0);
    let b = rig.open("/work/b", Some(&settings_text("PROJ")), None);
    rig.panels(&b, &[("proj", "jira@1/proj", NONE)]);
    rig.approve_all();
    assert!(rig.take_runs().is_empty(), "the blocker holds the permit");
    assert!(rig.status(&b, "proj").run.unwrap().queued);
    for project in ["ONE", "TWO", "THREE", "FOUR"] {
        rig.save(&b, project, true);
        let run = rig.status(&b, "proj").run.unwrap();
        assert!(run.queued && !run.running);
    }
    assert!(rig.take_runs().is_empty());
    rig.finish(&blocker);
    let runs = rig.take_runs();
    assert_eq!(runs.len(), 1, "one queued run, not one for each save");
    assert_eq!(runs[0].panel, "proj");
    assert!(runs[0].params.contains("\"project\":\"FOUR\""));
}

#[test]
fn the_echo_of_a_save_starts_no_second_run_but_an_outside_edit_does() {
    let mut rig = Rig::new((8, 3));
    let a = rig.open("/work/a", Some(&settings_text("PROJ")), None);
    rig.panels(&a, &[("manual", "jira@1/proj", NONE)]);
    rig.approve_all();
    for order in rig.take_runs() {
        rig.finish(&order);
    }
    rig.save(&a, "NEW", true);
    let first = rig.take_runs();
    assert_eq!(first.len(), 1);
    let generation = rig.status(&a, "manual").run.unwrap().generation;
    // The watcher reports the daemon's own write: the same bytes.
    rig.sched.space_file_changed(&a, SpaceFile::Settings);
    rig.step();
    assert!(
        rig.other.iter().any(|effect| matches!(
            effect,
            SchedulerEffect::ReadSpaceFile {
                file: SpaceFile::Settings,
                ..
            }
        )),
        "the change is read"
    );
    rig.read(&a, SpaceFile::Settings, Some(&settings_text("NEW")));
    assert!(rig.take_runs().is_empty(), "the echo starts no run");
    assert_eq!(rig.status(&a, "manual").run.unwrap().generation, generation);
    assert_eq!(rig.status(&a, "manual").state, PanelState::Fetching);
    // A read with the hash of the daemon's write is the echo whatever it holds: the slot keeps
    // what the save put there, with no reparse.
    let echoed = hash_of(&settings_text("NEW"));
    rig.sched.space_file_changed(&a, SpaceFile::Settings);
    rig.step();
    let mut file = stored(&settings_text("UNPARSED")).unwrap().unwrap();
    file.hash = echoed;
    rig.sched.apply_space_file(
        &a,
        SpaceFile::Settings,
        Ok(Some(file)),
        Millis(rig.now),
        rig.wall,
    );
    rig.step();
    assert_eq!(
        rig.sched.plugin_listing(&a).settings,
        SettingsView::Loaded(BTreeMap::from([("jira.project".to_owned(), json!("NEW"))]))
    );
    // The same project written by someone else with other bytes is an outside edit.
    rig.sched.space_file_changed(&a, SpaceFile::Settings);
    rig.read(&a, SpaceFile::Settings, Some(&settings_text("OUTSIDE")));
    assert!(rig.take_runs().is_empty());
    let status = rig.status(&a, "manual");
    assert_eq!(status.trust.unwrap().unapproved_settings, ["jira.project"]);
    assert_eq!(status.state, PanelState::Untrusted);
}

#[test]
fn a_read_in_flight_during_a_save_still_lands() {
    let mut rig = Rig::new((8, 3));
    let a = rig.open("/work/a", Some(&settings_text("PROJ")), None);
    rig.sched.space_file_changed(&a, SpaceFile::Settings);
    rig.step();
    rig.save(&a, "NEW", true);
    assert_eq!(
        rig.sched.plugin_listing(&a).settings,
        SettingsView::Loaded(BTreeMap::from([("jira.project".to_owned(), json!("NEW"))]))
    );
    rig.read(&a, SpaceFile::Settings, Some(&settings_text("ELSEWHERE")));
    assert_eq!(
        rig.sched.plugin_listing(&a).settings,
        SettingsView::Loaded(BTreeMap::from([(
            "jira.project".to_owned(),
            json!("ELSEWHERE")
        )]))
    );
}

#[test]
fn a_user_create_is_approved_only_with_user_approved_values() {
    let mut rig = Rig::new((8, 3));
    let hash = rig.plugin_hash.clone();
    let a = rig.open("/work/a", Some(&settings_text("PROJ")), None);
    rig.panels(&a, &[("p", "jira@1/proj", NONE)]);
    rig.sched
        .mark_user_created(&a, "p", rig.revision, &hash, Millis(rig.now), rig.wall);
    rig.step();
    assert_eq!(rig.status(&a, "p").state, PanelState::Untrusted);
    assert!(rig.take_runs().is_empty());
    assert!(!rig
        .other
        .iter()
        .any(|e| matches!(e, SchedulerEffect::RecordApproval(_))));
    // With the value approved by a user, the next create earns its approval.
    rig.trust
        .record_value(ValueApproval {
            space: a.0.clone(),
            key: "jira.project".to_owned(),
            value: json!("PROJ"),
            at_ms: 1,
        })
        .unwrap();
    rig.sync_trust();
    rig.panels(
        &a,
        &[
            ("p", "jira@1/proj", NONE),
            ("q", "jira@1/proj", &[("limit", json!(7))]),
        ],
    );
    rig.sched
        .mark_user_created(&a, "q", rig.revision, &hash, Millis(rig.now), rig.wall);
    rig.step();
    let recorded: Vec<_> = rig
        .other
        .iter()
        .filter_map(|effect| match effect {
            SchedulerEffect::RecordApproval(approval) => Some(approval.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        (recorded[0].origin, recorded[0].panel.as_str()),
        (Origin::User, "q")
    );
    assert!(rig.other.iter().any(|effect| matches!(
        effect,
        SchedulerEffect::Log(line) if line.contains("panel=q") && line.ends_with("origin=user")
    )));
    assert_eq!(rig.status(&a, "q").state, PanelState::Fetching);
    assert_eq!(rig.take_runs().len(), 1);
    // An agent's create keeps its origin.
    rig.other.clear();
    rig.panels(
        &a,
        &[
            ("p", "jira@1/proj", NONE),
            ("q", "jira@1/proj", &[("limit", json!(7))]),
            ("r", "jira@1/proj", &[("limit", json!(8))]),
        ],
    );
    rig.sched
        .mark_agent_created(&a, "r", rig.revision, &hash, Millis(rig.now), rig.wall);
    rig.step();
    assert!(rig.other.iter().any(|effect| matches!(
        effect,
        SchedulerEffect::Log(line) if line.contains("panel=r") && line.ends_with("origin=agent")
    )));
}

fn manifest(settings: &[(&str, Value)]) -> ExecutionManifest {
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
        panel_type: "proj".into(),
        capabilities: Vec::new(),
        paging: None,
        params: BTreeMap::new(),
        settings: settings
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect(),
    }
}

#[test]
fn a_user_creation_approval_needs_every_value_user_approved() {
    let overlay = BTreeMap::new();
    let plugin = "a".repeat(64);
    let m = manifest(&[("jira.project", json!("PROJ"))]);
    let empty = TrustFile::empty();
    let none = TrustView {
        file: &empty,
        overlay: &overlay,
    };
    // A value nobody approved earns nothing.
    assert!(creation_approval(&m, "p", &plugin, Origin::User, 9, &none).is_none());

    let approved = TrustFile::empty().with_value(ValueApproval {
        space: "/work/p".to_owned(),
        key: "jira.project".to_owned(),
        value: json!("PROJ"),
        at_ms: 1,
    });
    let view = TrustView {
        file: &approved,
        overlay: &overlay,
    };
    let earned = creation_approval(&m, "p", &plugin, Origin::User, 9, &view).unwrap();
    assert_eq!(earned.origin, Origin::User);
    assert_eq!(earned.hash, m.manifest_hash());
    assert_eq!(
        (earned.space.as_str(), earned.panel.as_str()),
        ("/work/p", "p")
    );
    assert_eq!(earned.at_ms, 9);
    assert_eq!(earned.settings, m.settings);
    // The plugin the create resolved must be the manifest's.
    assert!(creation_approval(&m, "p", &"b".repeat(64), Origin::User, 9, &view).is_none());
    // A different value of the key isn't the approved one.
    let other = manifest(&[("jira.project", json!("OTHER"))]);
    assert!(creation_approval(&other, "p", &plugin, Origin::User, 9, &view).is_none());
    // A manifest that reads no setting needs no approved value.
    let plain = manifest(&[]);
    let earned = creation_approval(&plain, "p", &plugin, Origin::User, 9, &none).unwrap();
    assert_eq!(earned.origin, Origin::User);
}

#[test]
fn the_value_derive_candidate_cap_is_sixteen() {
    assert_eq!(VALUE_DERIVE_CANDIDATES_MAX, 16);
}

#[test]
fn setting_saved_ignores_a_space_it_does_not_track() {
    let mut rig = Rig::new((8, 3));
    let stranger = space("/work/none");
    rig.sched.setting_saved(
        &stranger,
        SpaceSettings::default(),
        hash_of("x"),
        None,
        Millis(1),
        1,
    );
    rig.step();
    assert!(rig.take_runs().is_empty());
    assert_eq!(
        rig.sched.plugin_listing(&stranger).settings,
        SettingsView::Loading
    );
}
