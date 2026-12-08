#![cfg(feature = "test-support")]
//! Panels that fill and follow kinds in the scheduler: a change to a kind a panel's manifest
//! holds suspends it, a view-only change runs it again without a new approval, and a kind that
//! doesn't resolve is `kind_missing`, with the last result kept and greyed. Every test drives
//! `Scheduler` with explicit times.

use std::collections::BTreeMap;
use std::sync::Arc;

use combine_protocol::PanelState;
use combined::core::{
    LastGoodMark, PluginPanelEntry, PluginPanelStatus, ProblemCode, RunOrder, RunOutcome,
    ScheduledResult, Scheduler, SchedulerEffect, SchedulerLimits, SchedulerSettings,
    SchedulerTiming, QUEUE_MAX, RESULTS_MAX_BYTES,
};
use combined::model::{ContentHash, Millis, PluginPanelFile, PluginRef, Scope, SpaceFile, SpaceId};
use combined::ports::{HostTrust, StoreError, StoreRevision, StoredFile};
use combined::testing::FixedHostTrust;
use sha2::{Digest, Sha256};

const LOADER: &str = "export default function load(ctx) { return []; }";
const NOW: u64 = 1_000;
const WALL: u64 = 5_000_000;

fn list_kind(value: &str, schema: &str, paging_key: &str, view: &str, title: &str) -> String {
    format!(
        r#"{{"version":1,"title":"{title}","record":"combine/issue@1","selection":{{"sets":"selected_issue","value":"{value}","schema":{schema}}},"paging":{{"mode":"snapshot","key":"{paging_key}"}},"view":{view}}}"#
    )
}

fn base_list() -> String {
    list_kind("/ref", r#"{"type":"object"}"#, "/ref", "{}", "List")
}

const ACME: &str = r#"{"version":1,"name":"acme","release":"1.0.0","kinds":["list"],
"panels":{"issues":{"title":"Issues","produces":"combine/issue@1","loader":"l.js"}}}"#;

const ACME_TWO: &str = r#"{"version":1,"name":"acme","release":"2.0.0","kinds":["list"],
"panels":{"issues":{"title":"Issues","produces":"combine/issue@1","loader":"l.js"}}}"#;

const JIRA: &str = r#"{"version":1,"name":"jira","release":"2.0.0","kinds":["detail"],
"panels":{
 "fills":{"title":"Fills","kind":"acme@1/list","loader":"l.js"},
 "default-reader":{"title":"Default reader","kind":"jira@2/detail","loader":"l.js","refresh":{"interval_secs":10}},
 "follows":{"title":"Follows","kind":"jira@2/detail","reads":["acme@1/list"],"loader":"l.js"}}}"#;

const DETAIL: &str = r#"{"version":1,"title":"Detail","record":"combine/issue@1","selection":{"reads":"selected_issue"},"view":{}}"#;

struct Rig {
    sched: Scheduler,
    trust: FixedHostTrust,
    space: SpaceId,
    revision: u64,
    runs: Vec<RunOrder>,
}

fn stored(text: Option<&str>) -> Result<Option<StoredFile>, StoreError> {
    Ok(text.map(|text| StoredFile {
        bytes: text.as_bytes().to_vec(),
        revision: StoreRevision(1),
        hash: ContentHash(Sha256::digest(text.as_bytes()).into()),
        read_only: false,
    }))
}

fn ok_result() -> ScheduledResult {
    ScheduledResult {
        finished_unix_ms: WALL,
        outcome: RunOutcome::Ok,
        code: None,
        message: None,
        records: Some(0),
        errors: Some(0),
        as_of_unix_ms: Some(WALL),
        text: Some(Arc::from("[]")),
    }
}

impl Rig {
    /// `acme` with its `list` kind as `list`, and `jira` with a panel `fills` that fills
    /// `acme@1/list` and a panel `follows` that follows it, both in the space `/work/p`.
    fn new(list: &str) -> Rig {
        let trust = FixedHostTrust::new();
        trust.install(
            Scope::Host,
            &[
                ("plugin.json", ACME),
                ("l.js", LOADER),
                ("kinds/list.json", list),
            ],
        );
        trust.install(
            Scope::Host,
            &[
                ("plugin.json", JIRA),
                ("l.js", LOADER),
                ("kinds/detail.json", DETAIL),
            ],
        );
        let space = SpaceId("/work/p".to_owned());
        let mut rig = Rig {
            sched: Scheduler::new(SchedulerSettings {
                limits: SchedulerLimits {
                    host_permits: 4,
                    space_permits: 4,
                    queue_max: QUEUE_MAX,
                    results_max_bytes: RESULTS_MAX_BYTES,
                },
                timing: SchedulerTiming {
                    busy_retry_ms: 1_000,
                },
            }),
            trust,
            space: space.clone(),
            revision: 0,
            runs: Vec::new(),
        };
        rig.sync();
        rig.sched.add_space(&space);
        for file in [SpaceFile::Settings, SpaceFile::Lock] {
            rig.sched
                .apply_space_file(&space, file, stored(None), Millis(NOW), WALL);
        }
        rig.step();
        rig
    }

    fn step(&mut self) {
        for effect in self.sched.drain_effects() {
            if let SchedulerEffect::Run(order) = effect {
                self.runs.push(order);
            }
        }
        self.sched.queue_consistency().unwrap();
    }

    fn sync(&mut self) {
        self.sched
            .trust_changed(self.trust.current(), Millis(NOW), WALL);
        self.step();
    }

    fn panels(&mut self, list: &[(&str, &str)]) {
        self.revision += 1;
        let entries = list
            .iter()
            .map(|(id, reference)| PluginPanelEntry {
                id: (*id).to_owned(),
                revision: self.revision,
                file: PluginPanelFile {
                    reference: PluginRef::parse(reference).unwrap(),
                    params: BTreeMap::new(),
                },
                created_by: None,
            })
            .collect();
        self.sched
            .set_panels(&self.space, entries, Millis(NOW), WALL);
        self.step();
    }

    fn status(&self, id: &str) -> PluginPanelStatus {
        self.sched
            .statuses(&self.space, Millis(NOW))
            .into_iter()
            .find(|status| status.panel == id)
            .unwrap_or_else(|| panic!("no panel {id}"))
    }

    fn approve_all(&mut self) {
        for status in self.sched.statuses(&self.space, Millis(NOW)) {
            let Some(trust) = &status.trust else { continue };
            if !trust.approved {
                self.trust.approve(
                    &trust.manifest_hash,
                    &self.space.0,
                    &status.panel,
                    BTreeMap::new(),
                );
            }
        }
        self.sync();
    }

    /// Finishes every run in flight with a good result.
    fn finish_runs(&mut self) {
        for order in std::mem::take(&mut self.runs) {
            self.sched.apply_run(order.ticket, ok_result(), Millis(NOW));
            self.step();
        }
    }

    /// The panel `id` placed, approved and holding a last good result.
    fn running(list: &str, id: &str, reference: &str) -> Rig {
        let mut rig = Rig::new(list);
        rig.panels(&[(id, reference)]);
        rig.approve_all();
        rig.finish_runs();
        assert!(rig.status(id).run.unwrap().last_good.is_some());
        assert!(rig.runs.is_empty());
        rig
    }

    fn reinstall_acme(&mut self, list: &str) {
        self.trust.install(
            Scope::Host,
            &[
                ("plugin.json", ACME),
                ("l.js", LOADER),
                ("kinds/list.json", list),
            ],
        );
        self.sync();
    }

    fn generation(&self, id: &str) -> u64 {
        self.status(id).run.unwrap().generation
    }
}

#[test]
fn s2_legacy_k2_readers_keep_shared_runs_and_reads() {
    let mut rig = Rig::new(&base_list());
    rig.panels(&[
        ("explicit", "jira@2/follows"),
        ("default", "jira@2/default-reader"),
    ]);
    rig.approve_all();
    assert_eq!(rig.runs.len(), 2);
    assert!(rig.runs.iter().all(|run| run.s2.is_none()));
    rig.finish_runs();
    for panel in ["explicit", "default"] {
        let id = rig.sched.last_good_id(&rig.space, panel).unwrap();
        assert_eq!(
            rig.sched
                .current_result(&rig.space, panel, id)
                .unwrap()
                .text
                .as_ref(),
            "[]"
        );
        assert_eq!(
            rig.sched.announcements(&rig.space)[panel]
                .result
                .as_ref()
                .unwrap()
                .result_id,
            id
        );
        assert_eq!(rig.sched.streamable_id(&rig.space, panel), Some(id));
    }
    rig.sched
        .refresh(&rig.space, "explicit", Millis(NOW))
        .unwrap();
    rig.step();
    assert_eq!(rig.runs.len(), 1);
    assert_eq!(rig.runs[0].panel, "explicit");
    assert!(rig.runs[0].s2.is_none());
    rig.finish_runs();
    rig.sched.tick(Millis(NOW + 10_000));
    rig.step();
    assert_eq!(rig.runs.len(), 1);
    assert_eq!(rig.runs[0].panel, "default");
    assert!(rig.runs[0].s2.is_none());
    rig.finish_runs();
    assert_eq!(
        rig.status("default").run.unwrap().last.unwrap().outcome,
        RunOutcome::Ok
    );
}

fn assert_suspended(rig: &Rig, id: &str) {
    let status = rig.status(id);
    assert_eq!(status.state, PanelState::Untrusted);
    assert_eq!(
        status.problem.as_ref().map(|problem| problem.code),
        Some(ProblemCode::Untrusted)
    );
    assert!(!status.trust.unwrap().approved);
    assert!(rig.runs.is_empty());
}

#[test]
fn a_selection_or_paging_change_to_a_filled_kind_suspends_the_panel() {
    let edits = [
        list_kind("/id", r#"{"type":"object"}"#, "/ref", "{}", "List"),
        list_kind("/ref", r#"{"type":"string"}"#, "/ref", "{}", "List"),
        list_kind("/ref", r#"{"type":"object"}"#, "/id", "{}", "List"),
    ];
    for edit in edits {
        let mut rig = Rig::running(&base_list(), "p", "jira@2/fills");
        rig.reinstall_acme(&edit);
        assert_suspended(&rig, "p");
    }
}

#[test]
fn a_view_only_change_to_a_filled_kind_reruns_without_approval() {
    let mut rig = Rig::running(&base_list(), "p", "jira@2/fills");
    let before = rig.generation("p");
    let hash = rig.status("p").trust.unwrap().manifest_hash;

    let view = list_kind(
        "/ref",
        r#"{"type":"object"}"#,
        "/ref",
        r#"{"nodes":[]}"#,
        "Another title",
    );
    rig.reinstall_acme(&view);

    let status = rig.status("p");
    let trust = status.trust.as_ref().unwrap();
    assert!(
        trust.approved,
        "the approval is of the manifest, which held"
    );
    assert_eq!(trust.manifest_hash, hash);
    assert_eq!(status.problem, None);
    assert_eq!(rig.runs.len(), 1, "the panel runs again");
    assert_eq!(rig.runs[0].manifest_hash, hash);
    assert!(rig.generation("p") > before);
    assert!(
        status.run.unwrap().last_good.is_some(),
        "the last good result is kept"
    );
}

#[test]
fn an_unrelated_reinstall_of_the_kinds_plugin_changes_nothing() {
    let mut rig = Rig::running(&base_list(), "p", "jira@2/fills");
    let before = rig.generation("p");
    rig.reinstall_acme(&base_list());
    assert_eq!(rig.generation("p"), before);
    assert!(rig.runs.is_empty());
}

#[test]
fn a_followed_kind_suspends_on_sets_value_or_schema() {
    let edits = [
        list_kind("/id", r#"{"type":"object"}"#, "/ref", "{}", "List"),
        list_kind("/ref", r#"{"type":"string"}"#, "/ref", "{}", "List"),
        base_list().replace("selected_issue", "selected_pr"),
    ];
    for edit in edits {
        let mut rig = Rig::running(&base_list(), "p", "jira@2/follows");
        rig.reinstall_acme(&edit);
        assert_suspended(&rig, "p");
    }
}

#[test]
fn a_followed_kind_changing_record_paging_or_view_changes_nothing() {
    let edits = [
        list_kind("/ref", r#"{"type":"object"}"#, "/id", "{}", "List"),
        list_kind(
            "/ref",
            r#"{"type":"object"}"#,
            "/ref",
            r#"{"nodes":[]}"#,
            "Another title",
        ),
        base_list().replace("combine/issue@1", "combine/pull_request@1"),
    ];
    for edit in edits {
        let mut rig = Rig::running(&base_list(), "p", "jira@2/follows");
        let before = rig.generation("p");
        rig.reinstall_acme(&edit);
        let status = rig.status("p");
        assert!(status.trust.unwrap().approved);
        assert_eq!(status.problem, None);
        assert_eq!(rig.generation("p"), before);
        assert!(
            rig.runs.is_empty(),
            "a followed kind's other edits don't run it"
        );
    }
}

fn assert_kind_missing(rig: &Rig, id: &str, message: &str) {
    let status = rig.status(id);
    let problem = status.problem.as_ref().expect("a problem");
    assert_eq!(problem.code, ProblemCode::KindMissing);
    assert_eq!(problem.message, message);
    assert_eq!(status.state, PanelState::Failed);
    assert!(rig.runs.is_empty(), "a kind_missing panel runs nothing");
    let good = status
        .run
        .as_ref()
        .and_then(|run| run.last_good.as_ref())
        .expect("the last good result is kept");
    assert_eq!(good.mark, LastGoodMark::Failed);
    let announced = &rig.sched.announcements(&rig.space)[id];
    assert_eq!(announced.state, PanelState::Failed);
    assert_eq!(
        announced.error,
        Some(("kind_missing".to_owned(), message.to_owned()))
    );
    let result = announced.result.as_ref().expect("the result is announced");
    assert!(result.failed, "the announcement greys the result");
    assert!(rig
        .sched
        .current_result(&rig.space, id, result.result_id)
        .is_ok());
}

#[test]
fn uninstalling_the_kinds_plugin_gives_kind_missing_with_the_last_result_greyed() {
    let mut rig = Rig::running(&base_list(), "p", "jira@2/fills");
    rig.trust.uninstall(&Scope::Host, "acme");
    rig.sync();
    assert_kind_missing(
        &rig,
        "p",
        "This panel fills acme@1/list, which isn't installed on this host: the plugin acme isn't installed",
    );
    assert_eq!(rig.status("p").trust, None);

    rig.reinstall_acme(&base_list());
    let status = rig.status("p");
    assert_eq!(status.problem, None);
    assert!(status.trust.unwrap().approved, "the manifest held");
    assert_eq!(rig.runs.len(), 1, "the panel runs again");
    assert!(status.run.unwrap().last_good.is_some());
}

#[test]
fn the_kinds_plugin_at_another_major_gives_kind_missing() {
    let mut rig = Rig::running(&base_list(), "p", "jira@2/fills");
    rig.trust.install(
        Scope::Host,
        &[
            ("plugin.json", ACME_TWO),
            ("l.js", LOADER),
            ("kinds/list.json", &base_list()),
        ],
    );
    rig.sync();
    assert_kind_missing(
        &rig,
        "p",
        "This panel fills acme@1/list, which isn't installed on this host: this host has acme 2.0.0 for this host",
    );
}

#[test]
fn a_followed_kind_missing_gives_kind_missing() {
    let mut rig = Rig::running(&base_list(), "p", "jira@2/follows");
    rig.trust.uninstall(&Scope::Host, "acme");
    rig.sync();
    assert_kind_missing(
        &rig,
        "p",
        "This panel follows acme@1/list, which isn't installed on this host: the plugin acme isn't installed",
    );
}

#[test]
fn create_and_place_refuses_a_kind_panel_whose_kind_doesnt_resolve() {
    let mut rig = Rig::new(&base_list());
    rig.trust.uninstall(&Scope::Host, "acme");
    rig.sync();
    let file = PluginPanelFile {
        reference: PluginRef::parse("jira@2/fills").unwrap(),
        params: BTreeMap::new(),
    };
    let refused = rig.sched.check_place(&rig.space, &file).unwrap_err();
    assert_eq!(refused.field, "plugin");
    assert_eq!(
        refused.message,
        "This panel fills acme@1/list, which isn't installed on this host: the plugin acme isn't installed"
    );
    assert!(
        rig.sched.check_create(&rig.space, &file).is_ok(),
        "create_panel writes the panel, which then shows kind_missing"
    );
    rig.reinstall_acme(&base_list());
    assert!(rig.sched.check_place(&rig.space, &file).is_ok());
}

#[test]
fn the_listing_shows_a_kind_panel_types_record_type_or_its_reference() {
    let mut rig = Rig::new(&base_list());
    let produces = |rig: &Rig, panel_type: &str| {
        let listing = rig.sched.plugin_listing(&rig.space);
        let jira = listing
            .plugins
            .iter()
            .find(|plugin| plugin.name == "jira")
            .unwrap();
        jira.types
            .iter()
            .find(|listed| listed.panel_type == panel_type)
            .unwrap()
            .produces
            .clone()
    };
    assert_eq!(produces(&rig, "fills"), "combine/issue@1");
    rig.trust.uninstall(&Scope::Host, "acme");
    rig.sync();
    assert_eq!(produces(&rig, "fills"), "acme@1/list");
}

#[test]
fn a_kind_missing_panels_stream_stops() {
    let mut rig = Rig::running(&base_list(), "p", "jira@2/fills");
    let id = rig.sched.last_good_id(&rig.space, "p").unwrap();
    assert_eq!(rig.sched.streamable_id(&rig.space, "p"), Some(id));

    rig.trust.uninstall(&Scope::Host, "acme");
    rig.sync();
    assert_eq!(
        rig.sched.last_good_id(&rig.space, "p"),
        Some(id),
        "the result stays"
    );
    assert_eq!(
        rig.sched.streamable_id(&rig.space, "p"),
        None,
        "its stream stops"
    );

    rig.reinstall_acme(&base_list());
    assert_eq!(rig.sched.streamable_id(&rig.space, "p"), Some(id));
}
