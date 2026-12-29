#![cfg(feature = "test-support")]
//! The scheduler and saving space settings: the stricter create check, the plugin listing, and
//! the refresh a save causes. Every test drives `Scheduler` with explicit times.

use std::collections::BTreeMap;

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
    bus: combined::core::EventBus,
    epoch: u64,
}

impl Rig {
    fn new(limits: (usize, usize)) -> Rig {
        let trust = FixedHostTrust::new();
        let plugin_hash = trust.install(Scope::Host, &[("plugin.json", PLUGIN), ("l.js", LOADER)]);
        let mut rig = Rig {
            sched: Scheduler::new_selection_aware(settings(limits), Default::default()),
            trust,
            plugin_hash,
            now: 1_000,
            wall: 5_000_000,
            revision: 0,
            spaces: Vec::new(),
            runs: Vec::new(),
            other: Vec::new(),
            bus: combined::core::EventBus::new(
                combine_protocol::HostId("test".to_owned()),
                Default::default(),
            ),
            epoch: 1,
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
        use combined::core::RecordTypeRegistry;
        use combined::ports::{LoaderOutput, LoaderRun, Trace};
        let completion = order.s2.validation.validate(
            RecordTypeRegistry::shipped().unwrap(),
            &LoaderRun {
                output: LoaderOutput::Returned("[]".to_owned()),
                trace: Trace::default(),
                finished_ms: self.wall,
                stream: None,
            },
        );
        self.sched.apply_run_with_events(
            order.ticket,
            completion,
            Millis(self.now),
            Scheduler::publication_context(&mut self.bus, self.wall, &mut || {
                self.epoch += 1;
                Some(self.epoch)
            }),
        );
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
        mcp_capabilities: Vec::new(),
        paging: None,
        params: BTreeMap::new(),
        settings: settings
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect(),
        kind: None,
        page: false,
        reads: Vec::new(),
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

mod plugin_listing {
    use std::sync::Arc;

    use combined::core::{list_plugins, KindIndex, ListedAvailability, LockInput};
    use combined::model::{
        parse_plugin_manifest, ApprovedPlugin, LockEntry, PluginInstall, PluginLock, Scope,
    };
    use combined::ports::LoadedPlugin;
    use std::collections::BTreeMap;

    fn manifest(name: &str, release: &str, panels: &str) -> String {
        format!(
            r#"{{"version":1,"name":"{name}","release":"{release}","description":"about {name}",
"capabilities":{{"cli":[]}},"panels":{panels}}}"#
        )
    }

    const PANELS: &str = r#"{
 "zeta":{"title":"Zeta","produces":"combine/issue@1","loader":"l.js"},
 "alpha":{"title":"Alpha","produces":"combine/issue@1","loader":"l.js",
  "params":{"type":"object","additionalProperties":false,"required":["project"],"properties":{
   "project":{"type":"string","x-combine-setting":"jira.project"},
   "limit":{"type":"integer","default":100}}}}}"#;

    fn loaded(scope: Scope, text: &str, hash: &str) -> LoadedPlugin {
        let manifest = parse_plugin_manifest(text.as_bytes()).unwrap();
        LoadedPlugin {
            install: PluginInstall {
                scope,
                name: manifest.name.clone(),
                release: manifest.release,
                hash: hash.to_owned(),
                at_ms: 0,
            },
            approved: Ok(Arc::new(ApprovedPlugin {
                manifest,
                hash: hash.to_owned(),
                loaders: BTreeMap::new(),
                page_files: BTreeMap::new(),
                kinds: BTreeMap::new(),
            })),
        }
    }

    fn project(path: &str) -> Scope {
        Scope::Project(path.to_owned())
    }

    #[test]
    fn plugins_are_sorted_by_name_and_major_and_types_by_panel_type() {
        let plugins = vec![
            loaded(Scope::Host, &manifest("zed", "1.0.0", PANELS), "z1"),
            loaded(project("/p"), &manifest("jira", "2.0.0", PANELS), "j2"),
            loaded(Scope::Host, &manifest("jira", "1.4.0", PANELS), "j1"),
        ];
        let listing = list_plugins("/p", &plugins, &LockInput::Missing, &KindIndex::new());
        let names: Vec<(&str, u32)> = listing
            .iter()
            .map(|plugin| (plugin.name.as_str(), plugin.major))
            .collect();
        assert_eq!(names, [("jira", 1), ("jira", 2), ("zed", 1)]);
        let jira = &listing[0];
        assert_eq!(jira.availability, ListedAvailability::Available);
        assert_eq!(jira.message, None);
        assert_eq!(jira.description.as_deref(), Some("about jira"));
        assert_eq!(jira.release.to_string(), "1.4.0");
        let types: Vec<&str> = jira.types.iter().map(|t| t.reference.as_str()).collect();
        assert_eq!(types, ["jira@1/alpha", "jira@1/zeta"]);
        assert!(jira.types[0].params.required.contains("project"));
    }

    #[test]
    fn a_project_install_wins_for_its_own_space_only() {
        let plugins = vec![
            loaded(Scope::Host, &manifest("jira", "1.0.0", PANELS), "host"),
            loaded(project("/p"), &manifest("jira", "1.1.0", PANELS), "proj"),
        ];
        let own = list_plugins("/p", &plugins, &LockInput::Missing, &KindIndex::new());
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].scope, project("/p"));
        assert_eq!(own[0].release.to_string(), "1.1.0");
        let other = list_plugins("/q", &plugins, &LockInput::Missing, &KindIndex::new());
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].scope, Scope::Host);
    }

    #[test]
    fn a_project_install_of_another_major_lists_beside_the_hosts() {
        let plugins = vec![
            loaded(Scope::Host, &manifest("jira", "1.0.0", PANELS), "host"),
            loaded(project("/p"), &manifest("jira", "2.0.0", PANELS), "proj"),
        ];
        let listing = list_plugins("/p", &plugins, &LockInput::Missing, &KindIndex::new());
        let seen: Vec<(u32, Scope)> = listing
            .iter()
            .map(|plugin| (plugin.major, plugin.scope.clone()))
            .collect();
        assert_eq!(seen, [(1, Scope::Host), (2, project("/p"))]);
    }

    #[test]
    fn an_install_whose_files_cant_be_used_is_unavailable_with_no_types() {
        let mut broken = loaded(Scope::Host, &manifest("jira", "1.0.0", PANELS), "h");
        broken.approved = Err("a file changed".to_owned());
        let listing = list_plugins("/p", &[broken], &LockInput::Missing, &KindIndex::new());
        assert_eq!(
            listing[0].availability,
            ListedAvailability::PluginUnavailable
        );
        assert_eq!(
            listing[0].message.as_deref(),
            Some("jira 1.0.0 (for this host) can't be used: a file changed")
        );
        assert!(listing[0].types.is_empty());
        assert_eq!(listing[0].description, None);
    }

    #[test]
    fn a_lockfile_that_pins_another_copy_is_a_mismatch_that_keeps_the_types() {
        let plugin = loaded(
            Scope::Host,
            &manifest("jira", "1.0.0", PANELS),
            &"a".repeat(64),
        );
        let lock = PluginLock {
            entries: BTreeMap::from([(
                "jira".to_owned(),
                LockEntry {
                    release: plugin.install.release,
                    hash: "b".repeat(64),
                },
            )]),
        };
        let listing = list_plugins(
            "/p",
            std::slice::from_ref(&plugin),
            &LockInput::Loaded(&lock),
            &KindIndex::new(),
        );
        assert_eq!(
            listing[0].availability,
            ListedAvailability::LockfileMismatch
        );
        assert!(listing[0].message.as_deref().is_some_and(
            |text| text.starts_with("the project's plugins.lock.json pins jira 1.0.0")
        ));
        assert_eq!(listing[0].types.len(), 2);
        let lock = PluginLock {
            entries: BTreeMap::from([(
                "jira".to_owned(),
                LockEntry {
                    release: plugin.install.release,
                    hash: "a".repeat(64),
                },
            )]),
        };
        let listing = list_plugins(
            "/p",
            &[plugin],
            &LockInput::Loaded(&lock),
            &KindIndex::new(),
        );
        assert_eq!(listing[0].availability, ListedAvailability::Available);
    }

    #[test]
    fn an_unusable_lockfile_marks_every_plugin_and_lists_the_loaded_types() {
        let good = loaded(Scope::Host, &manifest("jira", "1.0.0", PANELS), "a");
        let mut broken = loaded(Scope::Host, &manifest("zed", "1.0.0", PANELS), "z");
        broken.approved = Err("gone".to_owned());
        let listing = list_plugins(
            "/p",
            &[good, broken],
            &LockInput::Unusable("bad json"),
            &KindIndex::new(),
        );
        for plugin in &listing {
            assert_eq!(plugin.availability, ListedAvailability::LockfileUnusable);
            assert_eq!(
                plugin.message.as_deref(),
                Some("the plugin lockfile can't be used: bad json")
            );
        }
        assert_eq!(listing[0].types.len(), 2);
        assert!(listing[1].types.is_empty());
    }
}

mod settings_edit {
    use combine_protocol::ErrorCode;
    use combined::core::{check_setting, edit_setting, same_setting_value, SaveRefusal};
    use combined::model::{
        parse_space_settings, ContentHash, SPACE_SETTINGS_KEYS_MAX, SPACE_SETTINGS_MAX_BYTES,
    };
    use combined::ports::{StoreError, StoreRevision, StoredFile};
    use serde_json::json;

    const FALLBACK_IN_USE: &str = "the daemon's fallback copy of settings.json is in use";

    fn stored(text: &str, read_only: bool) -> Result<Option<StoredFile>, StoreError> {
        Ok(Some(StoredFile {
            bytes: text.as_bytes().to_vec(),
            revision: StoreRevision(1),
            hash: ContentHash([0; 32]),
            read_only,
        }))
    }

    const FILE: &str = r#"{"version":1,"settings":{"jira.project":"ABC","jira.limit":5}}"#;

    #[test]
    fn check_setting_gives_the_arrival_texts() {
        assert_eq!(check_setting("jira.project", &json!("x")), Ok(()));
        assert_eq!(
            check_setting("Jira", &json!(1)).unwrap_err(),
            "the settings key isn't <namespace>.<name> in lower case, at most 128 bytes"
        );
        assert_eq!(
            check_setting("combine.x", &json!(1)).unwrap_err(),
            "the settings key is in the reserved combine. namespace"
        );
        assert_eq!(
            check_setting("jira.p", &json!("a".repeat(4_097))).unwrap_err(),
            "the value of jira.p is a string over 4096 bytes"
        );
        assert!(check_setting("jira.p", &json!(null)).is_err());
        assert!(check_setting("jira.p", &json!([1])).is_err());
    }

    #[test]
    fn one_and_one_point_zero_are_the_same_value() {
        assert!(same_setting_value(&json!(1), &json!(1.0)));
        assert!(same_setting_value(&json!(2.5), &json!(2.5)));
        assert!(!same_setting_value(&json!(1), &json!(2)));
        assert!(!same_setting_value(&json!(-1), &json!(u64::MAX)));
        assert!(!same_setting_value(&json!("1"), &json!(1)));
        assert!(!same_setting_value(&json!(true), &json!(1)));
        assert!(same_setting_value(&json!(true), &json!(true)));
        assert!(same_setting_value(&json!("a"), &json!("a")));
    }

    #[test]
    fn an_integer_and_a_float_are_the_same_only_when_exactly_equal() {
        let float = json!(9007199254740992.0);
        assert!(!same_setting_value(&float, &json!(9007199254740993_u64)));
        assert!(!same_setting_value(&json!(9007199254740993_u64), &float));
        assert!(same_setting_value(&float, &json!(9007199254740992_u64)));
        assert!(same_setting_value(&json!(-3), &json!(-3.0)));
        assert!(!same_setting_value(&json!(1), &json!(1.5)));
        assert!(!same_setting_value(
            &json!(u64::MAX),
            &json!(1.8446744073709552e19)
        ));
    }

    #[test]
    fn a_save_into_a_missing_file_needs_an_absent_expected() {
        let edit = edit_setting(&Ok(None), "jira.project", &json!("ABC"), None).unwrap();
        let bytes = edit.bytes.unwrap();
        assert_eq!(parse_space_settings(&bytes).unwrap(), edit.settings);
        assert_eq!(edit.settings.values["jira.project"], json!("ABC"));
        let conflict = edit_setting(&Ok(None), "jira.project", &json!("ABC"), Some(&json!("x")));
        assert_eq!(conflict, Err(SaveRefusal::Conflict));
    }

    #[test]
    fn a_save_keeps_the_other_keys_and_round_trips() {
        let edit = edit_setting(
            &stored(FILE, false),
            "jira.project",
            &json!("XYZ"),
            Some(&json!("ABC")),
        )
        .unwrap();
        assert_eq!(edit.settings.values["jira.project"], json!("XYZ"));
        assert_eq!(edit.settings.values["jira.limit"], json!(5));
        let bytes = edit.bytes.unwrap();
        assert_eq!(parse_space_settings(&bytes).unwrap(), edit.settings);
        assert!(bytes.ends_with(b"\n"));
    }

    #[test]
    fn a_mismatched_expected_is_a_conflict() {
        let read = stored(FILE, false);
        let refused = edit_setting(&read, "jira.project", &json!("XYZ"), Some(&json!("nope")));
        assert_eq!(refused, Err(SaveRefusal::Conflict));
        let refused = edit_setting(&read, "jira.project", &json!("XYZ"), None);
        assert_eq!(refused, Err(SaveRefusal::Conflict));
        let refused = edit_setting(&read, "jira.new", &json!("XYZ"), Some(&json!("a")));
        assert_eq!(refused, Err(SaveRefusal::Conflict));
    }

    #[test]
    fn a_value_the_file_already_holds_writes_nothing() {
        let edit = edit_setting(
            &stored(FILE, false),
            "jira.limit",
            &json!(5.0),
            Some(&json!(5)),
        )
        .unwrap();
        assert_eq!(edit.bytes, None);
        assert_eq!(edit.settings.values["jira.limit"], json!(5));
    }

    #[test]
    fn a_fallback_copy_is_read_only_and_a_bad_file_is_never_replaced() {
        assert_eq!(
            edit_setting(&stored(FILE, true), "jira.project", &json!("x"), None),
            Err(SaveRefusal::ReadOnly(FALLBACK_IN_USE.to_owned()))
        );
        let broken = edit_setting(&stored("{", false), "jira.project", &json!("x"), None);
        assert!(matches!(broken, Err(SaveRefusal::Unusable(_))));
        let large = Err(StoreError::TooLarge {
            size: 99_999,
            read_only: false,
        });
        assert_eq!(
            edit_setting(&large, "jira.project", &json!("x"), None),
            Err(SaveRefusal::Unusable(
                "settings.json is over 16384 bytes".to_owned()
            ))
        );
        let failed = Err(StoreError::Unavailable("disk".to_owned()));
        assert!(matches!(
            edit_setting(&failed, "jira.project", &json!("x"), None),
            Err(SaveRefusal::Failed(_))
        ));
    }

    #[test]
    fn the_size_and_key_limits_refuse_the_save() {
        let mut values = serde_json::Map::new();
        for i in 0..SPACE_SETTINGS_KEYS_MAX {
            values.insert(format!("a.k{i:03}"), json!(i));
        }
        let text = json!({"version": 1, "settings": values}).to_string();
        let keys = edit_setting(&stored(&text, false), "b.extra", &json!(1), None);
        assert_eq!(
            keys,
            Err(SaveRefusal::TooManyKeys(SPACE_SETTINGS_KEYS_MAX + 1))
        );

        let mut values = serde_json::Map::new();
        for i in 0..4 {
            values.insert(format!("a.k{i}"), json!("x".repeat(3_900)));
        }
        let text = json!({"version": 1, "settings": values}).to_string();
        let size = edit_setting(
            &stored(&text, false),
            "b.big",
            &json!("y".repeat(3_900)),
            None,
        );
        assert!(matches!(size, Err(SaveRefusal::TooLarge(n)) if n > SPACE_SETTINGS_MAX_BYTES));
    }

    #[test]
    fn each_refusal_has_its_code_and_text() {
        let wire = |refusal: SaveRefusal| refusal.wire("jira.project");
        assert_eq!(
            wire(SaveRefusal::Conflict),
            (
                ErrorCode::SettingConflict,
                "the setting jira.project changed since it was shown, so it wasn't saved"
                    .to_owned()
            )
        );
        assert_eq!(
            wire(SaveRefusal::ReadOnly("no".to_owned())),
            (
                ErrorCode::ReadOnly,
                "Combine can't write the project's files, so jira.project wasn't saved: no"
                    .to_owned()
            )
        );
        assert_eq!(
            wire(SaveRefusal::Failed("disk".to_owned())),
            (
                ErrorCode::Internal,
                "couldn't save jira.project (disk); nothing was saved".to_owned()
            )
        );
        assert_eq!(
            wire(SaveRefusal::TooLarge(20_000)).1,
            "saving jira.project would make settings.json 20000 bytes; the limit is 16384"
        );
        assert_eq!(
            wire(SaveRefusal::TooManyKeys(257)).1,
            "saving jira.project would make settings.json hold 257 keys; the limit is 256"
        );
        assert_eq!(
            wire(SaveRefusal::Unusable("bad".to_owned())),
            (
                ErrorCode::InvalidRequest,
                "the space settings can't be used, so jira.project wasn't saved: bad".to_owned()
            )
        );
    }
}
