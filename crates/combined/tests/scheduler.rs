#![cfg(feature = "test-support")]
//! The run scheduler: evaluation, approval, queueing, permits, answers and the last good result.
//! Every test drives `Scheduler` with explicit times.

use std::collections::BTreeMap;
use std::sync::Arc;

use combine_protocol::{HostId, PanelState, TermId};
use combined::core::PluginPanelEntry;
use combined::core::{
    descriptor_hash, render, select, AppendTime, ApproveRefusal, BuiltIn, BuiltInNote, EventBus,
    EventLimits, IdSource, ManifestRefusal, PluginPanelStatus, ProblemCode, ProjectOrder,
    RefreshRefusal, ResultRefusal, RunOrder, RunOutcome, RunTicket, ScheduledResult, Scheduler,
    SchedulerEffect, SchedulerLimits, SchedulerSettings, SchedulerTiming, UserApproval,
    EVENT_RUN_GAP_MS, JUMP_STREAK_MAX, QUEUE_MAX, RESULTS_MAX_BYTES, SPEC_HOST_RUNS,
    SPEC_SPACE_RUNS,
};
use combined::model::{
    ContentHash, EventCursor, Millis, Origin, PluginPanelFile, PluginRef, Provenance, Scope,
    SpaceFile, SpaceId,
};
use combined::ports::{StoreError, StoreRevision, StoredFile, ENGINE_CONCURRENCY, LOADER_WORKERS};
use combined::testing::FixedHostTrust;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const PLUGIN: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
"capabilities":{"cli":["jira-search"]},
"panels":{
 "list":{"title":"List","produces":"combine/issue@1","loader":"l.js","paging":{"mode":"snapshot","key":"/ref"}},
 "tick":{"title":"Tick","produces":"combine/issue@1","loader":"l.js","refresh":{"interval_secs":30},"paging":{"mode":"snapshot","key":"/ref"}},
   "ev":{"title":"Ev","produces":"combine/issue@1","loader":"l.js","refresh":{"on_event":[{"topic":"terminal.*"}]},"paging":{"mode":"snapshot","key":"/ref"}},
 "pn":{"title":"Pn","produces":"combine/issue@1","loader":"l.js","refresh":{"on_event":[{"topic":"panel.*"}]},"paging":{"mode":"snapshot","key":"/ref"}},
 "ag":{"title":"Ag","produces":"combine/issue@1","loader":"l.js","refresh":{"on_event":[{"topic":"agent/build","schema":{"type":"object","required":["n"],"properties":{"n":{"type":"integer"}}}}]},"paging":{"mode":"snapshot","key":"/ref"}},
 "agm":{"title":"Agm","produces":"combine/issue@1","loader":"l.js","refresh":{"on_event":[{"topic":"agent/build","schema":{"type":"object","required":["m"],"properties":{"m":{"type":"integer"}}}}]},"paging":{"mode":"snapshot","key":"/ref"}},
 "proj":{"title":"Proj","produces":"combine/issue@1","loader":"l.js","paging":{"mode":"snapshot","key":"/ref"},
  "params":{"type":"object","additionalProperties":false,"required":["project"],"properties":{
    "project":{"type":"string","pattern":"^[A-Z0-9]+$","x-combine-setting":"jira.project"},
    "limit":{"type":"integer","minimum":1,"maximum":500,"default":100}}}}}}"#;

const LOADER: &str = "export default function load(ctx) { return ctx.params; }";

fn limits(host: usize, space: usize, queue: usize) -> SchedulerSettings {
    SchedulerSettings {
        limits: SchedulerLimits {
            host_permits: host,
            space_permits: space,
            queue_max: queue,
            results_max_bytes: RESULTS_MAX_BYTES,
        },
        timing: SchedulerTiming {
            busy_retry_ms: 1_000,
        },
    }
}

fn spec() -> SchedulerSettings {
    limits(SPEC_HOST_RUNS, SPEC_SPACE_RUNS, QUEUE_MAX)
}

/// One run at a time, so each dispatch shows on its own: the turn and order tests use it. The
/// seeded simulation checks the same rules' bounds at the production limits.
fn one_permit() -> SchedulerSettings {
    limits(1, 1, QUEUE_MAX)
}

fn space(path: &str) -> SpaceId {
    SpaceId(path.to_owned())
}

fn stored(text: &str) -> Result<Option<StoredFile>, StoreError> {
    Ok(Some(StoredFile {
        bytes: text.as_bytes().to_vec(),
        revision: StoreRevision(1),
        hash: ContentHash(Sha256::digest(text.as_bytes()).into()),
        read_only: false,
    }))
}

fn settings_text(values: Value) -> String {
    json!({ "version": 1, "settings": values }).to_string()
}

fn ok_result(text: &str, finished: u64) -> ScheduledResult {
    ScheduledResult {
        finished_unix_ms: finished,
        outcome: RunOutcome::Ok,
        code: None,
        message: None,
        records: Some(1),
        errors: Some(0),
        as_of_unix_ms: Some(finished),
        text: Some(Arc::from(text)),
    }
}

fn failed_result(finished: u64) -> ScheduledResult {
    ScheduledResult {
        finished_unix_ms: finished,
        outcome: RunOutcome::Failed,
        code: Some("loader_error".to_owned()),
        message: Some("the loader failed".to_owned()),
        records: None,
        errors: None,
        as_of_unix_ms: None,
        text: None,
    }
}

type Params<'a> = &'a [(&'a str, Value)];

struct Ids(u64);

impl IdSource for Ids {
    fn take_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

fn at(t: u64) -> AppendTime {
    AppendTime {
        now: Millis(t),
        time_ms: t,
    }
}

struct Rig {
    sched: Scheduler,
    bus: EventBus,
    ids: Ids,
    trust: FixedHostTrust,
    plugin_hash: String,
    now: u64,
    wall: u64,
    revision: u64,
    spaces: Vec<SpaceId>,
    runs: Vec<RunOrder>,
    projects: Vec<ProjectOrder>,
    other: Vec<SchedulerEffect>,
}

impl Rig {
    fn new(settings: SchedulerSettings) -> Rig {
        let trust = FixedHostTrust::new();
        let plugin_hash = trust.install(Scope::Host, &[("plugin.json", PLUGIN), ("l.js", LOADER)]);
        let mut rig = Rig {
            sched: Scheduler::new(settings),
            bus: EventBus::new(HostId("host".to_owned()), EventLimits::default()),
            ids: Ids(100),
            trust,
            plugin_hash,
            now: 1_000,
            wall: 5_000_000,
            revision: 0,
            spaces: Vec::new(),
            runs: Vec::new(),
            projects: Vec::new(),
            other: Vec::new(),
        };
        rig.sync_trust();
        rig
    }

    fn sync_trust(&mut self) {
        use combined::ports::HostTrust;
        self.sched
            .trust_changed(self.trust.current(), Millis(self.now), self.wall);
        self.step();
    }

    /// Collects the effects and checks both invariants.
    fn step(&mut self) {
        for effect in self.sched.drain_effects() {
            match effect {
                SchedulerEffect::Run(order) => self.runs.push(order),
                SchedulerEffect::Project(order) => self.projects.push(order),
                other => self.other.push(other),
            }
        }
        self.sched.queue_consistency().unwrap();
        for space in &self.spaces {
            for status in self.sched.statuses(space, Millis(self.now)) {
                let Some(run) = &status.run else { continue };
                let runnable = status.problem.is_none() && status.trust.is_some();
                if runnable && run.last.is_none() {
                    assert!(
                        run.queued || run.deferred || run.running,
                        "{} is runnable with no last run and no run pending",
                        status.panel
                    );
                }
            }
        }
    }

    /// Adds the space and answers both file reads: `settings` and `lock` are the file texts.
    fn open_with(&mut self, path: &str, settings: Option<&str>, lock: Option<&str>) -> SpaceId {
        let id = space(path);
        if !self.spaces.contains(&id) {
            self.spaces.push(id.clone());
        }
        self.sched.add_space(&id);
        self.sched.apply_space_file(
            &id,
            SpaceFile::Settings,
            settings.map_or(Ok(None), stored),
            Millis(self.now),
            self.wall,
        );
        self.sched.apply_space_file(
            &id,
            SpaceFile::Lock,
            lock.map_or(Ok(None), stored),
            Millis(self.now),
            self.wall,
        );
        self.step();
        id
    }

    fn open(&mut self, path: &str) -> SpaceId {
        self.open_with(path, None, None)
    }

    fn entry(&self, id: &str, reference: &str, params: Params<'_>) -> PluginPanelEntry {
        PluginPanelEntry {
            id: id.to_owned(),
            revision: self.revision,
            file: PluginPanelFile {
                reference: PluginRef::parse(reference).unwrap(),
                params: params
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), value.clone()))
                    .collect::<BTreeMap<_, _>>(),
            },
            created_by: None,
        }
    }

    fn panels(&mut self, space: &SpaceId, list: &[(&str, &str, Params<'_>)]) {
        self.revision += 1;
        let entries = list
            .iter()
            .map(|(id, reference, params)| self.entry(id, reference, params))
            .collect();
        if !self.spaces.contains(space) {
            self.spaces.push(space.clone());
        }
        self.sched
            .set_panels(space, entries, Millis(self.now), self.wall);
        self.step();
    }

    fn status(&self, space: &SpaceId, id: &str) -> PluginPanelStatus {
        self.sched
            .statuses(space, Millis(self.now))
            .into_iter()
            .find(|status| status.panel == id)
            .unwrap_or_else(|| panic!("no panel {id}"))
    }

    /// Approves every manifest that isn't approved, as a user would.
    fn approve_all(&mut self) {
        for space in self.spaces.clone() {
            for status in self.sched.statuses(&space, Millis(self.now)) {
                let Some(trust) = &status.trust else { continue };
                if trust.approved {
                    continue;
                }
                let settings = status
                    .params
                    .iter()
                    .flatten()
                    .filter_map(|param| Some((param.setting.clone()?, param.value.clone())))
                    .collect();
                self.trust
                    .approve(&trust.manifest_hash, &space.0, &status.panel, settings);
            }
        }
        self.sync_trust();
    }

    fn settings_file(&mut self, space: &SpaceId, text: Option<&str>) {
        self.sched.apply_space_file(
            space,
            SpaceFile::Settings,
            text.map_or(Ok(None), stored),
            Millis(self.now),
            self.wall,
        );
        self.step();
    }

    fn lock_file(&mut self, space: &SpaceId, text: Option<&str>) {
        self.sched.apply_space_file(
            space,
            SpaceFile::Lock,
            text.map_or(Ok(None), stored),
            Millis(self.now),
            self.wall,
        );
        self.step();
    }

    fn take_projects(&mut self) -> Vec<ProjectOrder> {
        std::mem::take(&mut self.projects)
    }

    /// A projection lands as the server makes it: the ring's last matching events as lines.
    fn project(&mut self, order: &ProjectOrder) {
        let input = select(&self.bus, &order.space, &order.patterns, order.keep);
        let projection = render(&input);
        let mut result = ok_result(&projection.text, self.wall);
        result.records = Some(projection.records);
        self.sched
            .apply_projection(order, result, input.through, Millis(self.now));
        self.step();
    }

    fn take_runs(&mut self) -> Vec<RunOrder> {
        std::mem::take(&mut self.runs)
    }

    fn finish(&mut self, order: &RunOrder) {
        self.finish_with(order, ok_result("[]", self.wall));
    }

    fn finish_with(&mut self, order: &RunOrder, result: ScheduledResult) {
        self.sched.apply_run(order.ticket, result, Millis(self.now));
        self.step();
    }

    /// The engine skipped the run: it was withdrawn before a worker started it.
    fn skip(&mut self, order: &RunOrder) {
        self.sched.apply_skipped(order.ticket, Millis(self.now));
        self.step();
    }

    /// The runs withdrawn since the last call, in order; other effects stay.
    fn cancels(&mut self) -> Vec<RunTicket> {
        let mut cancels = Vec::new();
        self.other.retain(|effect| match effect {
            SchedulerEffect::Cancel(ticket) => {
                cancels.push(*ticket);
                false
            }
            _ => true,
        });
        cancels
    }

    fn busy(&mut self, order: &RunOrder) {
        self.sched.apply_engine_busy(order.ticket, Millis(self.now));
        self.step();
    }

    fn tick(&mut self, at: u64) {
        self.now = at;
        self.sched.tick(Millis(at));
        self.step();
    }

    fn refresh(&mut self, space: &SpaceId, id: &str) -> Result<u64, RefreshRefusal> {
        let result = self.sched.refresh(space, id, Millis(self.now));
        self.step();
        result.map(|refreshed| refreshed.generation)
    }

    /// An agent's event at the rig's time, appended without the ingest check.
    fn emit(&mut self, space: &SpaceId, topic: &str, payload: &str) {
        let now = at(self.now);
        self.bus
            .emit(space, topic, payload, None, now, &mut self.ids)
            .unwrap();
    }

    fn publish(&mut self, space: &SpaceId, event: BuiltIn) {
        let note = BuiltInNote {
            space: space.clone(),
            event,
        };
        self.bus.publish(note, at(self.now), &mut self.ids);
    }

    /// A `backend` event of the topic `terminal.finished`.
    fn finished(&mut self, space: &SpaceId) {
        self.publish(
            space,
            BuiltIn::TerminalFinished {
                terminal: TermId("t1".to_owned()),
                exit_code: Some(0),
            },
        );
    }

    /// A `daemon` event of the topic `panel.closed`.
    fn closed(&mut self, space: &SpaceId) {
        self.publish(
            space,
            BuiltIn::PanelClosed {
                panel: "x".to_owned(),
                revision: 1,
            },
        );
    }

    /// An `automatic` event of the topic `panel.rendered`.
    fn rendered(&mut self, space: &SpaceId) {
        self.publish(
            space,
            BuiltIn::PanelRendered {
                panel: "x".to_owned(),
                revision: 1,
                connection: 1,
            },
        );
    }

    fn pull(&mut self) {
        self.sched.pull_events(&self.bus, Millis(self.now));
        self.step();
    }

    /// Says only `spaces` are in use, as the server does each pass.
    fn use_only(&mut self, spaces: &[&SpaceId]) {
        let active = spaces.iter().map(|space| (*space).clone()).collect();
        self.sched.set_active(&active);
        self.step();
    }

    fn head(&self, space: &SpaceId) -> Option<EventCursor> {
        self.bus.head(space)
    }

    /// Finishes runs one at a time until none is in flight; the order they were dispatched in.
    fn drain_runs(&mut self) -> Vec<RunOrder> {
        let mut done = Vec::new();
        while !self.runs.is_empty() {
            let order = self.runs.remove(0);
            self.finish(&order);
            done.push(order);
        }
        done
    }
}

fn ids(runs: &[RunOrder]) -> Vec<String> {
    runs.iter().map(|order| order.panel.clone()).collect()
}

const NONE: Params<'static> = &[];

#[test]
fn set_panels_adds_an_unknown_space_and_reads_its_files() {
    let mut rig = Rig::new(spec());
    let a = space("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    assert_eq!(
        rig.other,
        [
            SchedulerEffect::ReadSpaceFile {
                space: a.clone(),
                file: SpaceFile::Settings
            },
            SchedulerEffect::ReadSpaceFile {
                space: a.clone(),
                file: SpaceFile::Lock
            },
        ]
    );
    assert_eq!(rig.status(&a, "p").state, PanelState::Validating);
    assert!(rig.status(&a, "p").plugin.availability.is_none());
    rig.other.clear();
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    rig.sched.add_space(&a);
    rig.step();
    assert!(rig.other.is_empty());
    rig.settings_file(&a, None);
    assert_eq!(rig.status(&a, "p").state, PanelState::Validating);
    rig.lock_file(&a, None);
    assert_eq!(rig.status(&a, "p").state, PanelState::Untrusted);
    assert!(rig.runs.is_empty());
}

#[test]
fn a_plugin_panel_in_a_non_absolute_space_reports_lockfile_unusable_and_never_runs() {
    let mut rig = Rig::new(spec());
    let rel = space("relative/dir");
    rig.panels(&rel, &[("p", "jira@1/list", NONE)]);
    rig.sched.add_space(&rel);
    rig.step();
    assert!(rig.other.is_empty(), "no file is read for it");
    let status = rig.status(&rel, "p");
    assert_eq!(status.state, PanelState::Failed);
    let problem = status.problem.unwrap();
    assert_eq!(problem.code, ProblemCode::LockfileUnusable);
    assert_eq!(
        problem.message,
        "the plugin lockfile can't be used: the space relative/dir is not an absolute folder"
    );
    assert_eq!(status.plugin.availability.unwrap().as_str(), "unavailable");
    rig.approve_all();
    assert!(rig.runs.is_empty());
    assert!(matches!(
        rig.refresh(&rel, "p"),
        Err(RefreshRefusal::PluginUnavailable(_))
    ));
    rig.sched.space_file_changed(&rel, SpaceFile::Lock);
    rig.step();
    assert!(rig.other.is_empty());
}

#[test]
fn the_run_carries_the_approved_loader_params_and_capabilities() {
    let mut rig = Rig::new(spec());
    let a = rig.open_with(
        "/work/a",
        Some(&settings_text(json!({"jira.project": "PROJ"}))),
        None,
    );
    rig.panels(&a, &[("p", "jira@1/proj", NONE)]);
    assert!(rig.runs.is_empty());
    let hash = rig.status(&a, "p").trust.unwrap().manifest_hash;
    rig.approve_all();
    let runs = rig.take_runs();
    assert_eq!(runs.len(), 1);
    let order = &runs[0];
    assert_eq!(order.space, a);
    assert_eq!(order.panel, "p");
    assert_eq!(order.manifest_hash, hash);
    assert_eq!(&*order.loader, LOADER);
    assert_eq!(order.params, r#"{"limit":100,"project":"PROJ"}"#);
    assert_eq!(order.allowed_cli, ["jira-search"]);
    assert_eq!(order.descriptor.plugin.as_deref(), Some("jira"));
    let trust = rig.status(&a, "p").trust.unwrap();
    assert!(trust.approved && trust.origin == Some(Origin::User));
}

#[test]
fn an_unusable_settings_file_stops_only_panels_that_read_a_setting() {
    let mut rig = Rig::new(spec());
    let a = rig.open_with("/work/a", Some("{"), None);
    rig.panels(
        &a,
        &[
            ("plain", "jira@1/list", NONE),
            ("set", "jira@1/proj", NONE),
            ("given", "jira@1/proj", &[("project", json!("ABC"))]),
        ],
    );
    let problem = rig.status(&a, "set").problem.unwrap();
    assert_eq!(problem.code, ProblemCode::SettingsUnusable);
    assert_eq!(rig.status(&a, "set").state, PanelState::Failed);
    assert!(matches!(
        rig.refresh(&a, "set"),
        Err(RefreshRefusal::InvalidParams(_))
    ));
    rig.approve_all();
    assert_eq!(ids(&rig.take_runs()), ["given", "plain"]);
    assert!(rig.status(&a, "set").trust.is_none());
}

#[test]
fn a_lockfile_mismatch_or_an_unusable_lockfile_runs_nothing() {
    let mut rig = Rig::new(spec());
    let pinned =
        json!({"version": 1, "plugins": {"jira": {"release": "1.9.0", "hash": "b".repeat(64)}}});
    let a = rig.open_with("/work/a", None, Some(&pinned.to_string()));
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    let problem = rig.status(&a, "p").problem.unwrap();
    assert_eq!(problem.code, ProblemCode::LockfileMismatch);
    rig.approve_all();
    assert!(rig.runs.is_empty());
    assert!(matches!(
        rig.refresh(&a, "p"),
        Err(RefreshRefusal::PluginUnavailable(_))
    ));
    rig.lock_file(&a, Some("not json"));
    assert_eq!(
        rig.status(&a, "p").problem.unwrap().code,
        ProblemCode::LockfileUnusable
    );
    assert!(rig.runs.is_empty());
    rig.lock_file(&a, None);
    rig.approve_all();
    assert_eq!(rig.take_runs().len(), 1);
}

#[test]
fn a_plugin_that_isnt_installed_never_runs() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(
        &a,
        &[("p", "ghost@1/list", NONE), ("q", "jira@2/list", NONE)],
    );
    assert_eq!(
        rig.status(&a, "p").problem.unwrap().code,
        ProblemCode::PluginMissing
    );
    assert_eq!(
        rig.status(&a, "q").problem.unwrap().code,
        ProblemCode::PluginWrongMajor
    );
    rig.approve_all();
    assert!(rig.runs.is_empty());
    assert!(matches!(
        rig.refresh(&a, "p"),
        Err(RefreshRefusal::PluginUnavailable(_))
    ));
    assert!(matches!(
        rig.refresh(&a, "nope"),
        Err(RefreshRefusal::NotPluginPanel)
    ));
}

#[test]
fn an_untrusted_panel_never_runs() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    let status = rig.status(&a, "p");
    assert_eq!(status.state, PanelState::Untrusted);
    assert_eq!(
        status.problem.as_ref().unwrap().code,
        ProblemCode::Untrusted
    );
    assert!(!status.trust.unwrap().approved);
    rig.tick(1_000_000);
    assert!(matches!(
        rig.refresh(&a, "p"),
        Err(RefreshRefusal::Untrusted)
    ));
    assert!(rig.runs.is_empty());
}

#[test]
fn it_runs_after_approval_and_returns_to_untrusted_when_its_hash_changes() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/proj", &[("project", json!("AB"))])]);
    rig.approve_all();
    let runs = rig.take_runs();
    assert_eq!(runs.len(), 1);
    rig.finish(&runs[0]);
    assert_eq!(rig.status(&a, "p").state, PanelState::Validated);
    assert!(rig.sched.last_good(&a, "p").is_some());
    rig.panels(&a, &[("p", "jira@1/proj", &[("project", json!("CD"))])]);
    let status = rig.status(&a, "p");
    assert_eq!(status.state, PanelState::Untrusted);
    assert!(rig.sched.last_good(&a, "p").is_none());
    assert!(rig.runs.is_empty());
    rig.approve_all();
    assert_eq!(rig.take_runs().len(), 1);
}

#[test]
fn an_agent_mark_set_after_set_panels_is_still_seen() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    assert_eq!(rig.status(&a, "p").state, PanelState::Untrusted);
    let hash = rig.plugin_hash.clone();
    rig.sched
        .mark_agent_created(&a, "p", rig.revision, &hash, Millis(rig.now), rig.wall);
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
    assert_eq!(recorded[0].origin, Origin::Agent);
    assert_eq!(recorded[0].panel, "p");
    assert_eq!(rig.take_runs().len(), 1);
    assert_eq!(
        rig.status(&a, "p").trust.unwrap().origin,
        Some(Origin::Agent)
    );
    rig.sched
        .mark_agent_created(&a, "p", rig.revision, &hash, Millis(rig.now), rig.wall);
    rig.step();
    assert_eq!(
        rig.other
            .iter()
            .filter(|effect| matches!(effect, SchedulerEffect::RecordApproval(_)))
            .count(),
        1
    );
    assert!(rig.runs.is_empty());
    // A mark that came first is applied once, by the first set_panels of its revision.
    let b = rig.open("/work/b");
    rig.sched
        .mark_agent_created(&b, "q", rig.revision + 1, &hash, Millis(rig.now), rig.wall);
    rig.panels(&b, &[("q", "jira@1/list", NONE)]);
    assert_eq!(rig.status(&b, "q").state, PanelState::Fetching);
    assert_eq!(rig.take_runs().len(), 1);
}

#[test]
fn a_setting_change_to_an_unapproved_value_makes_the_panel_untrusted_and_runs_nothing() {
    let mut rig = Rig::new(spec());
    let a = rig.open_with(
        "/work/a",
        Some(&settings_text(json!({"jira.project": "PROJ"}))),
        None,
    );
    rig.panels(&a, &[("p", "jira@1/proj", NONE)]);
    rig.approve_all();
    let runs = rig.take_runs();
    rig.finish(&runs[0]);
    rig.settings_file(&a, Some(&settings_text(json!({"jira.project": "EVIL"}))));
    let status = rig.status(&a, "p");
    assert_eq!(status.state, PanelState::Untrusted);
    assert_eq!(status.trust.unwrap().unapproved_settings, ["jira.project"]);
    assert!(rig.runs.is_empty());
    assert!(matches!(
        rig.refresh(&a, "p"),
        Err(RefreshRefusal::Untrusted)
    ));
    rig.settings_file(&a, Some(&settings_text(json!({"jira.project": "PROJ"}))));
    assert_eq!(rig.take_runs().len(), 1);
}

#[test]
fn an_agent_create_is_approved_only_with_approved_setting_values() {
    let mut rig = Rig::new(spec());
    let a = rig.open_with(
        "/work/a",
        Some(&settings_text(json!({"jira.project": "PROJ"}))),
        None,
    );
    rig.panels(&a, &[("p", "jira@1/proj", NONE)]);
    let hash = rig.plugin_hash.clone();
    rig.sched
        .mark_agent_created(&a, "p", rig.revision, &hash, Millis(rig.now), rig.wall);
    rig.step();
    let status = rig.status(&a, "p");
    assert_eq!(status.state, PanelState::Untrusted);
    assert_eq!(status.trust.unwrap().unapproved_settings, ["jira.project"]);
    assert!(rig
        .other
        .iter()
        .all(|e| !matches!(e, SchedulerEffect::RecordApproval(_))));
    assert!(rig.runs.is_empty());
    // The user approves another panel that read the same value: now it is an approved value.
    rig.trust.approve(
        &"c".repeat(64),
        &a.0,
        "other",
        BTreeMap::from([("jira.project".to_owned(), json!("PROJ"))]),
    );
    rig.sync_trust();
    rig.panels(
        &a,
        &[
            ("p", "jira@1/proj", NONE),
            ("q", "jira@1/proj", &[("limit", json!(7))]),
        ],
    );
    rig.sched
        .mark_agent_created(&a, "q", rig.revision, &hash, Millis(rig.now), rig.wall);
    rig.step();
    assert_eq!(rig.status(&a, "q").state, PanelState::Fetching);
    assert_eq!(ids(&rig.take_runs()), ["q"]);
    assert_eq!(rig.status(&a, "p").state, PanelState::Untrusted);
}

#[test]
fn a_newer_run_supersedes_and_a_stale_result_is_discarded() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    let generation = rig.refresh(&a, "p").unwrap();
    assert_eq!(generation, first.generation + 1);
    let second = rig.take_runs().remove(0);
    assert_eq!(second.generation, generation);
    rig.finish(&first);
    let status = rig.status(&a, "p");
    let run = status.run.unwrap();
    assert!(run.last.is_none() && run.last_good.is_none());
    assert!(rig.sched.last_good(&a, "p").is_none());
    rig.finish(&second);
    let run = rig.status(&a, "p").run.unwrap();
    assert_eq!(run.last.unwrap().generation, generation);
    assert!(run.last_good.is_some());
}

#[test]
fn a_superseded_run_ending_after_a_newer_one_started_leaves_it_running() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    rig.refresh(&a, "p").unwrap();
    let second = rig.take_runs().remove(0);
    assert!(rig.status(&a, "p").run.unwrap().running);
    rig.finish(&first);
    let run = rig.status(&a, "p").run.unwrap();
    assert!(run.running, "the newer run is still in flight");
    assert_eq!(rig.status(&a, "p").state, PanelState::Fetching);
    rig.finish(&second);
    assert!(!rig.status(&a, "p").run.unwrap().running);
}

#[test]
fn manual_runs_only_on_request() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    rig.approve_all();
    let runs = rig.take_runs();
    assert_eq!(runs.len(), 1);
    rig.finish(&runs[0]);
    assert_eq!(rig.sched.next_deadline(), None);
    rig.tick(10_000_000);
    assert!(rig.runs.is_empty());
    rig.refresh(&a, "p").unwrap();
    assert_eq!(rig.take_runs().len(), 1);
}

#[test]
fn interval_reruns_on_its_period() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/tick", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    rig.now = 4_000;
    rig.finish(&first);
    assert_eq!(rig.sched.next_deadline(), Some(Millis(34_000)));
    rig.tick(33_999);
    assert!(rig.runs.is_empty());
    rig.tick(34_000);
    let second = rig.take_runs();
    assert_eq!(second.len(), 1);
    assert_eq!(rig.sched.next_deadline(), None);
    rig.now = 40_000;
    rig.finish(&second[0]);
    assert_eq!(rig.sched.next_deadline(), Some(Millis(70_000)));
}

#[test]
fn an_on_event_panel_arms_no_interval_timer() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/ev", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    rig.now = 4_000;
    rig.finish(&first);
    assert_eq!(rig.sched.next_deadline(), None);
    rig.tick(10_000_000);
    assert!(rig.runs.is_empty());
    assert_eq!(rig.status(&a, "p").state, PanelState::Validated);
    let generation = rig.refresh(&a, "p").unwrap();
    let runs = rig.take_runs();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].generation, generation);
    rig.finish(&runs[0]);
    assert_eq!(rig.sched.next_deadline(), None);
}

#[test]
fn an_approval_runs_the_panel_at_once() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    assert!(rig.runs.is_empty());
    rig.approve_all();
    assert_eq!(rig.runs.len(), 1);
    assert_eq!(rig.status(&a, "p").state, PanelState::Fetching);
}

#[test]
fn a_setting_change_refreshes_affected_panels_once_coalesced() {
    let mut rig = Rig::new(limits(1, 1, 64));
    let proj = |v: &str| settings_text(json!({"jira.project": v}));
    let a = rig.open_with("/work/a", Some(&proj("PROJ")), None);
    rig.panels(
        &a,
        &[
            ("0", "jira@1/list", NONE),
            ("a", "jira@1/proj", NONE),
            ("b", "jira@1/proj", NONE),
            ("plain", "jira@1/list", NONE),
        ],
    );
    rig.approve_all();
    rig.drain_runs();
    rig.settings_file(&a, Some(&proj("OTHER")));
    rig.approve_all();
    rig.drain_runs();
    rig.refresh(&a, "0").unwrap();
    let blocker = rig.take_runs().remove(0);
    assert_eq!(blocker.panel, "0");
    rig.settings_file(&a, Some(&proj("PROJ")));
    rig.settings_file(&a, Some(&proj("OTHER")));
    rig.settings_file(&a, Some(&proj("PROJ")));
    assert!(rig.status(&a, "a").run.unwrap().queued);
    assert!(rig.status(&a, "b").run.unwrap().queued);
    assert!(!rig.status(&a, "plain").run.unwrap().queued);
    rig.finish(&blocker);
    let rest = rig.drain_runs();
    assert_eq!(ids(&rest), ["a", "b"]);
}

#[test]
fn a_panel_that_returns_to_the_same_approved_manifest_runs_again() {
    let mut rig = Rig::new(spec());
    let proj = |v: &str| settings_text(json!({"jira.project": v}));
    let a = rig.open_with("/work/a", Some(&proj("PROJ")), None);
    rig.panels(&a, &[("p", "jira@1/proj", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    rig.finish(&first);
    rig.settings_file(&a, Some(&proj("NEW")));
    assert!(rig.runs.is_empty());
    rig.settings_file(&a, Some(&proj("PROJ")));
    assert_eq!(rig.take_runs().len(), 1);
    // The same through a lockfile mismatch that gets fixed.
    let b = rig.open("/work/b");
    rig.panels(&b, &[("t", "jira@1/tick", NONE)]);
    rig.approve_all();
    let initial = rig.take_runs().remove(0);
    rig.finish(&initial);
    let pinned =
        json!({"version": 1, "plugins": {"jira": {"release": "1.9.0", "hash": "b".repeat(64)}}});
    rig.lock_file(&b, Some(&pinned.to_string()));
    assert!(rig.runs.is_empty());
    assert_eq!(rig.sched.next_deadline(), None);
    rig.lock_file(&b, None);
    let again = rig.take_runs();
    assert_eq!(again.len(), 1);
    rig.now = 9_000;
    rig.finish(&again[0]);
    assert_eq!(rig.sched.next_deadline(), Some(Millis(39_000)));
    rig.tick(38_999);
    assert!(rig.runs.is_empty());
    // And through an unusable settings file that gets fixed.
    rig.settings_file(&a, Some("{"));
    assert!(rig.runs.is_empty());
    rig.settings_file(&a, Some(&proj("PROJ")));
    assert_eq!(rig.take_runs().len(), 1);
}

#[test]
fn unaffected_panels_dont_refresh() {
    let mut rig = Rig::new(spec());
    let a = rig.open_with(
        "/work/a",
        Some(&settings_text(json!({"jira.project": "PROJ"}))),
        None,
    );
    let list = [("p", "jira@1/proj", NONE), ("q", "jira@1/list", NONE)];
    rig.panels(&a, &list);
    rig.approve_all();
    rig.drain_runs();
    rig.panels(&a, &list);
    rig.settings_file(
        &a,
        Some(&settings_text(
            json!({"jira.project": "PROJ", "other.key": "x"}),
        )),
    );
    rig.sync_trust();
    assert!(rig.runs.is_empty());
    rig.lock_file(&a, None);
    assert!(rig.runs.is_empty());
}

#[test]
fn one_initial_load_per_panel_after_a_start_admitted_last() {
    let mut first = Rig::new(limits(1, 1, 64));
    let a = first.open("/work/a");
    let list = [
        ("a", "jira@1/list", NONE),
        ("b", "jira@1/list", NONE),
        ("c", "jira@1/list", NONE),
    ];
    first.panels(&a, &list);
    first.approve_all();
    // A restart: a new scheduler over the same trust, nothing remembered but the approvals.
    let mut rig = Rig::new(limits(1, 1, 64));
    rig.trust = first.trust;
    rig.sync_trust();
    let a = rig.open("/work/a");
    rig.panels(&a, &list);
    assert_eq!(ids(&rig.runs), ["a"]);
    let started = rig.take_runs();
    rig.refresh(&a, "c").unwrap();
    rig.finish(&started[0]);
    // The jump goes first; the initial loads come last, one each.
    let rest = rig.drain_runs();
    assert_eq!(ids(&rest), ["c", "b"]);
    rig.tick(1_000_000);
    assert!(rig.runs.is_empty());
}

#[test]
fn past_64_runs_are_deferred_and_each_still_runs_at_production_limits() {
    let mut rig = Rig::new(SchedulerSettings::production());
    let a = rig.open("/work/a");
    let names: Vec<String> = (0..70).map(|n| format!("p{n:02}")).collect();
    let list: Vec<(&str, &str, Params<'_>)> = names
        .iter()
        .map(|n| (n.as_str(), "jira@1/list", NONE))
        .collect();
    rig.panels(&a, &list);
    rig.approve_all();
    // Three run (the space's permits), 64 wait in the queue and the other three are deferred.
    assert_eq!(rig.runs.len(), 3);
    let statuses = rig.sched.statuses(&a, Millis(rig.now));
    let deferred = statuses
        .iter()
        .filter(|s| s.run.as_ref().unwrap().deferred)
        .count();
    assert_eq!(deferred, 3);
    assert!(statuses.iter().all(|s| s.state == PanelState::Fetching));
    let done = rig.drain_runs();
    let mut seen = ids(&done);
    seen.sort();
    assert_eq!(seen, names);
    for name in &names {
        assert!(rig.status(&a, name).run.unwrap().last.is_some());
    }
}

#[test]
fn every_runnable_panel_without_a_last_run_has_a_run_pending() {
    // Rig::step asserts both invariants after every input of this scenario.
    let mut rig = Rig::new(limits(1, 1, 3));
    let a = rig.open_with(
        "/work/a",
        Some(&settings_text(json!({"jira.project": "P"}))),
        None,
    );
    let b = rig.open("/work/b");
    let names: Vec<String> = (0..6).map(|n| format!("p{n}")).collect();
    let mut list: Vec<(&str, &str, Params<'_>)> = names
        .iter()
        .map(|n| (n.as_str(), "jira@1/list", NONE))
        .collect();
    list.push(("s", "jira@1/proj", NONE));
    rig.panels(&a, &list);
    rig.panels(&b, &[("t", "jira@1/tick", NONE)]);
    rig.approve_all();
    let mut guard = 0;
    while !rig.runs.is_empty() && guard < 100 {
        guard += 1;
        let order = rig.runs.remove(0);
        if guard % 4 == 0 {
            rig.busy(&order);
            rig.tick(rig.now + 1_000);
            continue;
        }
        if guard % 5 == 0 {
            let _ = rig.refresh(&a, "p3");
        }
        rig.now += 100;
        rig.finish_with(
            &order,
            if guard % 3 == 0 {
                failed_result(1)
            } else {
                ok_result("x", 1)
            },
        );
    }
    assert!(rig.runs.is_empty());
    for status in rig.sched.statuses(&a, Millis(rig.now)) {
        assert!(status.run.unwrap().last.is_some(), "{} ran", status.panel);
    }
}

#[test]
fn the_host_and_space_caps_hold() {
    let mut rig = Rig::new(spec());
    let spaces: Vec<SpaceId> = ["/w/a", "/w/b", "/w/c", "/w/d"]
        .iter()
        .map(|p| rig.open(p))
        .collect();
    let names: Vec<String> = (0..5).map(|n| format!("p{n}")).collect();
    for s in &spaces {
        let list: Vec<(&str, &str, Params<'_>)> = names
            .iter()
            .map(|n| (n.as_str(), "jira@1/list", NONE))
            .collect();
        rig.panels(s, &list);
    }
    rig.approve_all();
    let mut flying = rig.take_runs();
    let mut total = flying.len();
    assert_eq!(total, 20 - 12);
    assert_eq!(flying.len(), SPEC_HOST_RUNS);
    while !flying.is_empty() {
        let mut per_space: BTreeMap<String, usize> = BTreeMap::new();
        for order in &flying {
            *per_space.entry(order.space.0.clone()).or_default() += 1;
        }
        assert!(per_space.values().all(|n| *n <= SPEC_SPACE_RUNS));
        assert!(flying.len() <= SPEC_HOST_RUNS);
        let order = flying.remove(0);
        rig.finish(&order);
        let more = rig.take_runs();
        total += more.len();
        flying.extend(more);
    }
    assert_eq!(total, 20);
}

#[test]
fn round_robin_across_spaces() {
    let mut rig = Rig::new(limits(1, 1, 64));
    let a = rig.open("/w/a");
    let b = rig.open("/w/b");
    let list = [
        ("1", "jira@1/list", NONE),
        ("2", "jira@1/list", NONE),
        ("3", "jira@1/list", NONE),
    ];
    rig.panels(&a, &list);
    rig.panels(&b, &list);
    rig.approve_all();
    let order = rig.drain_runs();
    let spaces: Vec<&str> = order.iter().map(|o| o.space.0.as_str()).collect();
    assert_eq!(spaces, ["/w/a", "/w/b", "/w/a", "/w/b", "/w/a", "/w/b"]);
}

#[test]
fn jumps_go_first_initial_goes_last() {
    let mut rig = Rig::new(limits(1, 1, 64));
    let a = rig.open("/work/a");
    rig.panels(
        &a,
        &[
            ("0", "jira@1/list", NONE),
            ("i", "jira@1/list", NONE),
            ("j", "jira@1/list", NONE),
        ],
    );
    rig.approve_all();
    assert_eq!(ids(&rig.runs), ["0"]);
    let blocker = rig.take_runs().remove(0);
    rig.refresh(&a, "j").unwrap();
    rig.finish(&blocker);
    assert_eq!(ids(&rig.drain_runs()), ["j", "i"]);
}

#[test]
fn past_64_the_oldest_lowest_priority_run_is_deferred() {
    let mut rig = Rig::new(limits(0, 1, 64));
    let a = rig.open("/work/a");
    let names: Vec<String> = (0..66).map(|n| format!("p{n:02}")).collect();
    let list: Vec<(&str, &str, Params<'_>)> = names
        .iter()
        .map(|n| (n.as_str(), "jira@1/list", NONE))
        .collect();
    rig.panels(&a, &list);
    rig.approve_all();
    let deferred: Vec<String> = rig
        .sched
        .statuses(&a, Millis(rig.now))
        .into_iter()
        .filter(|s| s.run.as_ref().unwrap().deferred)
        .map(|s| s.panel)
        .collect();
    assert_eq!(deferred, ["p00", "p01"]);
    assert!(rig.runs.is_empty());
}

#[test]
fn a_deferred_jump_refreshed_again_keeps_its_place_and_runs_first() {
    let mut rig = Rig::new(limits(1, 1, 64));
    let a = rig.open("/work/a");
    let names: Vec<String> = (0..65).map(|n| format!("p{n:02}")).collect();
    let mut list: Vec<(&str, &str, Params<'_>)> = names
        .iter()
        .map(|n| (n.as_str(), "jira@1/list", NONE))
        .collect();
    list.insert(0, ("0", "jira@1/list", NONE));
    rig.panels(&a, &list);
    rig.approve_all();
    let first = rig.take_runs();
    assert_eq!(first.len(), 1);
    for name in &names {
        rig.refresh(&a, name).unwrap();
    }
    let deferred = |rig: &Rig| -> Vec<String> {
        rig.sched
            .statuses(&a, Millis(rig.now))
            .into_iter()
            .filter(|s| s.run.as_ref().unwrap().deferred)
            .map(|s| s.panel)
            .collect()
    };
    assert!(deferred(&rig).contains(&"p00".to_owned()));
    // Asked for again, it keeps its place: one run waits, the oldest of the jumps, and a
    // deferred run waits at its own priority, so it goes first.
    rig.refresh(&a, "p00").unwrap();
    rig.sched.queue_consistency().unwrap();
    let status = rig.status(&a, "p00");
    let run = status.run.as_ref().unwrap();
    assert!(run.queued != run.deferred, "{run:?}");
    rig.finish(&first[0]);
    assert_eq!(ids(&rig.runs), ["p00"]);
    let done = rig.drain_runs();
    assert!(ids(&done).contains(&"p00".to_owned()));
}

#[test]
fn every_admission_path_keeps_flags_and_lists_in_step() {
    // Rig::step checks queue_consistency() after each input below.
    let mut rig = Rig::new(limits(1, 1, 2));
    let proj = |v: &str| settings_text(json!({"jira.project": v}));
    let a = rig.open_with("/work/a", Some(&proj("A")), None);
    let list = [
        ("0", "jira@1/list", NONE),
        ("s1", "jira@1/proj", NONE),
        ("s2", "jira@1/proj", NONE),
        ("t", "jira@1/tick", NONE),
        ("m", "jira@1/list", NONE),
    ];
    rig.panels(&a, &list);
    rig.approve_all();
    // initial while running, queued, deferred and idle.
    let running = rig.take_runs().remove(0);
    for id in ["0", "s1", "s2", "t", "m", "m", "s2"] {
        let _ = rig.refresh(&a, id);
    }
    // a setting change and an approval while panels are queued or deferred.
    rig.settings_file(&a, Some(&proj("B")));
    rig.approve_all();
    rig.settings_file(&a, Some(&proj("A")));
    // a busy push-back and its refill.
    rig.busy(&running);
    rig.tick(rig.now + 1_000);
    // a manifest change.
    rig.panels(
        &a,
        &[
            ("0", "jira@1/list", NONE),
            ("s1", "jira@1/proj", &[("limit", json!(5))]),
        ],
    );
    rig.approve_all();
    let mut guard = 0;
    while !rig.runs.is_empty() && guard < 100 {
        guard += 1;
        let order = rig.runs.remove(0);
        rig.now += 40_000;
        rig.finish(&order);
        rig.tick(rig.now);
    }
}

#[test]
fn jumps_cant_starve_lower_priorities() {
    let mut rig = Rig::new(limits(1, 1, 64));
    let a = rig.open("/work/a");
    rig.panels(
        &a,
        &[
            ("0", "jira@1/list", NONE),
            ("a", "jira@1/list", NONE),
            ("b", "jira@1/list", NONE),
            ("j", "jira@1/list", NONE),
        ],
    );
    rig.approve_all();
    let mut order = Vec::new();
    let mut running = rig.take_runs().remove(0);
    order.push(running.panel.clone());
    assert_eq!(JUMP_STREAK_MAX, 3);
    rig.refresh(&a, "j").unwrap();
    for _ in 0..8 {
        rig.finish(&running);
        let Some(next) = rig.take_runs().into_iter().next() else {
            break;
        };
        order.push(next.panel.clone());
        if next.panel == "j" {
            rig.refresh(&a, "j").unwrap();
        }
        running = next;
    }
    assert_eq!(order[..9], ["0", "j", "j", "j", "a", "j", "j", "j", "b"]);
}

#[test]
fn an_engine_busy_answer_requeues_after_a_second() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    rig.now = 5_000;
    rig.busy(&first);
    assert_eq!(rig.status(&a, "p").state, PanelState::Fetching);
    assert!(!rig.status(&a, "p").run.unwrap().running);
    assert_eq!(rig.sched.next_deadline(), Some(Millis(6_000)));
    rig.tick(5_999);
    assert!(rig.runs.is_empty());
    rig.tick(6_000);
    let again = rig.take_runs();
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].generation, first.generation);
    assert_ne!(again[0].ticket, first.ticket);
}

#[test]
fn engine_busy_for_a_stale_or_requeued_run_requeues_nothing() {
    let mut rig = Rig::new(limits(1, 1, 64));
    let a = rig.open("/work/a");
    rig.panels(
        &a,
        &[("p", "jira@1/list", NONE), ("q", "jira@1/list", NONE)],
    );
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    assert_eq!(first.panel, "p");
    // Requeued: a newer request is already waiting.
    rig.refresh(&a, "p").unwrap();
    rig.busy(&first);
    assert!(!rig.status(&a, "p").run.unwrap().running);
    rig.tick(rig.now + 1_000);
    let runs = rig.take_runs();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].panel, "p", "queued once, not twice");
    // Stale: the panel was removed.
    rig.panels(&a, &[("q", "jira@1/list", NONE)]);
    rig.busy(&runs[0]);
    rig.tick(rig.now + 1_000);
    assert_eq!(ids(&rig.take_runs()), ["q"]);
    // An unknown ticket changes nothing.
    rig.sched
        .apply_engine_busy(RunTicket(9_999), Millis(rig.now));
    rig.step();
}

#[test]
fn an_engine_busy_push_back_keeps_the_queue_within_64() {
    let mut rig = Rig::new(limits(1, 1, 64));
    let a = rig.open("/work/a");
    let names: Vec<String> = (0..65).map(|n| format!("p{n:02}")).collect();
    let list: Vec<(&str, &str, Params<'_>)> = names
        .iter()
        .map(|n| (n.as_str(), "jira@1/list", NONE))
        .collect();
    rig.panels(&a, &list);
    rig.approve_all();
    let running = rig.take_runs().remove(0);
    let queued = |rig: &Rig| {
        rig.sched
            .statuses(&a, Millis(rig.now))
            .iter()
            .filter(|s| s.run.as_ref().unwrap().queued)
            .count()
    };
    assert_eq!(queued(&rig), 64);
    rig.busy(&running);
    assert_eq!(queued(&rig), 64);
    let deferred = rig
        .sched
        .statuses(&a, Millis(rig.now))
        .iter()
        .filter(|s| s.run.as_ref().unwrap().deferred)
        .count();
    assert_eq!(deferred, 1);
}

#[test]
fn production_limits_follow_the_engine() {
    let settings = SchedulerSettings::production();
    assert_eq!(ENGINE_CONCURRENCY, LOADER_WORKERS);
    assert_eq!(ENGINE_CONCURRENCY, 4);
    assert_eq!(settings.limits.host_permits, 4);
    assert_eq!(settings.limits.space_permits, 3);
    assert_eq!(settings.limits.queue_max, 64);
    assert_eq!(settings.limits.results_max_bytes, 134_217_728);
    assert_eq!(settings.timing.busy_retry_ms, 1_000);
    assert_eq!((SPEC_HOST_RUNS, SPEC_SPACE_RUNS), (8, 3));
}

/// How many of `runs` are in `space`.
fn in_space(runs: &[RunOrder], space: &SpaceId) -> usize {
    runs.iter().filter(|order| order.space == *space).count()
}

#[test]
fn production_runs_up_to_four_at_once_across_spaces() {
    let mut rig = Rig::new(SchedulerSettings::production());
    let spaces: Vec<SpaceId> = ["/work/a", "/work/b", "/work/c"]
        .iter()
        .map(|path| rig.open(path))
        .collect();
    let list = [
        ("p1", "jira@1/list", NONE),
        ("p2", "jira@1/list", NONE),
        ("p3", "jira@1/list", NONE),
    ];
    for space in &spaces {
        rig.panels(space, &list);
    }
    rig.approve_all();
    // Nine runs are wanted: four start, from more than one space, at most three in any one.
    assert_eq!(rig.runs.len(), 4, "{:?}", ids(&rig.runs));
    assert!(spaces.iter().filter(|s| in_space(&rig.runs, s) > 0).count() > 1);
    let mut ran = 0;
    while !rig.runs.is_empty() {
        assert!(rig.runs.len() <= 4);
        for space in &spaces {
            assert!(in_space(&rig.runs, space) <= 3, "{:?}", ids(&rig.runs));
        }
        let order = rig.runs.remove(0);
        rig.finish(&order);
        ran += 1;
        // A freed permit is taken at once while runs wait.
        assert_eq!(rig.runs.len(), (9 - ran).min(4));
    }
    assert_eq!(ran, 9);
    for space in &spaces {
        for (id, _, _) in &list {
            assert!(rig.status(space, id).run.unwrap().last.is_some(), "{id}");
        }
    }
}

#[test]
fn production_holds_one_space_to_three_runs() {
    let mut rig = Rig::new(SchedulerSettings::production());
    let a = rig.open("/work/a");
    let names: Vec<String> = (0..6).map(|n| format!("p{n}")).collect();
    let list: Vec<(&str, &str, Params<'_>)> = names
        .iter()
        .map(|n| (n.as_str(), "jira@1/list", NONE))
        .collect();
    rig.panels(&a, &list);
    rig.approve_all();
    // A host permit is free, but the space has three in flight.
    assert_eq!(rig.runs.len(), 3, "{:?}", ids(&rig.runs));
    let first = rig.runs.remove(0);
    rig.finish(&first);
    assert_eq!(rig.runs.len(), 3, "{:?}", ids(&rig.runs));
    // Another space takes the fourth host permit beside them.
    let b = rig.open("/work/b");
    rig.panels(&b, &[("q", "jira@1/list", NONE)]);
    rig.approve_all();
    assert_eq!(rig.runs.len(), 4, "{:?}", ids(&rig.runs));
    assert_eq!(in_space(&rig.runs, &a), 3);
    assert_eq!(in_space(&rig.runs, &b), 1);
    // A's other five and B's one.
    let done = rig.drain_runs();
    assert_eq!(done.len(), names.len());
}

#[test]
fn an_invalidated_run_in_flight_is_withdrawn_once_and_its_skip_frees_its_permits() {
    let mut rig = Rig::new(SchedulerSettings::production());
    let a = rig.open("/work/a");
    let b = rig.open("/work/b");
    let list = [
        ("p1", "jira@1/list", NONE),
        ("p2", "jira@1/list", NONE),
        ("p3", "jira@1/list", NONE),
    ];
    rig.panels(&a, &list);
    rig.panels(&b, &list);
    rig.approve_all();
    // Two runs of each space are in flight, and one of each waits.
    assert_eq!(rig.runs.len(), 4);
    assert_eq!((in_space(&rig.runs, &a), in_space(&rig.runs, &b)), (2, 2));
    assert!(rig.cancels().is_empty());
    // A's lockfile now pins another hash: A's runs are withdrawn, B's aren't.
    rig.sched.space_file_changed(&a, SpaceFile::Lock);
    rig.step();
    rig.lock_file(&a, Some(&lock_text_for(&"0".repeat(64))));
    let in_a: Vec<RunTicket> = rig
        .runs
        .iter()
        .filter(|order| order.space == a)
        .map(|order| order.ticket)
        .collect();
    assert_eq!(rig.cancels(), in_a);
    // Each is withdrawn once, however often the effects are drained.
    rig.tick(rig.now + 1);
    assert!(rig.cancels().is_empty());
    // A skipped run frees its permits once: B's waiting run takes the host permit.
    let withdrawn: Vec<RunOrder> = rig.runs.iter().filter(|o| o.space == a).cloned().collect();
    rig.runs.retain(|order| order.space != a);
    rig.skip(&withdrawn[0]);
    assert_eq!(rig.runs.len(), 3, "{:?}", ids(&rig.runs));
    assert_eq!(in_space(&rig.runs, &b), 3);
    rig.skip(&withdrawn[0]);
    rig.finish(&withdrawn[0]);
    rig.skip(&withdrawn[1]);
    assert_eq!(rig.runs.len(), 3, "a second answer frees nothing");
    // Neither left a result, and B's runs still count.
    for (id, _, _) in &list {
        let run = rig.status(&a, id).run;
        assert!(run.and_then(|run| run.last).is_none(), "{id}");
    }
    rig.drain_runs();
    for (id, _, _) in &list {
        assert!(rig.status(&b, id).run.unwrap().last.is_some(), "{id}");
    }
    assert!(rig.cancels().is_empty());
}

/// Two spaces of three list panels each at the production limits: two runs of each are in
/// flight and one of each waits.
fn two_busy_spaces(rig: &mut Rig) -> (SpaceId, SpaceId) {
    let a = rig.open("/work/a");
    let b = rig.open("/work/b");
    let list = [
        ("p1", "jira@1/list", NONE),
        ("p2", "jira@1/list", NONE),
        ("p3", "jira@1/list", NONE),
    ];
    rig.panels(&a, &list);
    rig.panels(&b, &list);
    rig.approve_all();
    assert_eq!((in_space(&rig.runs, &a), in_space(&rig.runs, &b)), (2, 2));
    assert!(rig.cancels().is_empty());
    (a, b)
}

#[test]
fn a_known_change_withdraws_the_spaces_runs_and_requeues_them_for_after_the_read() {
    let mut rig = Rig::new(SchedulerSettings::production());
    let (a, b) = two_busy_spaces(&mut rig);
    let in_a: Vec<RunOrder> = rig.runs.iter().filter(|o| o.space == a).cloned().collect();
    rig.sched.space_file_changed(&a, SpaceFile::Settings);
    rig.step();
    // Only A's runs are withdrawn, at once, before the read lands.
    let tickets: Vec<RunTicket> = in_a.iter().map(|order| order.ticket).collect();
    assert_eq!(rig.cancels(), tickets);
    rig.sched.space_file_changed(&a, SpaceFile::Lock);
    rig.step();
    assert!(rig.cancels().is_empty(), "each is withdrawn once");
    // The engine hadn't started them: their permits come back and B's waiting run starts.
    rig.runs.retain(|order| order.space != a);
    for order in &in_a {
        rig.skip(order);
    }
    assert_eq!(in_space(&rig.runs, &b), 3);
    assert_eq!(
        in_space(&rig.runs, &a),
        0,
        "nothing of A starts during the read"
    );
    for order in &in_a {
        let run = rig.status(&a, &order.panel).run.unwrap();
        assert!(run.queued && run.last.is_none(), "{}: {run:?}", order.panel);
    }
    // Both reads land unchanged: the withdrawn runs go again, each once, in their old order.
    rig.settings_file(&a, None);
    rig.lock_file(&a, None);
    let mut ran: Vec<String> = Vec::new();
    while !rig.runs.is_empty() {
        let order = rig.runs.remove(0);
        if order.space == a {
            ran.push(order.panel.clone());
        }
        rig.finish(&order);
    }
    ran.sort();
    assert_eq!(ran, ["p1", "p2", "p3"]);
    for id in ["p1", "p2", "p3"] {
        assert!(rig.status(&a, id).run.unwrap().last.is_some(), "{id}");
    }
}

#[test]
fn a_known_change_withdraws_the_spaces_runs_before_it_asks_for_the_read() {
    let mut rig = Rig::new(SchedulerSettings::production());
    let (a, _) = two_busy_spaces(&mut rig);
    rig.other.clear();
    rig.sched.space_file_changed(&a, SpaceFile::Lock);
    rig.step();
    let in_a: Vec<RunTicket> = rig
        .runs
        .iter()
        .filter(|order| order.space == a)
        .map(|order| order.ticket)
        .collect();
    let mut expected: Vec<SchedulerEffect> = in_a
        .iter()
        .map(|ticket| SchedulerEffect::Cancel(*ticket))
        .collect();
    expected.push(SchedulerEffect::ReadSpaceFile {
        space: a.clone(),
        file: SpaceFile::Lock,
    });
    assert_eq!(rig.other, expected);
}

#[test]
fn a_known_change_that_invalidates_never_runs_the_withdrawn_runs() {
    let mut rig = Rig::new(SchedulerSettings::production());
    let (a, _) = two_busy_spaces(&mut rig);
    let in_a: Vec<RunOrder> = rig.runs.iter().filter(|o| o.space == a).cloned().collect();
    rig.sched.space_file_changed(&a, SpaceFile::Lock);
    rig.step();
    assert_eq!(rig.cancels().len(), 2);
    rig.runs.retain(|order| order.space != a);
    // One had started and finishes before the read lands; the other is skipped.
    rig.finish(&in_a[0]);
    rig.skip(&in_a[1]);
    rig.lock_file(&a, Some(&lock_text_for(&"0".repeat(64))));
    while !rig.runs.is_empty() {
        let order = rig.runs.remove(0);
        assert_ne!(order.space, a, "a run of the mismatched space started");
        rig.finish(&order);
    }
    let skipped = rig.status(&a, &in_a[1].panel);
    assert_eq!(skipped.state, PanelState::Failed);
    assert!(skipped.run.and_then(|run| run.last).is_none());
}

#[test]
fn a_superseded_run_in_flight_is_withdrawn_and_the_new_one_runs() {
    let mut rig = Rig::new(SchedulerSettings::production());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    let generation = rig.refresh(&a, "p").unwrap();
    assert_eq!(rig.cancels(), [first.ticket]);
    let second = rig.take_runs().remove(0);
    assert_eq!(second.generation, generation);
    rig.skip(&first);
    rig.finish(&second);
    let last = rig.status(&a, "p").run.unwrap().last.unwrap();
    assert_eq!(last.generation, generation);
    assert!(rig.cancels().is_empty());
}

#[test]
fn the_last_good_result_survives_a_failure_marked_failed() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    rig.finish(&first);
    let good = rig.status(&a, "p").run.unwrap().last_good.unwrap();
    assert_eq!(good.mark.as_str(), "current");
    rig.refresh(&a, "p").unwrap();
    let second = rig.take_runs().remove(0);
    assert_eq!(
        rig.status(&a, "p")
            .run
            .unwrap()
            .last_good
            .unwrap()
            .mark
            .as_str(),
        "stale"
    );
    rig.finish_with(&second, failed_result(2));
    let status = rig.status(&a, "p");
    assert_eq!(status.state, PanelState::Failed);
    let run = status.run.unwrap();
    assert_eq!(run.last.unwrap().code.as_deref(), Some("loader_error"));
    assert_eq!(run.last_good.unwrap().mark.as_str(), "failed");
    assert!(rig.sched.last_good(&a, "p").is_some());
}

#[test]
fn the_last_good_is_hidden_when_the_manifest_changes() {
    let mut rig = Rig::new(spec());
    let proj = |v: &str| settings_text(json!({"jira.project": v}));
    let a = rig.open_with("/work/a", Some(&proj("A")), None);
    rig.panels(&a, &[("p", "jira@1/proj", NONE)]);
    rig.approve_all();
    rig.drain_runs();
    assert!(rig.sched.last_good(&a, "p").is_some());
    rig.settings_file(&a, Some(&proj("B")));
    assert!(rig.sched.last_good(&a, "p").is_none());
    assert!(rig.status(&a, "p").run.unwrap().last_good.is_none());
    rig.approve_all();
    let order = rig.take_runs();
    rig.finish(&order[0]);
    assert!(rig.sched.last_good(&a, "p").is_some());
    rig.trust
        .break_plugin(&rig.plugin_hash.clone(), "files changed");
    rig.sync_trust();
    assert!(rig.sched.last_good(&a, "p").is_none());
    assert_eq!(
        rig.status(&a, "p").problem.unwrap().code,
        ProblemCode::PluginUnavailable
    );
}

#[test]
fn last_good_results_stay_within_256_mib() {
    let mut settings = spec();
    settings.limits.results_max_bytes = 100;
    let mut rig = Rig::new(settings);
    let a = rig.open("/work/a");
    rig.panels(
        &a,
        &[
            ("p1", "jira@1/list", NONE),
            ("p2", "jira@1/list", NONE),
            ("p3", "jira@1/list", NONE),
        ],
    );
    rig.approve_all();
    let runs = rig.take_runs();
    let text = "x".repeat(40);
    for (n, order) in runs.iter().enumerate() {
        rig.now = 10 + n as u64;
        rig.finish_with(order, ok_result(&text, 1));
    }
    let held: Vec<&str> = ["p1", "p2", "p3"]
        .into_iter()
        .filter(|id| rig.sched.last_good(&a, id).is_some())
        .collect();
    assert_eq!(held, ["p2", "p3"]);
    assert_eq!(RESULTS_MAX_BYTES, 128 * 1024 * 1024);
}

#[test]
fn a_result_gets_an_id_a_hash_and_the_as_of_of_its_run() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(
        &a,
        &[("p", "jira@1/list", NONE), ("q", "jira@1/list", NONE)],
    );
    rig.approve_all();
    let runs = rig.take_runs();
    rig.finish_with(&runs[0], ok_result("[]", 70));
    let mut unreadable = ok_result("[]", 80);
    unreadable.as_of_unix_ms = None;
    rig.finish_with(&runs[1], unreadable);

    let first = rig.sched.last_good(&a, &runs[0].panel).unwrap();
    let second = rig.sched.last_good(&a, &runs[1].panel).unwrap();
    assert_eq!((first.result_id, second.result_id), (1, 2));
    assert_eq!((first.as_of_unix_ms, second.as_of_unix_ms), (70, 80));
    assert_eq!(first.descriptor_hash, descriptor_hash(&first.descriptor));
    assert_eq!(first.descriptor_hash.len(), 64);
    assert_eq!(first.descriptor.record_type.name(), "combine/issue@1");
}

#[test]
fn result_ids_are_never_reused() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    rig.finish(&first);
    assert_eq!(rig.sched.last_good(&a, "p").unwrap().result_id, 1);
    rig.refresh(&a, "p").unwrap();
    let second = rig.take_runs().remove(0);
    rig.finish(&second);
    assert_eq!(rig.sched.last_good(&a, "p").unwrap().result_id, 2);

    // Removing the panel and adding it again starts no id over.
    rig.panels(&a, &[]);
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    let third = rig.take_runs().remove(0);
    rig.finish(&third);
    assert_eq!(rig.sched.last_good(&a, "p").unwrap().result_id, 3);

    assert_eq!(rig.sched.current_result(&a, "p", 3).unwrap().result_id, 3);
    for old in [1, 2, 4] {
        assert_eq!(
            rig.sched.current_result(&a, "p", old).unwrap_err(),
            ResultRefusal::Gone
        );
    }
    assert_eq!(
        rig.sched.current_result(&a, "ghost", 3).unwrap_err(),
        ResultRefusal::NotPluginPanel
    );
}

#[test]
fn announcements_change_only_with_what_a_client_is_shown() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/tick", NONE)]);
    assert_eq!(rig.sched.take_wire_changes(), std::slice::from_ref(&a));
    let untrusted = &rig.sched.announcements(&a)["p"];
    assert_eq!(untrusted.state, PanelState::Untrusted);
    assert_eq!(untrusted.error.as_ref().unwrap().0, "untrusted");
    assert_eq!(untrusted.reference, "jira@1/tick");
    assert!(untrusted.manifest_hash.is_some() && untrusted.result.is_none());
    assert!(rig.sched.take_wire_changes().is_empty());

    rig.approve_all();
    assert_eq!(rig.sched.take_wire_changes(), std::slice::from_ref(&a));
    let running = &rig.sched.announcements(&a)["p"];
    assert_eq!(
        (running.state, running.error.clone()),
        (PanelState::Validating, None)
    );
    assert!(rig.sched.take_wire_changes().is_empty());

    let run = rig.take_runs().remove(0);
    rig.finish_with(&run, ok_result("[]", 77));
    assert_eq!(rig.sched.take_wire_changes(), std::slice::from_ref(&a));
    let done = &rig.sched.announcements(&a)["p"];
    assert_eq!(done.state, PanelState::Validated);
    let result = done.result.as_ref().unwrap();
    assert_eq!((result.result_id, result.bytes), (1, 2));
    assert_eq!((result.records, result.errors), (1, 0));
    assert_eq!(result.record_type, "combine/issue@1");
    assert_eq!((result.as_of_unix_ms, result.finished_unix_ms), (77, 77));
    assert!(!result.records_capped && !result.failed);

    // Being queued or running, a pause and a tick are not shown.
    rig.tick(2_000);
    rig.refresh(&a, "p").unwrap();
    rig.tick(3_000);
    assert!(rig.sched.take_wire_changes().is_empty());
    rig.finish_with(&rig.runs[0].clone(), ok_result("[]", 90));
    assert_eq!(rig.sched.take_wire_changes(), std::slice::from_ref(&a));
    assert_eq!(
        rig.sched.announcements(&a)["p"]
            .result
            .as_ref()
            .unwrap()
            .result_id,
        2
    );
}

#[test]
fn a_failed_run_marks_the_kept_result_failed_in_the_announcement() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    rig.finish(&first);
    rig.sched.take_wire_changes();
    rig.refresh(&a, "p").unwrap();
    let second = rig.take_runs().remove(0);
    rig.finish_with(&second, failed_result(2));

    assert_eq!(rig.sched.take_wire_changes(), std::slice::from_ref(&a));
    let failed = &rig.sched.announcements(&a)["p"];
    assert_eq!(failed.state, PanelState::Failed);
    assert_eq!(
        failed.error,
        Some(("loader_error".to_owned(), "the loader failed".to_owned()))
    );
    let result = failed.result.as_ref().unwrap();
    assert_eq!(result.result_id, 1);
    assert!(result.failed);
}

#[test]
fn revocation_a_manifest_change_and_eviction_clear_the_announcement() {
    let proj = |v: &str| settings_text(json!({"jira.project": v}));
    let mut rig = Rig::new(spec());
    let a = rig.open_with("/work/a", Some(&proj("A")), None);
    rig.panels(&a, &[("p", "jira@1/proj", NONE)]);
    rig.approve_all();
    rig.drain_runs();
    assert!(rig.sched.announcements(&a)["p"].result.is_some());
    rig.sched.take_wire_changes();

    rig.settings_file(&a, Some(&proj("B")));
    assert_eq!(rig.sched.take_wire_changes(), std::slice::from_ref(&a));
    let changed = &rig.sched.announcements(&a)["p"];
    assert_eq!(changed.state, PanelState::Untrusted);
    assert!(changed.result.is_none());

    rig.approve_all();
    rig.drain_runs();
    assert!(rig.sched.announcements(&a)["p"].result.is_some());
    rig.sched.take_wire_changes();
    rig.trust
        .break_plugin(&rig.plugin_hash.clone(), "files changed");
    rig.sync_trust();
    assert_eq!(rig.sched.take_wire_changes(), std::slice::from_ref(&a));
    let revoked = &rig.sched.announcements(&a)["p"];
    assert_eq!(revoked.state, PanelState::Failed);
    assert_eq!(revoked.error.as_ref().unwrap().0, "plugin_unavailable");
    assert!(revoked.result.is_none());

    // An eviction clears the evicted panel's announcement, in its space.
    let mut settings = spec();
    settings.limits.results_max_bytes = 100;
    let mut rig = Rig::new(settings);
    let b = rig.open("/work/b");
    let c = rig.open("/work/c");
    rig.panels(&b, &[("p", "jira@1/list", NONE)]);
    rig.panels(&c, &[("q", "jira@1/list", NONE)]);
    rig.approve_all();
    let runs = rig.take_runs();
    let text = "x".repeat(60);
    rig.now = 10;
    rig.finish_with(&runs[0], ok_result(&text, 1));
    rig.now = 20;
    rig.sched.take_wire_changes();
    rig.finish_with(&runs[1], ok_result(&text, 1));
    let mut changed = rig.sched.take_wire_changes();
    changed.sort();
    assert_eq!(changed, [b.clone(), c.clone()]);
    assert!(rig.sched.announcements(&b)["p"].result.is_none());
    assert!(rig.sched.announcements(&c)["q"].result.is_some());
}

#[test]
fn the_wire_state_never_shows_a_queued_or_running_run() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    rig.approve_all();
    assert_eq!(rig.status(&a, "p").state, PanelState::Fetching);
    assert_eq!(
        rig.sched.announcements(&a)["p"].state,
        PanelState::Validating
    );
    let run = rig.take_runs().remove(0);
    rig.finish(&run);
    rig.refresh(&a, "p").unwrap();
    assert_eq!(rig.status(&a, "p").state, PanelState::Fetching);
    assert_eq!(
        rig.sched.announcements(&a)["p"].state,
        PanelState::Validated
    );
    assert_eq!(
        rig.sched.announcements(&a)["p"].policy,
        Some(combined::model::RefreshPolicy::Manual)
    );
}

#[test]
fn a_user_approval_names_the_manifest_and_the_settings_it_read() {
    let proj = settings_text(json!({"jira.project": "PROJ"}));
    let mut rig = Rig::new(spec());
    let a = rig.open_with("/work/a", Some(&proj), None);
    rig.panels(
        &a,
        &[
            ("p", "jira@1/proj", NONE),
            ("q", "jira@1/proj", NONE),
            ("l", "jira@1/list", NONE),
        ],
    );
    let view = rig.sched.execution_manifest(&a, "p").unwrap();
    assert!(!view.approved);
    assert_eq!(view.unapproved, ["jira.project"]);
    assert_eq!(view.also, ["q"]);
    assert_eq!(view.params.len(), 2);
    assert_eq!(
        rig.sched.execution_manifest(&a, "l").unwrap().also,
        Vec::<String>::new()
    );
    assert_eq!(
        rig.status(&a, "p").trust.unwrap().manifest,
        view.text,
        "the text the CLI shows"
    );

    let wall = 123;
    let Ok(UserApproval::Record(approval)) = rig.sched.user_approval(&a, "p", &view.hash, wall)
    else {
        panic!("expected an approval to write");
    };
    assert_eq!(approval.origin, Origin::User);
    assert_eq!(
        (
            approval.hash.as_str(),
            approval.panel.as_str(),
            approval.at_ms
        ),
        (view.hash.as_str(), "p", wall)
    );
    assert_eq!(approval.space, "/work/a");
    assert_eq!(approval.settings.get("jira.project"), Some(&json!("PROJ")));

    assert_eq!(
        rig.sched.user_approval(&a, "p", &"0".repeat(64), wall),
        Err(ApproveRefusal::Changed)
    );
    assert_eq!(
        rig.sched.user_approval(&a, "ghost", &view.hash, wall),
        Err(ApproveRefusal::NotPluginPanel)
    );
    assert_eq!(
        rig.sched.execution_manifest(&a, "ghost"),
        Err(ManifestRefusal::NotPluginPanel)
    );

    rig.approve_all();
    assert_eq!(
        rig.sched.user_approval(&a, "p", &view.hash, wall),
        Ok(UserApproval::Already)
    );
    let approved = rig.sched.execution_manifest(&a, "p").unwrap();
    assert!(approved.approved && approved.unapproved.is_empty());
}

#[test]
fn a_panel_with_no_manifest_says_why() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("g", "ghost@1/list", NONE)]);
    let refusal = rig.sched.execution_manifest(&a, "g").unwrap_err();
    let ManifestRefusal::NoManifest(why) = refusal else {
        panic!("{refusal:?}");
    };
    assert_eq!(why, rig.status(&a, "g").problem.unwrap().message);
    assert_eq!(
        rig.sched.user_approval(&a, "g", &"0".repeat(64), 1),
        Err(ApproveRefusal::NoManifest(why))
    );
}

#[test]
fn a_removed_panel_drops_its_queue_entry_and_result() {
    let mut rig = Rig::new(limits(1, 1, 64));
    let a = rig.open("/work/a");
    rig.panels(
        &a,
        &[
            ("p", "jira@1/list", NONE),
            ("q", "jira@1/list", NONE),
            ("r", "jira@1/list", NONE),
        ],
    );
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    assert_eq!(first.panel, "p");
    rig.finish(&first);
    let second = rig.take_runs().remove(0);
    assert!(rig.sched.last_good(&a, "p").is_some());
    rig.panels(&a, &[("q", "jira@1/list", NONE)]);
    assert!(rig.sched.last_good(&a, "p").is_none());
    assert_eq!(rig.sched.statuses(&a, Millis(rig.now)).len(), 1);
    assert_eq!(second.panel, "q");
    rig.finish(&second);
    assert!(rig.runs.is_empty(), "r's queue entry went with it");
    // The result of a removed panel's run is dropped when it arrives.
    rig.panels(
        &a,
        &[("q", "jira@1/list", NONE), ("z", "jira@1/list", NONE)],
    );
    let z = rig.take_runs();
    assert_eq!(ids(&z), ["z"]);
    rig.panels(&a, &[("q", "jira@1/list", NONE)]);
    rig.finish(&z[0]);
    assert!(rig.sched.last_good(&a, "z").is_none());
}

fn approvals_recorded(rig: &Rig) -> usize {
    rig.other
        .iter()
        .filter(|effect| matches!(effect, SchedulerEffect::RecordApproval(_)))
        .count()
}

fn reads_asked(rig: &mut Rig, space: &SpaceId, file: SpaceFile) -> usize {
    let asked = rig
        .other
        .iter()
        .filter(|effect| {
            matches!(effect, SchedulerEffect::ReadSpaceFile { space: s, file: f }
                if s == space && *f == file)
        })
        .count();
    rig.other.clear();
    asked
}

#[test]
fn a_known_space_file_change_holds_new_runs_until_its_last_read_lands() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(
        &a,
        &[("p", "jira@1/list", NONE), ("t", "jira@1/tick", NONE)],
    );
    rig.approve_all();
    for order in rig.take_runs() {
        rig.finish(&order);
    }
    for file in [SpaceFile::Lock, SpaceFile::Settings] {
        rig.other.clear();
        // The change is known and its read is held: no refresh, interval run or queued run may
        // start with the file as it was.
        rig.sched.space_file_changed(&a, file);
        rig.step();
        assert_eq!(reads_asked(&mut rig, &a, file), 1);
        rig.refresh(&a, "p").unwrap();
        rig.tick(rig.now + 60_000);
        assert!(rig.runs.is_empty(), "{file:?}: {:?}", ids(&rig.runs));
        assert!(rig.status(&a, "t").run.unwrap().queued);
        // Another change while the read is held: its answer is not the last one.
        rig.sched.space_file_changed(&a, file);
        rig.step();
        let answer = |rig: &mut Rig| match file {
            SpaceFile::Lock => rig.lock_file(&a, None),
            SpaceFile::Settings => rig.settings_file(&a, None),
        };
        answer(&mut rig);
        assert_eq!(reads_asked(&mut rig, &a, file), 1);
        assert!(rig.runs.is_empty(), "{file:?}: {:?}", ids(&rig.runs));
        // The last read lands: the runs start, with the file as it is now.
        answer(&mut rig);
        let started = rig.take_runs();
        let mut names = ids(&started);
        names.sort();
        assert_eq!(names, ["p", "t"], "{file:?}");
        for order in &started {
            rig.finish(order);
        }
    }
}

#[test]
fn a_blocked_first_evaluation_consumes_the_create_mark() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/proj", NONE)]);
    let hash = rig.plugin_hash.clone();
    rig.sched
        .mark_agent_created(&a, "p", rig.revision, &hash, Millis(rig.now), rig.wall);
    rig.step();
    let status = rig.status(&a, "p");
    assert_eq!(status.problem.unwrap().code, ProblemCode::InvalidParams);
    // The user approves the value for another panel of the space, and the setting appears at the
    // panel's unchanged revision: the create approved nothing, so nothing approves it now.
    rig.trust.approve(
        &"c".repeat(64),
        &a.0,
        "other",
        BTreeMap::from([("jira.project".to_owned(), json!("PROJ"))]),
    );
    rig.sync_trust();
    rig.settings_file(&a, Some(&settings_text(json!({"jira.project": "PROJ"}))));
    let status = rig.status(&a, "p");
    assert_eq!(status.state, PanelState::Untrusted);
    assert_eq!(approvals_recorded(&rig), 0);
    assert!(rig.runs.is_empty(), "{:?}", ids(&rig.runs));
}

/// Runs the one run in flight for 9 s, admits what fell due, finishes it, and returns it.
fn nine_seconds(rig: &mut Rig) -> RunOrder {
    assert_eq!(rig.runs.len(), 1, "{:?}", ids(&rig.runs));
    let order = rig.runs.remove(0);
    rig.tick(rig.now + 9_000);
    rig.finish(&order);
    order
}

#[test]
fn an_initial_load_gets_a_turn_among_sustained_interval_runs() {
    let mut rig = Rig::new(one_permit());
    let a = rig.open("/work/a");
    let ticks = [
        ("t1", "jira@1/tick", NONE),
        ("t2", "jira@1/tick", NONE),
        ("t3", "jira@1/tick", NONE),
        ("t4", "jira@1/tick", NONE),
        ("t5", "jira@1/tick", NONE),
    ];
    rig.panels(&a, &ticks);
    rig.approve_all();
    // Five 30 s panels with 9 s runs: there is always an interval run waiting.
    for _ in 0..20 {
        nine_seconds(&mut rig);
    }
    let mut with_manual = ticks.to_vec();
    with_manual.push(("m", "jira@1/list", NONE));
    rig.panels(&a, &with_manual);
    rig.approve_all();
    assert!(rig.status(&a, "m").run.unwrap().queued);
    let mut before = Vec::new();
    loop {
        let order = nine_seconds(&mut rig);
        if rig.runs.first().is_some_and(|next| next.panel == "m") {
            break;
        }
        before.push(order.panel);
        assert!(before.len() < 30, "m never ran: {before:?}");
    }
    // At most three other runs end before it starts.
    assert!(before.len() <= JUMP_STREAK_MAX as usize, "{before:?}");
}

#[test]
fn a_deferred_initial_load_gets_a_turn_among_sustained_refreshes() {
    let mut rig = Rig::new(one_permit());
    let a = rig.open("/work/a");
    let names: Vec<String> = (0..65).map(|n| format!("p{n:02}")).collect();
    let list: Vec<(&str, &str, Params<'_>)> = names
        .iter()
        .map(|n| (n.as_str(), "jira@1/list", NONE))
        .collect();
    rig.panels(&a, &list);
    rig.approve_all();
    rig.drain_runs();
    // One refresh runs and 64 wait: the queue is full of jumps.
    for name in &names {
        rig.refresh(&a, name).unwrap();
    }
    assert_eq!(rig.runs.len(), 1);
    let mut with_new = list.clone();
    with_new.push(("m", "jira@1/list", NONE));
    rig.panels(&a, &with_new);
    rig.approve_all();
    assert!(rig.status(&a, "m").run.unwrap().deferred);
    let mut before = Vec::new();
    loop {
        let order = rig.runs.remove(0);
        rig.finish(&order);
        if rig.runs.first().is_some_and(|next| next.panel == "m") {
            break;
        }
        // Each run is asked for again at once, so 64 jumps stay queued.
        rig.refresh(&a, &order.panel).unwrap();
        before.push(order.panel);
        assert!(before.len() < 200, "m never ran");
    }
    assert!(before.len() <= JUMP_STREAK_MAX as usize, "{before:?}");
}

#[test]
fn an_interval_turn_rotates_its_own_spaces_whatever_the_jumps_do() {
    let mut rig = Rig::new(one_permit());
    let a = rig.open("/work/a");
    let b = rig.open("/work/b");
    rig.panels(
        &a,
        &[("m", "jira@1/list", NONE), ("ta", "jira@1/tick", NONE)],
    );
    rig.panels(
        &b,
        &[("tb1", "jira@1/tick", NONE), ("tb2", "jira@1/tick", NONE)],
    );
    rig.approve_all();
    let mut ran: BTreeMap<String, usize> = BTreeMap::new();
    for step in 0..120 {
        // The manual panel in A is asked for again and again, so a jump in A always waits.
        rig.refresh(&a, "m").unwrap();
        let order = nine_seconds(&mut rig);
        if step >= 40 {
            *ran.entry(order.panel.clone()).or_default() += 1;
        }
    }
    for id in ["ta", "tb1", "tb2"] {
        assert!(ran.get(id).copied().unwrap_or(0) >= 3, "{id}: {ran:?}");
    }
}

/// 64 queued jumps in `a` and B's refresh `b` deferred behind them, with `b` running: the first
/// part of both deferred-jump replays.
fn defer_b_behind_jumps_in_a(rig: &mut Rig, a: &SpaceId, b: &SpaceId, names: &[String]) {
    rig.refresh(b, "b").unwrap();
    for name in names {
        rig.refresh(a, name).unwrap();
    }
    let status = rig.status(b, "b");
    assert!(status.run.as_ref().unwrap().deferred, "{status:?}");
}

#[test]
fn a_ready_deferred_jump_runs_while_another_space_waits_for_its_read() {
    let mut rig = Rig::new(one_permit());
    let a = rig.open("/work/a");
    let b = rig.open("/work/b");
    let names: Vec<String> = (0..64).map(|n| format!("a{n:02}")).collect();
    let list: Vec<(&str, &str, Params<'_>)> = names
        .iter()
        .map(|n| (n.as_str(), "jira@1/list", NONE))
        .collect();
    rig.panels(&a, &list);
    rig.panels(&b, &[("b", "jira@1/list", NONE)]);
    rig.approve_all();
    rig.drain_runs();
    rig.refresh(&b, "b").unwrap();
    let running = rig.take_runs();
    assert_eq!(ids(&running), ["b"]);
    defer_b_behind_jumps_in_a(&mut rig, &a, &b, &names);
    // A's lockfile is read again and the read is held: A can't run, B can.
    rig.sched.space_file_changed(&a, SpaceFile::Lock);
    rig.step();
    rig.finish(&running[0]);
    assert_eq!(ids(&rig.runs), ["b"], "the engine is idle with B ready");
    // With A's queued panels gone, nothing is left behind either.
    let b_run = rig.take_runs();
    rig.panels(&a, &[]);
    rig.finish(&b_run[0]);
    assert!(rig.runs.is_empty());
    assert!(rig.sched.statuses(&b, Millis(rig.now)).iter().all(|s| {
        let run = s.run.as_ref().unwrap();
        !run.queued && !run.deferred
    }));
}

#[test]
fn a_ready_deferred_jump_goes_ahead_of_initial_loads() {
    let mut rig = Rig::new(one_permit());
    let a = rig.open("/work/a");
    let b = rig.open("/work/b");
    let names: Vec<String> = (0..64).map(|n| format!("a{n:02}")).collect();
    let list: Vec<(&str, &str, Params<'_>)> = names
        .iter()
        .map(|n| (n.as_str(), "jira@1/list", NONE))
        .collect();
    rig.panels(&a, &list);
    rig.approve_all();
    rig.drain_runs();
    // B's initial load runs: no turn is due when it ends.
    rig.panels(&b, &[("b", "jira@1/list", NONE)]);
    rig.approve_all();
    let running = rig.take_runs();
    assert_eq!(ids(&running), ["b"]);
    defer_b_behind_jumps_in_a(&mut rig, &a, &b, &names);
    // A's queued panels are replaced by 64 new ones with an approved manifest: initial loads.
    let fresh: Vec<String> = (0..64).map(|n| format!("n{n:02}")).collect();
    let list: Vec<(&str, &str, Params<'_>)> = fresh
        .iter()
        .map(|n| (n.as_str(), "jira@1/list", NONE))
        .collect();
    rig.panels(&a, &list);
    rig.finish(&running[0]);
    assert_eq!(ids(&rig.runs), ["b"]);
}

#[test]
fn a_superseded_file_read_changes_nothing() {
    let mut rig = Rig::new(SchedulerSettings::production());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/list", NONE)]);
    rig.approve_all();
    rig.drain_runs();
    assert!(rig.sched.last_good(&a, "p").is_some());
    rig.sched.space_file_changed(&a, SpaceFile::Lock);
    rig.sched.space_file_changed(&a, SpaceFile::Lock);
    rig.step();
    // The first answer is already superseded: it must not reach the panel.
    rig.lock_file(&a, Some("{"));
    // Another input arrives before the last lockfile answer.
    rig.sched.space_file_changed(&a, SpaceFile::Settings);
    rig.step();
    rig.settings_file(&a, None);
    let status = rig.status(&a, "p");
    assert_eq!(status.problem, None, "{status:?}");
    assert!(rig.sched.last_good(&a, "p").is_some());
    // The last answer is the file as it was: nothing to run again.
    rig.lock_file(&a, None);
    assert!(rig.runs.is_empty(), "{:?}", ids(&rig.runs));
    assert!(rig.sched.last_good(&a, "p").is_some());
}

/// A rig with `list` panels (`id`, panel type) of space `/work/a`, approved, their initial runs
/// finished and the space's event cursor anchored: the next event is a new one.
fn armed(settings: SchedulerSettings, list: &[(&str, &str)]) -> (Rig, SpaceId) {
    let mut rig = Rig::new(settings);
    let a = rig.open("/work/a");
    let panels: Vec<(&str, String, Params<'static>)> = list
        .iter()
        .map(|(id, kind)| (*id, format!("jira@1/{kind}"), NONE))
        .collect();
    let refs: Vec<(&str, &str, Params<'_>)> = panels
        .iter()
        .map(|(id, reference, params)| (*id, reference.as_str(), *params))
        .collect();
    rig.panels(&a, &refs);
    rig.approve_all();
    rig.drain_runs();
    rig.pull();
    (rig, a)
}

fn generation(rig: &Rig, space: &SpaceId, id: &str) -> u64 {
    rig.status(space, id).run.unwrap().generation
}

fn dropped(rig: &Rig, space: &SpaceId, id: &str) -> u32 {
    rig.status(space, id).run.unwrap().dropped
}

#[test]
fn a_matching_event_admits_a_jump_with_its_envelope() {
    let (mut rig, a) = armed(spec(), &[("p", "ev")]);
    let before = generation(&rig, &a, "p");
    rig.now = 5_000;
    rig.finished(&a);
    rig.pull();
    let runs = rig.take_runs();
    assert_eq!(runs.len(), 1);
    let order = &runs[0];
    let event = rig.bus.event(&a, 1).unwrap();
    let trigger = order
        .trigger
        .as_ref()
        .expect("an event run carries its event");
    assert_eq!(trigger.cursor, rig.head(&a).unwrap());
    assert_eq!(trigger.cursor.seq, event.seq);
    assert_eq!(trigger.topic, "terminal.finished");
    assert_eq!(trigger.provenance, Provenance::Backend);
    assert_eq!(&*trigger.envelope, event.to_json().as_str());
    assert_eq!(trigger.coalesced, 0);
    assert_eq!(&*order.declared, ["terminal.*".to_owned()]);
    assert_eq!(order.recent_through, rig.head(&a));
    assert_eq!(order.generation, before + 1);
    assert!(rig.cancels().is_empty());
}

#[test]
fn a_non_matching_event_starts_nothing() {
    let (mut rig, a) = armed(spec(), &[("p", "ev"), ("m", "list")]);
    let before = generation(&rig, &a, "p");
    rig.closed(&a);
    rig.emit(&a, "agent/build", r#"{"n":1}"#);
    rig.pull();
    assert!(rig.runs.is_empty());
    assert_eq!(generation(&rig, &a, "p"), before);
    assert_eq!(dropped(&rig, &a, "p"), 0);
    assert_eq!(rig.sched.next_deadline(), None);
}

#[test]
fn a_built_in_event_matches_a_prefix_trigger() {
    let (mut rig, a) = armed(spec(), &[("e", "ev"), ("n", "pn")]);
    rig.publish(
        &a,
        BuiltIn::TerminalLost {
            terminal: TermId("t1".to_owned()),
        },
    );
    rig.pull();
    assert_eq!(ids(&rig.take_runs()), ["e"]);
    rig.closed(&a);
    rig.pull();
    let runs = rig.take_runs();
    assert_eq!(ids(&runs), ["n"]);
    assert_eq!(runs[0].trigger.as_ref().unwrap().topic, "panel.closed");
    assert_eq!(
        runs[0].trigger.as_ref().unwrap().provenance,
        Provenance::Daemon
    );
}

#[test]
fn an_event_while_queued_deferred_or_running_is_dropped_without_a_generation_bump_or_cancel() {
    // One permit and a queue of one, so a panel can be running, queued or deferred.
    let (mut rig, a) = armed(
        limits(1, 1, 1),
        &[("x", "list"), ("y", "list"), ("e", "ev")],
    );

    // Running.
    rig.finished(&a);
    rig.pull();
    let first = rig.take_runs().remove(0);
    assert_eq!(first.panel, "e");
    let running = generation(&rig, &a, "e");
    rig.finished(&a);
    rig.finished(&a);
    rig.pull();
    assert!(rig.runs.is_empty());
    assert_eq!(generation(&rig, &a, "e"), running);
    assert_eq!(dropped(&rig, &a, "e"), 2);
    assert!(rig.status(&a, "e").run.unwrap().running);
    assert!(rig.cancels().is_empty());
    rig.finish(&first);

    // Queued: another panel holds the one permit.
    rig.refresh(&a, "x").unwrap();
    let held = rig.take_runs().remove(0);
    rig.finished(&a);
    rig.pull();
    let status = rig.status(&a, "e").run.unwrap();
    assert!(status.queued);
    let queued = status.generation;
    rig.finished(&a);
    rig.pull();
    assert_eq!(generation(&rig, &a, "e"), queued);
    assert_eq!(dropped(&rig, &a, "e"), 3);
    assert!(rig.cancels().is_empty());

    // Deferred: a newer run of another panel pushes the queue's oldest past its limit of one.
    rig.refresh(&a, "y").unwrap();
    let status = rig.status(&a, "e").run.unwrap();
    assert!(status.deferred && !status.queued);
    let deferred = status.generation;
    rig.finished(&a);
    rig.pull();
    assert_eq!(generation(&rig, &a, "e"), deferred);
    assert_eq!(dropped(&rig, &a, "e"), 4);
    assert!(rig.cancels().is_empty());

    // The held run goes on, and the event run it waited for still has its first event and
    // counts every drop since the last event run started.
    rig.finish(&held);
    let runs = rig.drain_runs();
    let event_run = runs.iter().find(|order| order.panel == "e").unwrap();
    assert_eq!(event_run.trigger.as_ref().unwrap().coalesced, 4);
}

#[test]
fn agent_and_automatic_events_in_the_gap_are_dropped() {
    let (mut rig, a) = armed(spec(), &[("g", "ag"), ("n", "pn")]);
    rig.now = 10_000;
    rig.emit(&a, "agent/build", r#"{"n":1}"#);
    rig.rendered(&a);
    rig.pull();
    let runs = rig.take_runs();
    assert_eq!(ids(&runs), ["g", "n"]);
    rig.now = 10_100;
    for order in &runs {
        rig.finish(order);
    }
    for at in [10_500, EVENT_RUN_GAP_MS + 10_000 - 1] {
        rig.now = at;
        rig.emit(&a, "agent/build", r#"{"n":2}"#);
        rig.rendered(&a);
        rig.pull();
        assert!(rig.runs.is_empty(), "an event at {at} started a run");
    }
    assert_eq!(dropped(&rig, &a, "g"), 2);
    assert_eq!(dropped(&rig, &a, "n"), 2);
    // The gap is over exactly 2,000 ms after the start.
    rig.now = 10_000 + EVENT_RUN_GAP_MS;
    rig.emit(&a, "agent/build", r#"{"n":3}"#);
    rig.rendered(&a);
    rig.pull();
    let runs = rig.take_runs();
    assert_eq!(ids(&runs), ["g", "n"]);
    for order in &runs {
        assert_eq!(order.trigger.as_ref().unwrap().coalesced, 2);
    }
}

#[test]
fn gesture_backend_and_daemon_events_ignore_the_gap() {
    // No built-in is a `gesture` event on the bus, so the gap's other side is the backend and
    // the daemon: neither is held to it, and a drop is only for a pending panel.
    let (mut rig, a) = armed(spec(), &[("e", "ev"), ("n", "pn")]);
    rig.now = 10_000;
    rig.finished(&a);
    rig.closed(&a);
    rig.pull();
    let runs = rig.take_runs();
    assert_eq!(ids(&runs), ["e", "n"]);
    for order in &runs {
        rig.finish(order);
    }
    rig.now = 10_001;
    rig.finished(&a);
    rig.closed(&a);
    rig.pull();
    let runs = rig.take_runs();
    assert_eq!(ids(&runs), ["e", "n"]);
    assert_eq!(
        runs[0].trigger.as_ref().unwrap().provenance,
        Provenance::Backend
    );
    assert_eq!(
        runs[1].trigger.as_ref().unwrap().provenance,
        Provenance::Daemon
    );
    assert_eq!(dropped(&rig, &a, "e"), 0);
    assert_eq!(dropped(&rig, &a, "n"), 0);
}

#[test]
fn coalesced_counts_the_drops_since_the_previous_event_run_started() {
    let (mut rig, a) = armed(spec(), &[("e", "ev")]);
    rig.finished(&a);
    rig.pull();
    let first = rig.take_runs().remove(0);
    assert_eq!(first.trigger.as_ref().unwrap().coalesced, 0);
    for _ in 0..3 {
        rig.finished(&a);
    }
    rig.pull();
    assert_eq!(dropped(&rig, &a, "e"), 3);
    rig.finish(&first);
    rig.finished(&a);
    rig.pull();
    let second = rig.take_runs().remove(0);
    assert_eq!(second.trigger.as_ref().unwrap().coalesced, 3);
    assert_eq!(dropped(&rig, &a, "e"), 0);
    rig.finish(&second);
    rig.finished(&a);
    rig.pull();
    let third = rig.take_runs().remove(0);
    assert_eq!(third.trigger.as_ref().unwrap().coalesced, 0);
}

#[test]
fn an_event_run_pushed_back_or_skipped_keeps_its_trigger() {
    let (mut rig, a) = armed(spec(), &[("e", "ev")]);
    rig.now = 5_000;
    rig.finished(&a);
    rig.pull();
    let first = rig.take_runs().remove(0);
    let trigger = first.trigger.clone().unwrap();

    // The engine is busy: the run goes back after the retry delay, with its event, and an
    // event meanwhile is a drop that its next start counts.
    rig.busy(&first);
    rig.finished(&a);
    rig.pull();
    assert!(rig.runs.is_empty());
    rig.tick(6_000);
    let second = rig.take_runs().remove(0);
    let again = second.trigger.clone().unwrap();
    assert_eq!(again.cursor, trigger.cursor);
    assert_eq!(again.envelope, trigger.envelope);
    assert_eq!(again.coalesced, 1);

    // A known change to the space's files withdraws it; the skip puts it back with its event.
    rig.now = 7_000;
    rig.sched.space_file_changed(&a, SpaceFile::Settings);
    rig.step();
    assert_eq!(rig.cancels(), [second.ticket]);
    rig.skip(&second);
    rig.settings_file(&a, None);
    let third = rig.take_runs().remove(0);
    let kept = third.trigger.unwrap();
    assert_eq!(kept.cursor, trigger.cursor);
    assert_eq!(kept.coalesced, 1);
}

#[test]
fn the_initial_load_and_refresh_have_no_trigger() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/ev", NONE)]);
    rig.approve_all();
    let initial = rig.take_runs().remove(0);
    assert!(initial.trigger.is_none());
    assert_eq!(initial.recent_through, None);
    assert_eq!(&*initial.declared, ["terminal.*".to_owned()]);
    rig.finish(&initial);
    assert_eq!(rig.status(&a, "p").run.unwrap().last.unwrap().event, None);
    rig.pull();
    rig.finished(&a);
    rig.pull();
    let event_run = rig.take_runs().remove(0);
    rig.finish(&event_run);
    rig.refresh(&a, "p").unwrap();
    let refreshed = rig.take_runs().remove(0);
    assert!(refreshed.trigger.is_none());
    assert_eq!(refreshed.recent_through, rig.head(&a));
    assert_eq!(dropped(&rig, &a, "p"), 0);
}

#[test]
fn a_request_merging_with_a_queued_event_run_keeps_its_trigger() {
    let (mut rig, a) = armed(limits(1, 1, QUEUE_MAX), &[("x", "list"), ("e", "ev")]);
    rig.refresh(&a, "x").unwrap();
    let held = rig.take_runs().remove(0);
    rig.finished(&a);
    rig.pull();
    assert!(rig.status(&a, "e").run.unwrap().queued);
    rig.refresh(&a, "e").unwrap();
    rig.finish(&held);
    let order = rig.take_runs().remove(0);
    assert_eq!(order.panel, "e");
    assert_eq!(order.trigger.unwrap().cursor.seq, 1);
}

#[test]
fn an_on_event_panel_runs_nothing_on_its_own_after_an_event_run() {
    let (mut rig, a) = armed(spec(), &[("e", "ev")]);
    rig.finished(&a);
    rig.pull();
    let run = rig.take_runs().remove(0);
    rig.now = 9_000;
    rig.finish(&run);
    assert_eq!(rig.sched.next_deadline(), None);
    rig.tick(10_000_000);
    assert!(rig.runs.is_empty());
}

#[test]
fn last_and_last_good_carry_event_and_recent_through() {
    let (mut rig, a) = armed(spec(), &[("e", "ev")]);
    rig.finished(&a);
    rig.pull();
    let first = rig.take_runs().remove(0);
    let one = rig.head(&a);
    rig.finish(&first);
    let run = rig.status(&a, "e").run.unwrap();
    let last = run.last.unwrap();
    assert_eq!(last.event, one);
    assert_eq!(last.recent_through, one);
    let good = run.last_good.unwrap();
    assert_eq!(good.event, one);
    assert_eq!(good.recent_through, one);
    let kept = rig.sched.last_good(&a, "e").unwrap();
    assert_eq!((kept.event, kept.recent_through), (one, one));

    // A failed second event run replaces `last` and leaves the last good result alone.
    rig.finished(&a);
    rig.pull();
    let second = rig.take_runs().remove(0);
    let two = rig.head(&a);
    assert_ne!(one, two);
    rig.finish_with(&second, failed_result(rig.wall));
    let run = rig.status(&a, "e").run.unwrap();
    let last = run.last.unwrap();
    assert_eq!((last.event, last.recent_through), (two, two));
    assert_eq!(run.last_good.unwrap().event, one);

    // A request has no event, and sees the ring up to its dispatch.
    rig.closed(&a);
    rig.pull();
    rig.refresh(&a, "e").unwrap();
    let third = rig.take_runs().remove(0);
    rig.finish(&third);
    let last = rig.status(&a, "e").run.unwrap().last.unwrap();
    assert_eq!(last.event, None);
    assert_eq!(last.recent_through, rig.head(&a));
    assert!(last.recent_through.unwrap().seq > two.unwrap().seq);
}

#[test]
fn the_stale_mark_follows_the_drops_of_an_on_event_panel() {
    let (mut rig, a) = armed(spec(), &[("e", "ev")]);
    rig.finished(&a);
    rig.pull();
    let first = rig.take_runs().remove(0);
    rig.finish(&first);
    let mark = |rig: &Rig| rig.status(&a, "e").run.unwrap().last_good.unwrap().mark;
    assert_eq!(mark(&rig).as_str(), "current");
    rig.finished(&a);
    rig.pull();
    let second = rig.take_runs().remove(0);
    rig.finished(&a);
    rig.pull();
    assert_eq!(mark(&rig).as_str(), "stale");
    rig.finish(&second);
    assert_eq!(mark(&rig).as_str(), "stale");
    rig.finished(&a);
    rig.pull();
    let third = rig.take_runs().remove(0);
    rig.finish(&third);
    assert_eq!(mark(&rig).as_str(), "current");
}

#[test]
fn an_agent_payload_failing_the_trigger_schema_at_the_pull_is_skipped_and_not_counted() {
    let (mut rig, a) = armed(spec(), &[("g", "ag")]);
    rig.emit(&a, "agent/build", r#"{"q":1}"#);
    rig.pull();
    assert!(rig.runs.is_empty());
    assert_eq!(dropped(&rig, &a, "g"), 0);
    rig.now = 100;
    rig.emit(&a, "agent/build", r#"{"n":4}"#);
    rig.pull();
    assert_eq!(ids(&rig.take_runs()), ["g"]);
}

#[test]
fn check_payload_refuses_with_the_first_failing_panel_in_byte_order() {
    let (rig, a) = armed(spec(), &[("b", "ag"), ("a", "agm"), ("c", "ev")]);
    let refused = |payload: &str| rig.sched.check_payload(&a, "agent/build", payload);
    let rejection = refused(r#"{"q":1}"#).unwrap_err();
    assert_eq!(rejection.panel, "a");
    assert_eq!(rejection.topic, "agent/build");
    assert!(rejection
        .message()
        .starts_with(r#"the payload fails panel "a"'s trigger on agent/build: "#));
    assert_eq!(refused(r#"{"m":1}"#).unwrap_err().panel, "b");
    assert_eq!(refused(r#"{"n":1}"#).unwrap_err().panel, "a");
    assert!(refused(r#"{"n":1,"m":1}"#).is_ok());
    assert!(rig
        .sched
        .check_payload(&a, "agent/other", r#"{"q":1}"#)
        .is_ok());
    assert!(rig
        .sched
        .check_payload(&space("/work/unknown"), "agent/build", r#"{"q":1}"#)
        .is_ok());
}

#[test]
fn untrusted_panels_are_not_in_the_trigger_table() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("g", "jira@1/ag", NONE), ("e", "jira@1/ev", NONE)]);
    rig.pull();
    assert_eq!(
        rig.status(&a, "g").problem.unwrap().code,
        ProblemCode::Untrusted
    );
    assert!(rig
        .sched
        .check_payload(&a, "agent/build", r#"{"q":1}"#)
        .is_ok());
    assert!(rig
        .sched
        .listened(&a, "terminal.finished")
        .panels
        .is_empty());
    assert!(rig.sched.trigger_schemas(&a, "agent/build").is_empty());
    rig.finished(&a);
    rig.pull();
    assert!(rig.runs.is_empty());
    assert_eq!(dropped(&rig, &a, "e"), 0);
    rig.approve_all();
    assert_eq!(rig.sched.trigger_schemas(&a, "agent/build").len(), 1);
    assert!(rig
        .sched
        .check_payload(&a, "agent/build", r#"{"q":1}"#)
        .is_err());
    assert_eq!(rig.sched.listened(&a, "terminal.finished").panels, ["e"]);
}

#[test]
fn listened_names_panels_and_loaders() {
    let (rig, a) = armed(
        spec(),
        &[
            ("p2", "ev"),
            ("p1", "ev"),
            ("p3", "pn"),
            ("p4", "list"),
            ("p5", "ag"),
            ("p6", "agm"),
        ],
    );
    let finished = rig.sched.listened(&a, "terminal.finished");
    assert_eq!(finished.panels, ["p1", "p2"]);
    assert_eq!(finished.loaders, ["jira@1/ev"]);
    let closed = rig.sched.listened(&a, "panel.closed");
    assert_eq!(closed.panels, ["p3"]);
    assert_eq!(closed.loaders, ["jira@1/pn"]);
    let agent = rig.sched.listened(&a, "agent/build");
    assert_eq!(agent.panels, ["p5", "p6"]);
    assert_eq!(agent.loaders, ["jira@1/ag", "jira@1/agm"]);
    assert!(rig.sched.listened(&a, "layout.changed").panels.is_empty());
    assert_eq!(rig.sched.trigger_schemas(&a, "agent/build").len(), 2);
    assert!(rig
        .sched
        .trigger_schemas(&a, "terminal.finished")
        .is_empty());
}

/// A small seeded generator for the simulation: the same seed gives the same run.
struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % n
    }
}

/// The most dispatches in a row, while a run of a priority may start, that serve other
/// priorities under the turn rule: 2 for a jump, 5 for an interval refresh (an initial turn, three
/// jumps, an initial turn) and 3 for an initial load. A space's oldest run of a priority goes
/// first and the spaces take turns per priority, so a run that may start goes within
/// (5 + 1) x spaces x panels per space dispatches.
const MOST_SKIPPED: usize = 5;

/// Each space's panels: ten manual, ten interval and five that read a space setting, so three
/// spaces hold more runs than the queue's 64, then one panel per event kind: `terminal.*`,
/// `agent/build` with a schema, and `panel.*`.
fn sim_panels() -> Vec<(String, &'static str)> {
    (0..28)
        .map(|n| match n {
            0..=9 => (format!("m{n:02}"), "jira@1/list"),
            10..=19 => (format!("t{n:02}"), "jira@1/tick"),
            20..=24 => (format!("p{n:02}"), "jira@1/proj"),
            25 => (format!("e{n:02}"), "jira@1/ev"),
            26 => (format!("g{n:02}"), "jira@1/ag"),
            _ => (format!("n{n:02}"), "jira@1/pn"),
        })
        .collect()
}

/// The first event panel's index in `sim_panels`, and how many there are.
const EVENT_PANELS: std::ops::Range<usize> = 25..28;

/// Whether the event panel `index` listens to `topic`.
fn sim_listens(index: usize, topic: &str) -> bool {
    match index {
        25 => topic.starts_with("terminal."),
        26 => topic == "agent/build",
        _ => topic.starts_with("panel."),
    }
}

/// What the simulation expects of one event panel's gate: the start of its last event run, the
/// drops since, and the event its last dispatch carried with the `coalesced` it had.
#[derive(Default)]
struct EventModel {
    last_start: Option<u64>,
    drops: u32,
    last: Option<(EventCursor, u32)>,
}

/// Runs the simulation; how many withdrawn runs the engine skipped, how many event runs started
/// and how many of those counted a drop.
fn simulate(settings: SchedulerSettings, seed: u64, steps: usize) -> (usize, usize, usize) {
    let limits = settings.limits;
    let mut rng = Lcg(seed);
    let mut rig = Rig::new(settings);
    let spaces: Vec<SpaceId> = ["/sim/a", "/sim/b", "/sim/c"]
        .iter()
        .map(|path| {
            rig.open_with(
                path,
                Some(&settings_text(json!({"jira.project": "P"}))),
                None,
            )
        })
        .collect();
    rig.other.clear();
    let all = sim_panels();
    let mut present: Vec<Vec<bool>> = spaces.iter().map(|_| vec![true; all.len()]).collect();
    let list_of = |present: &[bool]| -> Vec<(&str, &str, Params<'static>)> {
        all.iter()
            .zip(present)
            .filter(|(_, here)| **here)
            .map(|((id, reference), _)| (id.as_str(), *reference, NONE))
            .collect()
    };
    for (s, space) in spaces.iter().enumerate() {
        rig.panels(space, &list_of(&present[s]));
    }
    rig.approve_all();
    let lock_ok = lock_text_for(&rig.plugin_hash);
    let lock_bad = lock_text_for(&"0".repeat(64));
    let settings_texts = [
        Some(settings_text(json!({"jira.project": "P"}))),
        Some(settings_text(json!({"jira.project": "Q"}))),
        None,
        Some("{".to_owned()),
    ];
    let lock_texts = [None, Some(lock_ok), Some(lock_bad), Some("{".to_owned())];
    let mut disk: Vec<(Option<String>, Option<String>)> = spaces
        .iter()
        .map(|_| (settings_texts[0].clone(), None))
        .collect();
    let mut reads: Vec<(SpaceId, SpaceFile)> = Vec::new();
    let mut busy_until = 0u64;
    let mut withdrawn: std::collections::BTreeSet<RunTicket> = std::collections::BTreeSet::new();
    let mut skipped = 0;
    let (mut event_runs, mut coalescing) = (0, 0);
    let mut waited: BTreeMap<(SpaceId, String), (u64, usize)> = BTreeMap::new();
    let mut model: BTreeMap<(usize, usize), EventModel> = BTreeMap::new();
    rig.pull();
    let bound = (MOST_SKIPPED + 1) * spaces.len() * all.len();
    let fail = |step: usize, what: String| -> ! {
        panic!("seed {seed}, step {step}, limits {limits:?}: {what}")
    };
    for step in 0..steps {
        let waiting_before: BTreeMap<(SpaceId, String), u64> = spaces
            .iter()
            .flat_map(|space| {
                rig.sched
                    .statuses(space, Millis(rig.now))
                    .into_iter()
                    .filter_map(move |status| {
                        let run = status.run?;
                        (run.queued || run.deferred)
                            .then(|| ((space.clone(), status.panel), run.generation))
                    })
            })
            .collect();
        let in_flight_before = rig.runs.len();
        let tickets_before: std::collections::BTreeSet<RunTicket> =
            rig.runs.iter().map(|order| order.ticket).collect();
        let mut removed = 0;
        // An agent keeps asking for one panel of the first space, as a polling loop would.
        if rng.below(2) == 0 {
            let _ = rig.sched.refresh(&spaces[0], "m00", Millis(rig.now));
        }
        let s = rng.below(spaces.len());
        let space = spaces[s].clone();
        let action = rng.below(19);
        match action {
            14..=17 => {
                // An event of each provenance the bus has, some time after the last.
                rig.now += rng.below(3_000) as u64;
                let valid = rng.below(4) != 0;
                let (topic, provenance) = match action {
                    14 => {
                        rig.emit(
                            &space,
                            "agent/build",
                            if valid { r#"{"n":1}"# } else { r#"{"q":1}"# },
                        );
                        ("agent/build", Provenance::Agent)
                    }
                    15 => {
                        rig.finished(&space);
                        ("terminal.finished", Provenance::Backend)
                    }
                    16 => {
                        rig.rendered(&space);
                        ("panel.rendered", Provenance::Automatic)
                    }
                    _ => {
                        rig.closed(&space);
                        ("panel.closed", Provenance::Daemon)
                    }
                };
                let statuses = rig.sched.statuses(&space, Millis(rig.now));
                for index in EVENT_PANELS.filter(|index| sim_listens(*index, topic)) {
                    let id = &all[index].0;
                    let Some(status) = statuses.iter().find(|status| status.panel == *id) else {
                        continue;
                    };
                    let (Some(run), true) = (&status.run, status.problem.is_none()) else {
                        continue;
                    };
                    if status.trust.is_none() || (index == 26 && !valid) {
                        continue;
                    }
                    let pending = run.queued || run.deferred || run.running;
                    let entry = model.entry((s, index)).or_default();
                    let in_gap = matches!(provenance, Provenance::Agent | Provenance::Automatic)
                        && entry
                            .last_start
                            .is_some_and(|start| rig.now < start + EVENT_RUN_GAP_MS);
                    if pending || in_gap {
                        entry.drops += 1;
                    }
                }
                let generations = |rig: &Rig| -> BTreeMap<(SpaceId, String), u64> {
                    spaces
                        .iter()
                        .flat_map(|space| {
                            rig.sched
                                .statuses(space, Millis(rig.now))
                                .into_iter()
                                .filter_map(move |status| {
                                    let run = status.run?;
                                    (run.queued || run.deferred || run.running)
                                        .then(|| ((space.clone(), status.panel), run.generation))
                                })
                        })
                        .collect()
                };
                let cancels = |rig: &Rig| {
                    rig.other
                        .iter()
                        .filter(|effect| matches!(effect, SchedulerEffect::Cancel(_)))
                        .count()
                };
                rig.step();
                let (pending_before, cancels_before) = (generations(&rig), cancels(&rig));
                rig.pull();
                if cancels(&rig) != cancels_before {
                    fail(step, "a pull withdrew a run".to_owned());
                }
                let pending_after = generations(&rig);
                for (key, generation) in &pending_before {
                    if pending_after.get(key).is_some_and(|now| now != generation) {
                        fail(step, format!("a pull changed the generation of {key:?}"));
                    }
                }
            }
            18 => rig.pull(),
            0..=2 => {
                let ids = list_of(&present[s]);
                let (id, _, _) = ids[rng.below(ids.len())];
                let _ = rig.refresh(&space, id);
            }
            12 => {
                // A burst: every panel of the space is asked for, past the queue's limit.
                let ids: Vec<String> = list_of(&present[s])
                    .into_iter()
                    .map(|(id, _, _)| id.to_owned())
                    .collect();
                for id in ids {
                    let _ = rig.sched.refresh(&space, &id, Millis(rig.now));
                }
                rig.step();
            }
            3..=4 if !rig.runs.is_empty() => {
                let order = rig.runs.remove(rng.below(rig.runs.len()));
                removed = 1;
                rig.now += 1 + rng.below(9_000) as u64;
                if rng.below(4) == 0 {
                    rig.finish_with(&order, failed_result(rig.wall));
                } else {
                    rig.finish(&order);
                }
            }
            5 if !rig.runs.is_empty() => {
                let order = rig.runs.remove(rng.below(rig.runs.len()));
                removed = 1;
                busy_until = rig.now + 1_000;
                rig.busy(&order);
            }
            6 => rig.tick(rig.now + rng.below(15_000) as u64),
            7 => {
                let file = if rng.below(2) == 0 {
                    disk[s].0 = settings_texts[rng.below(settings_texts.len())].clone();
                    SpaceFile::Settings
                } else {
                    disk[s].1 = lock_texts[rng.below(lock_texts.len())].clone();
                    SpaceFile::Lock
                };
                rig.sched.space_file_changed(&space, file);
                rig.step();
            }
            8..=9 if !reads.is_empty() => {
                let (space, file) = reads.remove(rng.below(reads.len()));
                let at = spaces.iter().position(|known| *known == space).unwrap();
                match file {
                    SpaceFile::Settings => rig.settings_file(&space, disk[at].0.clone().as_deref()),
                    SpaceFile::Lock => rig.lock_file(&space, disk[at].1.clone().as_deref()),
                }
            }
            10 => rig.approve_all(),
            13 if rig
                .runs
                .iter()
                .any(|order| withdrawn.contains(&order.ticket)) =>
            {
                // The engine skips a withdrawn run: its permits come back once.
                let at = rig
                    .runs
                    .iter()
                    .position(|order| withdrawn.contains(&order.ticket))
                    .unwrap();
                let order = rig.runs.remove(at);
                removed = 1;
                rig.skip(&order);
                skipped += 1;
                let after = rig.runs.len();
                rig.skip(&order);
                rig.finish(&order);
                if rig.runs.len() != after {
                    fail(
                        step,
                        "a second answer to a skipped run dispatched".to_owned(),
                    );
                }
            }
            _ => {
                let which = 1 + rng.below(all.len() - 1);
                present[s][which] = !present[s][which];
                if !present[s][which] {
                    model.remove(&(s, which));
                }
                rig.panels(&space, &list_of(&present[s]));
            }
        }
        // A read of a space goes out only after every run of it in flight is withdrawn.
        let mut read_asked: Vec<SpaceId> = Vec::new();
        for effect in rig.other.drain(..) {
            if let SchedulerEffect::Cancel(ticket) = &effect {
                let space = rig.runs.iter().find(|order| order.ticket == *ticket);
                if let Some(order) = space.filter(|order| read_asked.contains(&order.space)) {
                    fail(
                        step,
                        format!(
                            "{ticket:?} in {:?} was withdrawn after its read",
                            order.space
                        ),
                    );
                }
            }
            match effect {
                SchedulerEffect::ReadSpaceFile { space, file } => {
                    read_asked.push(space.clone());
                    reads.push((space, file));
                }
                // A run is withdrawn only while in flight, and only once.
                SchedulerEffect::Cancel(ticket) => {
                    if !rig.runs.iter().any(|order| order.ticket == ticket) {
                        fail(
                            step,
                            format!("{ticket:?} was withdrawn but isn't in flight"),
                        );
                    }
                    if !withdrawn.insert(ticket) {
                        fail(step, format!("{ticket:?} was withdrawn twice"));
                    }
                }
                _ => {}
            }
        }
        // No run of a space starts while a known change to its files is being read, and every
        // run of it in flight then has been withdrawn.
        for order in &rig.runs {
            let reading = reads.iter().any(|(held, _)| *held == order.space);
            if reading && !tickets_before.contains(&order.ticket) {
                fail(
                    step,
                    format!("{} in {:?} started during a read", order.panel, order.space),
                );
            }
            if reading && !withdrawn.contains(&order.ticket) {
                fail(
                    step,
                    format!(
                        "{} in {:?} wasn't withdrawn for a read",
                        order.panel, order.space
                    ),
                );
            }
        }
        // An event run starts with the event it was admitted for, inside the ring it can read, and
        // only after the gap its provenance allows; it counts exactly the drops since the
        // previous event run started.
        for order in rig
            .runs
            .iter()
            .filter(|o| !tickets_before.contains(&o.ticket))
        {
            let at = spaces
                .iter()
                .position(|known| *known == order.space)
                .unwrap();
            let Some(index) = EVENT_PANELS
                .clone()
                .find(|index| all[*index].0 == order.panel)
            else {
                continue;
            };
            let Some(trigger) = &order.trigger else {
                continue;
            };
            let entry = model.entry((at, index)).or_default();
            match order.recent_through {
                Some(through) if trigger.cursor.seq <= through.seq => {}
                other => fail(
                    step,
                    format!(
                        "{} ran on {:?} reading only {other:?}",
                        order.panel, trigger.cursor
                    ),
                ),
            }
            let redispatch = entry
                .last
                .is_some_and(|(cursor, _)| cursor == trigger.cursor);
            let timed = matches!(
                trigger.provenance,
                Provenance::Agent | Provenance::Automatic
            );
            if !redispatch
                && timed
                && entry
                    .last_start
                    .is_some_and(|start| rig.now < start + EVENT_RUN_GAP_MS)
            {
                fail(
                    step,
                    format!(
                        "{} started on a {:?} event {} ms after its last event run",
                        order.panel,
                        trigger.provenance,
                        rig.now - entry.last_start.unwrap_or(0)
                    ),
                );
            }
            let carried = entry.last.filter(|_| redispatch).map_or(0, |(_, n)| n);
            if trigger.coalesced != carried + entry.drops {
                fail(
                    step,
                    format!(
                        "{} coalesced {}; the model dropped {} after {carried}",
                        order.panel, trigger.coalesced, entry.drops
                    ),
                );
            }
            event_runs += 1;
            coalescing += usize::from(trigger.coalesced > 0);
            entry.drops = 0;
            entry.last_start = Some(rig.now);
            entry.last = Some((trigger.cursor, trigger.coalesced));
        }
        for (at, space) in spaces.iter().enumerate() {
            for index in EVENT_PANELS {
                let Some(run) = present[at][index]
                    .then(|| rig.status(space, &all[index].0).run)
                    .flatten()
                else {
                    continue;
                };
                let expected = model.get(&(at, index)).map_or(0, |entry| entry.drops);
                if run.dropped != expected {
                    fail(
                        step,
                        format!(
                            "{} counts {} drops; the model counts {expected}",
                            all[index].0, run.dropped
                        ),
                    );
                }
            }
        }
        // Never more in flight than the permits allow, on the host or in a space.
        if rig.runs.len() > limits.host_permits {
            fail(step, format!("{} runs in flight", rig.runs.len()));
        }
        for space in &spaces {
            let flying = rig.runs.iter().filter(|o| o.space == *space).count();
            if flying > limits.space_permits {
                fail(step, format!("{flying} runs in flight in {space:?}"));
            }
        }
        let dispatched = rig.runs.len() + removed - in_flight_before;
        let busy = busy_until > rig.now;
        let flying = |space: &SpaceId| rig.runs.iter().filter(|o| o.space == *space).count();
        let ready = |space: &SpaceId| {
            !busy
                && flying(space) < limits.space_permits
                && !reads.iter().any(|(held, _)| held == space)
        };
        let mut waiting_now = BTreeMap::new();
        for space in &spaces {
            for status in rig.sched.statuses(space, Millis(rig.now)) {
                let Some(run) = status.run else { continue };
                if run.queued || run.deferred {
                    waiting_now.insert((space.clone(), status.panel), run.generation);
                }
            }
        }
        // A free permit is never left idle while a run that may start waits.
        if !busy && rig.runs.len() < limits.host_permits {
            if let Some(((space, id), _)) = waiting_now.iter().find(|((space, _), _)| ready(space))
            {
                let st = rig.status(space, id);
                fail(step, format!("{id} in {space:?} waits with a free permit; runs {:?}; reads {reads:?}; status {st:?}", rig.runs.iter().map(|o| (o.space.0.clone(), o.panel.clone())).collect::<Vec<_>>()));
            }
        }
        // Every waiting run that may start goes within the bound.
        let mut next = BTreeMap::new();
        for (key, generation) in &waiting_now {
            let count = match (waiting_before.get(key), waited.get(key)) {
                (Some(before), Some((held, count)))
                    if before == generation && held == generation =>
                {
                    if ready(&key.0) {
                        count + dispatched
                    } else {
                        *count
                    }
                }
                _ => 0,
            };
            if count > bound {
                fail(
                    step,
                    format!("{key:?} waited {count} dispatches; the bound is {bound}"),
                );
            }
            next.insert(key.clone(), (*generation, count));
        }
        waited = next;
    }
    (skipped, event_runs, coalescing)
}

fn lock_text_for(hash: &str) -> String {
    json!({"version": 1, "plugins": {"jira": {"release": "1.2.0", "hash": hash}}}).to_string()
}

#[test]
fn a_seeded_simulation_keeps_every_invariant_and_bound() {
    let mut total = (0, 0, 0);
    for seed in 1..=6u64 {
        for settings in [SchedulerSettings::production(), spec(), limits(2, 1, 4)] {
            let (skipped, event_runs, coalescing) = simulate(settings, seed, 3_000);
            total = (
                total.0 + skipped,
                total.1 + event_runs,
                total.2 + coalescing,
            );
        }
    }
    assert!(total.0 > 0, "no withdrawn run was skipped");
    assert!(total.1 > 0, "no event run started");
    assert!(total.2 > 0, "no event run counted a drop");
}

const EVENTS: &str = "combine@1/events";

fn events_panel(rig: &mut Rig, space: &SpaceId, topics: &str, extra: Params<'_>) {
    let mut params = vec![("topics", json!(topics))];
    params.extend(extra.iter().cloned());
    rig.panels(space, &[("e", EVENTS, &params)]);
    rig.pull();
}

#[test]
fn an_events_panel_needs_no_approval_and_projects_on_its_first_evaluation() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    events_panel(&mut rig, &a, "terminal.*", NONE);
    let status = rig.status(&a, "e");
    assert!(status.problem.is_none());
    assert!(status.trust.is_none(), "no manifest, so nothing to approve");
    assert_eq!(status.plugin.reference, EVENTS);
    assert_eq!(status.plugin.availability.unwrap().as_str(), "built_in");
    assert!(status.plugin.scope.is_none());
    assert!(status.plugin.release.is_none());
    assert!(status.plugin.hash.is_none());
    assert!(matches!(
        status.run.as_ref().unwrap().policy,
        combined::model::RefreshPolicy::OnEvent { .. }
    ));
    assert!(rig.runs.is_empty(), "no loader runs");
    let orders = rig.take_projects();
    assert_eq!(orders.len(), 1);
    let order = &orders[0];
    assert_eq!(&*order.patterns, ["terminal.*".to_owned()]);
    assert_eq!(order.keep, 50, "keep defaults to 50");
    assert_eq!(order.trigger, None);
    assert_eq!(order.descriptor.record_type.name(), "combine/log@1");
    assert!(status.run.as_ref().unwrap().running);
    rig.project(order);
    let status = rig.status(&a, "e");
    assert_eq!(status.state, PanelState::Validated);
    let last = status.run.unwrap().last.unwrap();
    assert_eq!(last.outcome, RunOutcome::Ok);
    assert_eq!(last.generation, order.generation);
    let announced = &rig.sched.announcements(&a)["e"];
    assert_eq!(announced.state, PanelState::Validated);
    assert_eq!(announced.reference, EVENTS);
    assert_eq!(announced.manifest_hash, None);
    assert_eq!(
        announced.result.as_ref().unwrap().record_type,
        "combine/log@1"
    );
    assert!(matches!(
        rig.sched.execution_manifest(&a, "e"),
        Err(ManifestRefusal::NoManifest(_))
    ));
}

#[test]
fn a_matching_event_orders_a_projection_without_queue_or_permits() {
    let mut rig = Rig::new(one_permit());
    let a = rig.open("/work/a");
    rig.panels(
        &a,
        &[
            ("l", "jira@1/list", NONE),
            ("e", EVENTS, &[("topics", json!("terminal.*"))]),
        ],
    );
    rig.approve_all();
    let held = rig.take_runs();
    assert_eq!(ids(&held), ["l"], "the loader holds the only permit");
    let first = rig.take_projects().remove(0);
    rig.project(&first);
    rig.pull();
    rig.now = 5_000;
    rig.finished(&a);
    rig.pull();
    assert!(rig.runs.is_empty(), "no loader was ordered");
    let orders = rig.take_projects();
    assert_eq!(orders.len(), 1, "ordered while the permit is taken");
    let order = &orders[0];
    assert_eq!(order.trigger, rig.head(&a));
    assert_eq!(order.generation, first.generation + 1);
    let run = rig.status(&a, "e").run.unwrap();
    assert!(!run.queued && !run.deferred);
    rig.project(order);
    let good = rig.sched.last_good(&a, "e").unwrap();
    assert_eq!(good.event, rig.head(&a));
    assert_eq!(good.records, Some(1));
    assert!(good.text.contains("terminal.finished"));
    assert!(rig.runs.is_empty());
}

#[test]
fn events_while_a_projection_is_in_flight_are_dropped() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    events_panel(&mut rig, &a, "terminal.*", NONE);
    let first = rig.take_projects().remove(0);
    let before = generation(&rig, &a, "e");
    rig.now = 5_000;
    rig.finished(&a);
    rig.finished(&a);
    rig.pull();
    assert!(rig.projects.is_empty());
    assert_eq!(dropped(&rig, &a, "e"), 2);
    assert_eq!(generation(&rig, &a, "e"), before, "a drop bumps nothing");
    rig.project(&first);
    assert!(rig.projects.is_empty(), "a drop orders nothing later");
    assert_eq!(
        rig.sched.last_good(&a, "e").unwrap().records,
        Some(2),
        "the lines read the ring as it is when they are made"
    );
    rig.now = 6_000;
    rig.finished(&a);
    rig.pull();
    assert_eq!(rig.take_projects().len(), 1);
}

#[test]
fn a_late_projection_of_a_removed_panel_never_replaces_its_replacements_result() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    events_panel(&mut rig, &a, "terminal.*", NONE);
    let old = rig.take_projects().remove(0);
    rig.now = 5_000;
    rig.finished(&a);
    rig.panels(&a, &[]);
    rig.pull();
    events_panel(&mut rig, &a, "agent/new", NONE);
    let replacement = rig.take_projects().remove(0);
    assert_eq!(
        replacement.generation, old.generation,
        "the same ID starts again at the same generation"
    );
    assert_ne!(replacement.ticket, old.ticket);
    rig.project(&replacement);
    let good = rig.sched.last_good(&a, "e").unwrap();
    assert_eq!(good.records, Some(0));
    rig.project(&old);
    let good = rig.sched.last_good(&a, "e").unwrap();
    assert_eq!(good.records, Some(0), "the old rows didn't replace it");
    assert!(!good.text.contains("terminal.finished"));
    assert!(!rig.status(&a, "e").run.unwrap().running);
}

#[test]
fn refresh_while_in_flight_orders_exactly_one_more() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    events_panel(&mut rig, &a, "terminal.*", NONE);
    let first = rig.take_projects().remove(0);
    let one = rig.refresh(&a, "e").unwrap();
    let two = rig.refresh(&a, "e").unwrap();
    assert_eq!((one, two), (first.generation + 1, first.generation + 2));
    assert!(
        rig.projects.is_empty(),
        "nothing is ordered while one is in flight"
    );
    rig.project(&first);
    assert!(
        rig.status(&a, "e").run.unwrap().last.is_none(),
        "the stale result is ignored"
    );
    let orders = rig.take_projects();
    assert_eq!(orders.len(), 1, "exactly one more");
    assert_eq!(orders[0].generation, two);
    rig.project(&orders[0]);
    assert!(rig.projects.is_empty());
    assert_eq!(
        rig.status(&a, "e").run.unwrap().last.unwrap().generation,
        two
    );
    let three = rig.refresh(&a, "e").unwrap();
    assert_eq!(
        rig.take_projects().len(),
        1,
        "at once when none is in flight"
    );
    assert_eq!(three, two + 1);
}

#[test]
fn agent_events_in_the_gap_after_a_projection_are_dropped() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    events_panel(&mut rig, &a, "agent/build terminal.*", NONE);
    let first = rig.take_projects().remove(0);
    rig.project(&first);
    rig.now = 10_000;
    rig.emit(&a, "agent/build", r#"{"n":1}"#);
    rig.pull();
    let order = rig.take_projects().remove(0);
    rig.project(&order);
    for at in [10_500, 10_000 + EVENT_RUN_GAP_MS - 1] {
        rig.now = at;
        rig.emit(&a, "agent/build", r#"{"n":2}"#);
        rig.pull();
        assert!(rig.projects.is_empty(), "an event at {at} was ordered");
    }
    assert_eq!(dropped(&rig, &a, "e"), 2);
    rig.now = 10_600;
    rig.finished(&a);
    rig.pull();
    assert_eq!(
        rig.take_projects().len(),
        1,
        "a backend event ignores the gap"
    );
}

#[test]
fn bad_topics_or_keep_are_invalid_params() {
    let seventeen = (0..17)
        .map(|n| format!("agent/t{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    type Case<'a> = (&'a str, Vec<(&'a str, Value)>, Option<&'a str>);
    let cases: Vec<Case<'_>> = vec![
        (
            "unknown",
            vec![("topics", json!("bogus.topic"))],
            Some("topics"),
        ),
        (
            "double space",
            vec![("topics", json!("agent/a  agent/b"))],
            Some("topics"),
        ),
        ("empty", vec![("topics", json!(""))], Some("topics")),
        (
            "trailing space",
            vec![("topics", json!("agent/a "))],
            Some("topics"),
        ),
        (
            "seventeen",
            vec![("topics", json!(seventeen))],
            Some("topics"),
        ),
        (
            "midway star",
            vec![("topics", json!("agent/*/a"))],
            Some("topics"),
        ),
        ("topics missing", vec![("keep", json!(5))], Some("topics")),
        ("not a string", vec![("topics", json!(5))], Some("topics")),
        (
            "keep zero",
            vec![("topics", json!("agent/a")), ("keep", json!(0))],
            Some("keep"),
        ),
        (
            "keep over the cap",
            vec![("topics", json!("agent/a")), ("keep", json!(201))],
            Some("keep"),
        ),
        (
            "keep not an integer",
            vec![("topics", json!("agent/a")), ("keep", json!("5"))],
            Some("keep"),
        ),
        (
            "undeclared",
            vec![("topics", json!("agent/a")), ("limit", json!(5))],
            None,
        ),
    ];
    for (name, params, param) in cases {
        let mut rig = Rig::new(spec());
        let a = rig.open("/work/a");
        rig.panels(&a, &[("e", EVENTS, &params)]);
        let status = rig.status(&a, "e");
        let problem = status
            .problem
            .unwrap_or_else(|| panic!("{name}: no problem"));
        assert_eq!(problem.code, ProblemCode::InvalidParams, "{name}");
        assert_eq!(problem.param.as_deref(), param, "{name}");
        assert_eq!(status.state, PanelState::Failed, "{name}");
        assert!(rig.projects.is_empty() && rig.runs.is_empty(), "{name}");
        let file = PluginPanelFile {
            reference: PluginRef::parse(EVENTS).unwrap(),
            params: params
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.clone()))
                .collect(),
        };
        let refused = rig.sched.check_create(&a, &file).expect_err(name);
        assert_eq!(refused.field, "params", "{name}");
        assert!(
            matches!(rig.refresh(&a, "e"), Err(RefreshRefusal::InvalidParams(_))),
            "{name}"
        );
    }
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    events_panel(&mut rig, &a, "agent/a", &[("keep", json!(200))]);
    assert_eq!(rig.take_projects()[0].keep, 200);
}

#[test]
fn only_combine_at_1_events_is_built_in() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    let topics = [("topics", json!("agent/a"))];
    rig.panels(
        &a,
        &[
            ("e1", "combine@1/events", &topics),
            ("e2", "combine@2/events", &topics),
            ("e3", "combine@1/other", &topics),
            ("e4", "jira@1/events", &topics),
        ],
    );
    assert_eq!(
        rig.status(&a, "e1").plugin.availability.unwrap().as_str(),
        "built_in"
    );
    for (id, code) in [
        ("e2", ProblemCode::PluginMissing),
        ("e3", ProblemCode::PluginMissing),
        ("e4", ProblemCode::UnknownPanelType),
    ] {
        let status = rig.status(&a, id);
        assert_eq!(status.problem.unwrap().code, code, "{id}");
        assert_ne!(
            status.plugin.availability.unwrap().as_str(),
            "built_in",
            "{id}"
        );
    }
    let orders = rig.take_projects();
    assert_eq!(orders.len(), 1);
    assert_eq!(orders[0].panel, "e1");
    for id in ["e2", "e3"] {
        let file = PluginPanelFile {
            reference: PluginRef::parse(&format!(
                "combine@{}",
                if id == "e2" { "2/events" } else { "1/other" }
            ))
            .unwrap(),
            params: BTreeMap::new(),
        };
        assert_eq!(
            rig.sched.check_create(&a, &file).unwrap_err().field,
            "plugin"
        );
    }
}

fn events_file(params: Params<'_>) -> PluginPanelFile {
    PluginPanelFile {
        reference: PluginRef::parse(EVENTS).unwrap(),
        params: params
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect(),
    }
}

#[test]
fn check_place_takes_the_events_panel_as_check_create_does() {
    let rig = Rig::new(spec());
    let never_read = space("/work/never-read");
    let cases: [(Params<'_>, bool); 6] = [
        (&[("topics", json!("agent.* layout.changed"))], true),
        (&[], false),
        (&[("topics", json!(""))], false),
        (&[("topics", json!("a  b"))], false),
        (&[("topics", json!("x")), ("keep", json!(0))], false),
        (&[("topics", json!("x")), ("keep", json!(201))], false),
    ];
    for (params, accepted) in cases {
        let file = events_file(params);
        let placed = rig.sched.check_place(&never_read, &file);
        assert_eq!(placed, rig.sched.check_create(&never_read, &file));
        assert_eq!(placed.is_ok(), accepted);
    }
    assert_eq!(
        rig.sched.check_place(&never_read, &events_file(cases[0].0)),
        Ok(String::new())
    );
}

#[test]
fn a_user_placed_events_panel_records_no_approval() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    events_panel(&mut rig, &a, "terminal.*", NONE);
    rig.sched
        .mark_user_created(&a, "e", rig.revision, "", Millis(rig.now), rig.wall);
    rig.step();
    assert!(rig
        .other
        .iter()
        .all(|effect| !matches!(effect, SchedulerEffect::RecordApproval(_))));
}

/// A space nothing uses (its tabs `cd`'d away) runs no interval work and arms no timer for it;
/// once it is used again, the panel whose time passed runs once.
#[test]
fn an_inactive_space_holds_its_interval_runs_and_runs_an_overdue_panel_once_when_used_again() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/tick", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    rig.now = 4_000;
    rig.finish(&first);
    assert_eq!(rig.sched.next_deadline(), Some(Millis(34_000)));

    rig.use_only(&[]);
    assert!(rig.sched.inactive().contains(&a));
    assert_eq!(rig.sched.next_deadline(), None);
    rig.tick(100_000);
    rig.tick(200_000);
    assert!(rig.runs.is_empty());

    rig.use_only(&[&a]);
    assert_eq!(rig.sched.next_deadline(), Some(Millis(34_000)));
    rig.tick(200_000);
    assert_eq!(rig.take_runs().len(), 1);
    rig.tick(200_001);
    assert!(rig.runs.is_empty());
    assert_eq!(rig.sched.next_deadline(), None);
}

/// Events for an inactive space wait in the bus: none admits a run until the space is used
/// again, when they are read and run the panel once. A refresh runs at once all along.
#[test]
fn an_inactive_space_holds_its_event_runs_but_runs_a_refresh() {
    let (mut rig, a) = armed(spec(), &[("e", "ev")]);
    rig.use_only(&[]);
    rig.finished(&a);
    rig.finished(&a);
    rig.pull();
    assert!(rig.runs.is_empty());

    rig.refresh(&a, "e").unwrap();
    let refreshed = rig.take_runs();
    assert_eq!(refreshed.len(), 1);
    rig.finish(&refreshed[0]);

    rig.use_only(&[&a]);
    rig.pull();
    let runs = rig.drain_runs();
    assert_eq!(runs.len(), 1, "{:?}", ids(&runs));
    rig.pull();
    assert!(rig.runs.is_empty());
}

/// An interval run queued behind the host's one permit stays queued once its space is unused,
/// though the permit comes back; when the space is used again it runs, once.
#[test]
fn a_queued_interval_run_of_an_inactive_space_waits_for_the_space() {
    let mut rig = Rig::new(limits(1, 1, 64));
    let a = rig.open("/work/a");
    let b = rig.open("/work/b");
    rig.panels(&a, &[("p", "jira@1/tick", NONE)]);
    rig.panels(&b, &[("q", "jira@1/list", NONE)]);
    rig.approve_all();
    rig.drain_runs();

    rig.refresh(&b, "q").unwrap();
    let holder = rig.take_runs().remove(0);
    assert_eq!(holder.panel, "q");
    rig.tick(10_000_000);
    assert!(rig.runs.is_empty(), "the permit is taken");
    assert!(rig.status(&a, "p").run.unwrap().queued);

    rig.use_only(&[&b]);
    rig.finish(&holder);
    rig.pull();
    assert!(rig.runs.is_empty(), "{:?}", ids(&rig.runs));
    assert!(rig.status(&a, "p").run.unwrap().queued);

    rig.use_only(&[&a, &b]);
    rig.pull();
    let runs = rig.drain_runs();
    assert_eq!(ids(&runs), ["p"]);
    rig.pull();
    assert!(rig.runs.is_empty());
}

/// A run handed to the engine and not started when its space becomes unused is withdrawn; it
/// comes back skipped and waits until the space is used again. A request runs meanwhile.
#[test]
fn an_automatic_run_not_started_when_its_space_goes_unused_is_withdrawn_and_waits() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(
        &a,
        &[("p", "jira@1/tick", NONE), ("r", "jira@1/list", NONE)],
    );
    rig.approve_all();
    rig.drain_runs();
    rig.tick(10_000_000);
    let handed = rig.take_runs();
    assert_eq!(ids(&handed), ["p"]);

    rig.use_only(&[]);
    assert_eq!(rig.cancels(), [handed[0].ticket]);
    rig.skip(&handed[0]);
    rig.pull();
    assert!(rig.runs.is_empty());

    rig.refresh(&a, "r").unwrap();
    let request = rig.take_runs();
    assert_eq!(ids(&request), ["r"]);
    rig.finish(&request[0]);
    assert!(rig.runs.is_empty());

    rig.use_only(&[&a]);
    assert!(rig.cancels().is_empty());
    rig.pull();
    assert_eq!(ids(&rig.drain_runs()), ["p"]);
}

/// A space the scheduler first sees while it is unused takes the bus's head then as its
/// baseline: the events that come after it while it waits are read once it is used again.
#[test]
fn a_space_first_seen_while_unused_reads_the_events_that_came_meanwhile() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.finished(&a);
    rig.use_only(&[]);
    rig.panels(&a, &[("e", "jira@1/ev", NONE)]);
    rig.approve_all();
    rig.drain_runs();
    rig.pull();
    rig.finished(&a);
    rig.pull();
    assert!(rig.runs.is_empty());

    rig.use_only(&[&a]);
    rig.pull();
    let runs = rig.drain_runs();
    assert_eq!(ids(&runs), ["e"]);
    assert!(runs[0].trigger.is_some());
}

/// An event-triggered run shares the jump priority with requests, but its cause is automatic:
/// queued when its space goes unused, it waits there, and runs once the space is used again.
#[test]
fn a_queued_event_run_of_an_inactive_space_waits_though_it_is_a_jump() {
    let mut rig = Rig::new(limits(1, 1, 64));
    let a = rig.open("/work/a");
    let b = rig.open("/work/b");
    rig.panels(&a, &[("e", "jira@1/ev", NONE)]);
    rig.panels(&b, &[("q", "jira@1/list", NONE)]);
    rig.approve_all();
    rig.drain_runs();
    rig.pull();

    rig.refresh(&b, "q").unwrap();
    let holder = rig.take_runs().remove(0);
    rig.finished(&a);
    rig.pull();
    assert!(rig.status(&a, "e").run.unwrap().queued);

    rig.use_only(&[&b]);
    rig.finish(&holder);
    rig.pull();
    assert!(rig.runs.is_empty(), "{:?}", ids(&rig.runs));

    rig.use_only(&[&a, &b]);
    rig.pull();
    assert_eq!(ids(&rig.drain_runs()), ["e"]);
}
