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
        Self::holding(list, RESULTS_MAX_BYTES)
    }

    fn holding(list: &str, results_max_bytes: usize) -> Rig {
        let mut rig = Self::loading(list, results_max_bytes);
        for file in [SpaceFile::Settings, SpaceFile::Lock] {
            rig.sched
                .apply_space_file(&rig.space, file, stored(None), Millis(NOW), WALL);
        }
        rig.step();
        rig
    }

    fn loading(list: &str, results_max_bytes: usize) -> Rig {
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
                    results_max_bytes,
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

fn kind_hash(id: &str, major: u32, text: &str) -> String {
    combined::core::parse_kind(
        combined::model::KindId::parse(id).unwrap(),
        major,
        text.as_bytes(),
    )
    .unwrap()
    .kind_hash()
    .to_owned()
}

#[test]
fn only_settled_active_fills_are_current_lookup_sources() {
    let list = base_list();
    let hash = kind_hash("acme/list", 1, &list);
    let mut rig = Rig::new(&list);
    rig.panels(&[("p", "jira@2/follows"), ("plain", "acme@1/issues")]);
    assert!(
        rig.sched.kind_definition(&rig.space, &hash).is_none(),
        "a followed-only kind is not current"
    );
    assert!(rig.sched.announcements(&rig.space)["plain"].kind.is_none());
    rig.panels(&[("p", "jira@2/fills")]);
    let fills = |rig: &Rig| {
        rig.sched
            .kind_definition(&rig.space, &hash)
            .map(|d| d.as_str().to_owned())
    };
    assert_eq!(rig.status("p").state, PanelState::Untrusted);
    assert_eq!(fills(&rig).as_deref(), Some(list.as_str()));
    assert!(rig
        .sched
        .kind_definition(&SpaceId("/work/other".to_owned()), &hash)
        .is_none());

    for file in [SpaceFile::Settings, SpaceFile::Lock] {
        rig.sched.take_wire_changes();
        rig.sched.space_file_changed(&rig.space, file);
        assert!(rig.sched.announcements(&rig.space)["p"].kind.is_none());
        assert_eq!(fills(&rig), None);
        assert_eq!(rig.sched.take_wire_changes(), [rig.space.clone()]);
        rig.sched.apply_space_file(
            &rig.space,
            file,
            stored(Some("not JSON")),
            Millis(NOW),
            WALL,
        );
        assert!(rig.sched.announcements(&rig.space)["p"].kind.is_none());
        assert_eq!(fills(&rig), None);
        rig.sched
            .apply_space_file(&rig.space, file, stored(None), Millis(NOW), WALL);
        assert_eq!(fills(&rig).as_deref(), Some(list.as_str()));
    }
    rig.panels(&[]);
    assert_eq!(fills(&rig), None);
}

#[test]
fn an_initial_fill_is_not_advertised_until_both_inputs_load() {
    let list = base_list();
    let hash = kind_hash("acme/list", 1, &list);
    let mut rig = Rig::loading(&list, RESULTS_MAX_BYTES);
    rig.panels(&[("p", "jira@2/fills")]);
    for file in [SpaceFile::Settings, SpaceFile::Lock] {
        let announcement = &rig.sched.announcements(&rig.space)["p"];
        assert_eq!(announcement.state, PanelState::Validating);
        assert!(announcement.kind.is_none());
        assert!(rig.sched.kind_definition(&rig.space, &hash).is_none());
        rig.sched
            .apply_space_file(&rig.space, file, stored(None), Millis(NOW), WALL);
    }
    let announcement = &rig.sched.announcements(&rig.space)["p"];
    assert_eq!(announcement.state, PanelState::Untrusted);
    assert_eq!(announcement.kind.as_ref().unwrap().hash, hash);
    assert_eq!(
        rig.sched
            .kind_definition(&rig.space, &hash)
            .unwrap()
            .as_str(),
        list
    );
}

#[test]
fn rejected_fills_neither_advertise_nor_serve_a_definition() {
    let list = base_list();
    let hash = kind_hash("acme/list", 1, &list);
    let mut rig = Rig::new(&list);
    let absent = |rig: &Rig, code: ProblemCode| {
        let p = &rig.sched.announcements(&rig.space)["p"];
        assert_eq!(p.state, PanelState::Failed);
        assert_eq!(p.error.as_ref().unwrap().0, code.as_str());
        assert!(p.kind.is_none());
        assert!(rig.sched.kind_definition(&rig.space, &hash).is_none());
    };
    rig.panels(&[("p", "jira@2/no-such-type")]);
    absent(&rig, ProblemCode::UnknownPanelType);
    rig.panels(&[("p", "jira@1/fills")]);
    absent(&rig, ProblemCode::PluginWrongMajor);
    rig.panels(&[("p", "jira@2/fills")]);
    assert_eq!(
        rig.sched.announcements(&rig.space)["p"]
            .kind
            .as_ref()
            .unwrap()
            .hash,
        hash
    );
    let bad_lock = |name, release| {
        format!(
            r#"{{"version":1,"plugins":{{"{name}":{{"release":"{release}","hash":"{}"}}}}}}"#,
            "0".repeat(64)
        )
    };
    for (name, release, code) in [
        ("jira", "2.0.0", ProblemCode::LockfileMismatch),
        ("acme", "1.0.0", ProblemCode::KindMissing),
    ] {
        rig.sched.apply_space_file(
            &rig.space,
            SpaceFile::Lock,
            stored(Some(&bad_lock(name, release))),
            Millis(NOW),
            WALL,
        );
        absent(&rig, code);
    }
    rig.sched
        .apply_space_file(&rig.space, SpaceFile::Lock, stored(None), Millis(NOW), WALL);
    let jira = rig
        .trust
        .current()
        .plugins
        .iter()
        .find(|p| p.install.name == "jira")
        .unwrap()
        .install
        .hash
        .clone();
    rig.trust.break_plugin(&jira, "unreadable approved copy");
    rig.sync();
    absent(&rig, ProblemCode::PluginUnavailable);

    rig.trust.install(
        Scope::Host,
        &[
            ("plugin.json", JIRA),
            ("l.js", LOADER),
            ("kinds/detail.json", DETAIL),
        ],
    );
    rig.trust.uninstall(&Scope::Host, "acme");
    rig.sync();
    absent(&rig, ProblemCode::KindMissing);
    let no_list = ACME.replace(r#","kinds":["list"]"#, "");
    rig.trust
        .install(Scope::Host, &[("plugin.json", &no_list), ("l.js", LOADER)]);
    rig.sync();
    absent(&rig, ProblemCode::KindMissing);
    rig.reinstall_acme(&list);
    assert_eq!(
        rig.sched
            .kind_definition(&rig.space, &hash)
            .unwrap()
            .as_str(),
        list
    );
}

#[test]
fn a_failed_follow_does_not_hide_an_accepted_fill() {
    let mut rig = Rig::new(&base_list());
    rig.trust.uninstall(&Scope::Host, "acme");
    rig.sync();
    rig.panels(&[("p", "jira@2/follows")]);
    let hash = kind_hash("jira/detail", 2, DETAIL);
    assert_eq!(
        rig.status("p").problem.unwrap().code,
        ProblemCode::KindMissing
    );
    let current = rig.sched.announcements(&rig.space)["p"]
        .kind
        .as_ref()
        .unwrap();
    assert_eq!(current.hash, hash);
    assert_eq!(
        rig.sched
            .kind_definition(&rig.space, &hash)
            .unwrap()
            .as_str(),
        DETAIL
    );
    assert!(rig.runs.is_empty());
}

#[test]
fn invalid_parameters_do_not_hide_an_accepted_fill() {
    let list = base_list();
    let hash = kind_hash("acme/list", 1, &list);
    let mut rig = Rig::new(&list);
    rig.sched.set_panels(
        &rig.space,
        vec![PluginPanelEntry {
            id: "p".to_owned(),
            revision: 1,
            file: PluginPanelFile {
                reference: PluginRef::parse("jira@2/fills").unwrap(),
                params: BTreeMap::from([("undeclared".to_owned(), serde_json::json!(1))]),
            },
            created_by: None,
        }],
        Millis(NOW),
        WALL,
    );
    assert_eq!(
        rig.status("p").problem.unwrap().code,
        ProblemCode::InvalidParams
    );
    assert_eq!(
        rig.sched.announcements(&rig.space)["p"]
            .kind
            .as_ref()
            .unwrap()
            .hash,
        hash
    );
    rig.step();
    assert!(rig.runs.is_empty());
}

#[test]
fn a_definition_lookup_prefers_the_newest_retained_bytes_even_for_the_same_hash() {
    let list = base_list();
    let hash = kind_hash("acme/list", 1, &list);
    let mut rig = Rig::new(&list);
    rig.panels(&[("p", "jira@2/fills"), ("q", "jira@2/fills")]);
    rig.approve_all();
    rig.finish_runs();
    let spaced = list.replace(r#""title":"List""#, r#""title" : "List""#);
    assert_ne!(list, spaced);
    assert_eq!(hash, kind_hash("acme/list", 1, &spaced));
    rig.reinstall_acme(&format!("\t{spaced}\r\n"));
    assert!(
        rig.runs.is_empty(),
        "a different spelling did not change the input hash"
    );
    assert_eq!(
        rig.sched
            .kind_definition(&rig.space, &hash)
            .unwrap()
            .as_str(),
        list
    );
    rig.sched.refresh(&rig.space, "q", Millis(NOW)).unwrap();
    rig.step();
    rig.finish_runs();
    assert_eq!(
        rig.sched
            .kind_definition(&rig.space, &hash)
            .unwrap()
            .as_str(),
        spaced
    );
    rig.panels(&[("p", "jira@2/fills")]);
    assert_eq!(
        rig.sched
            .kind_definition(&rig.space, &hash)
            .unwrap()
            .as_str(),
        list
    );
}

#[test]
fn legacy_shared_admission_charges_exact_definition_and_hash_bytes() {
    let list = base_list();
    let charge = list.len() + 64 + 2;
    for budget in [charge - 1, charge] {
        let mut rig = Rig::holding(&list, budget);
        rig.panels(&[("p", "jira@2/fills")]);
        rig.approve_all();
        rig.finish_runs();
        let kept = rig.sched.last_good(&rig.space, "p");
        assert_eq!(kept.is_some(), budget == charge);
        if let Some(good) = kept {
            assert_eq!(good.bytes, 2);
            assert_eq!(good.kind.as_ref().unwrap().definition.as_str(), list);
        }
    }
}

#[test]
fn last_owner_release_makes_an_obsolete_hash_unavailable() {
    let list = base_list();
    let initial_hash = kind_hash("acme/list", 1, &list);
    let mut rig = Rig::holding(&list, 2 * (list.len() + 64 + 2));
    rig.panels(&[("p", "jira@2/fills"), ("q", "jira@2/fills")]);
    rig.approve_all();
    rig.finish_runs();
    assert!(rig.sched.last_good(&rig.space, "p").is_some());
    assert!(rig.sched.last_good(&rig.space, "q").is_some());
    rig.reinstall_acme(&list.replace("List", "Next"));
    let mut runs = std::mem::take(&mut rig.runs);
    assert_eq!(runs.len(), 2);
    // Keep each replacement at the same charge as the initial result.
    rig.sched
        .apply_run(runs.remove(0).ticket, ok_result(), Millis(NOW));
    assert!(rig
        .sched
        .kind_definition(&rig.space, &initial_hash)
        .is_some());
    rig.sched
        .apply_run(runs.remove(0).ticket, ok_result(), Millis(NOW));
    assert!(rig
        .sched
        .kind_definition(&rig.space, &initial_hash)
        .is_none());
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
fn an_overtaken_kind_run_cannot_publish_its_own_or_the_new_fill_definition() {
    let original = base_list();
    let mut rig = Rig::running(&original, "p", "jira@2/fills");
    let first = rig.sched.last_good(&rig.space, "p").unwrap().clone();
    let intermediate = original.replace("List", "Intermediate");
    rig.reinstall_acme(&intermediate);
    let late = rig.runs.remove(0);

    let newest = original.replace("List", "Newest");
    rig.reinstall_acme(&newest);
    let next = rig.runs.remove(0);
    assert_ne!(
        late.kind.as_ref().unwrap().kind_hash(),
        next.kind.as_ref().unwrap().kind_hash()
    );
    rig.sched.apply_run(late.ticket, ok_result(), Millis(NOW));
    assert_eq!(rig.sched.last_good(&rig.space, "p"), Some(&first));
    assert!(rig
        .sched
        .kind_definition(&rig.space, late.kind.as_ref().unwrap().kind_hash())
        .is_none());
    rig.sched.apply_run(next.ticket, ok_result(), Millis(NOW));
    let kept = rig.sched.last_good(&rig.space, "p").unwrap();
    assert_eq!(kept.result_id, first.result_id + 1);
    assert_eq!(kept.kind.as_ref().unwrap().definition.as_str(), newest);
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
