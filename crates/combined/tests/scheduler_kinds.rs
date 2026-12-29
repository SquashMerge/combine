#![cfg(feature = "test-support")]
//! Panels that fill and follow kinds in the scheduler: a change to a kind a panel's manifest
//! holds suspends it, a view-only change runs it again without a new approval, and a kind that
//! doesn't resolve is `kind_missing`, with the last result kept and greyed. Every test drives
//! `Scheduler` with explicit times.

use std::collections::BTreeMap;

use combine_protocol::{HostId, PanelState};
use combined::core::{
    ConnectionId, EventBus, EventLimits, IdSource, LastGoodMark, ListedAvailability,
    NonNullSelectionValue, PanelFolder, PanelRead, PanelStore, PanelTiming, PluginPanelEntry,
    PluginPanelStatus, ProblemCode, RecordTypeRegistry, RunOrder, RunOutcome, Scheduler,
    SchedulerEffect, SchedulerLimits, SchedulerSettings, SchedulerTiming, SelectionOperation,
    SelectionStore, PANEL_FILE, QUEUE_MAX, RESULTS_MAX_BYTES,
};
use combined::model::{
    ContentHash, KindRef, Millis, PluginPanelFile, PluginRef, Scope, SpaceFile, SpaceId,
};
use combined::ports::{
    DirListing, EntryKind, HostTrust, ListedEntry, LoaderOutput, LoaderRun, StoreError,
    StoreRevision, StoredFile, Trace,
};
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

const JIRA: &str = r#"{"version":1,"name":"jira","release":"2.0.0","kinds":["detail","seed"],
"panels":{
  "fills":{"title":"Fills","kind":"acme@1/list","loader":"l.js"},
  "fixture-setter":{"title":"Fixture setter","kind":"jira@2/seed","loader":"l.js"},
 "default-reader":{"title":"Default reader","kind":"jira@2/detail","loader":"l.js","refresh":{"interval_secs":10}},
 "follows":{"title":"Follows","kind":"jira@2/detail","reads":["acme@1/list"],"loader":"l.js"}}}"#;

const DETAIL: &str = r#"{"version":1,"title":"Detail","record":"combine/issue@1","selection":{"reads":"selected_issue"},"view":{}}"#;
const SEED: &str = r#"{"version":1,"title":"Fixture setter","record":"combine/log@1","selection":{"sets":"selected_issue","value":"/message","schema":{"type":"object"}},"view":{}}"#;
const EMPTY_ISSUES: &str =
    r#"{"page":{"next_cursor":null,"truncated":false},"records":[],"type":"combine/issue@1"}"#;

struct Rig {
    sched: Scheduler,
    trust: FixedHostTrust,
    space: SpaceId,
    revision: u64,
    runs: Vec<RunOrder>,
    bus: EventBus,
    epoch: u64,
    panels: PanelStore,
    selections: SelectionStore,
    ids: Ids,
    seed_selection: bool,
}

struct Ids(u64);
impl IdSource for Ids {
    fn take_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

fn stored(text: Option<&str>) -> Result<Option<StoredFile>, StoreError> {
    Ok(text.map(|text| StoredFile {
        bytes: text.as_bytes().to_vec(),
        revision: StoreRevision(1),
        hash: ContentHash(Sha256::digest(text.as_bytes()).into()),
        read_only: false,
    }))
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
                ("kinds/seed.json", SEED),
            ],
        );
        let space = SpaceId("/work/p".to_owned());
        let mut rig = Rig {
            sched: Scheduler::new_selection_aware(
                SchedulerSettings {
                    limits: SchedulerLimits {
                        host_permits: 4,
                        space_permits: 4,
                        queue_max: QUEUE_MAX,
                        results_max_bytes,
                    },
                    timing: SchedulerTiming {
                        busy_retry_ms: 1_000,
                    },
                },
                Default::default(),
            ),
            trust,
            space: space.clone(),
            revision: 0,
            runs: Vec::new(),
            bus: EventBus::new(HostId("test".to_owned()), EventLimits::default()),
            epoch: 1,
            panels: PanelStore::new(PanelTiming::default()),
            selections: SelectionStore::new().unwrap(),
            ids: Ids(100),
            seed_selection: false,
        };
        rig.sync();
        rig.sched.add_space(&space);
        rig.sched.connect_selection(ConnectionId(1));
        rig.panels.start(Millis(NOW));
        rig.panels.add_space(&space, Millis(NOW));
        rig.step();
        rig
    }

    fn step(&mut self) {
        loop {
            if self.sched.selection_dirty(&self.space) {
                let mut turn = self
                    .selections
                    .scheduling_turn(&self.space, &self.panels, &mut self.sched)
                    .unwrap();
                if self.seed_selection {
                    let operation = SelectionOperation::Restore(
                        NonNullSelectionValue::from_json(serde_json::json!({"id":"1"})).unwrap(),
                    );
                    if turn
                        .apply(ConnectionId(1), "selected_issue", operation)
                        .is_some()
                    {
                        self.seed_selection = false;
                    }
                }
                let batch = turn.seal();
                self.sched
                    .apply_selection_turn(
                        batch,
                        Millis(NOW),
                        Scheduler::publication_context(&mut self.bus, WALL, &mut || {
                            self.epoch += 1;
                            Some(self.epoch)
                        }),
                    )
                    .unwrap();
            }
            let effects = self.sched.drain_effects();
            if effects.is_empty() {
                break;
            }
            for effect in effects {
                if let SchedulerEffect::Run(order) = effect {
                    if order.panel == "fixture-setter" {
                        self.finish_order(&order);
                    } else {
                        self.runs.push(order);
                    }
                }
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
        let mut members = list.to_vec();
        if list
            .iter()
            .any(|(_, reference)| matches!(*reference, "jira@2/follows" | "jira@2/default-reader"))
        {
            members.push(("fixture-setter", "jira@2/fixture-setter"));
            self.seed_selection = true;
        }
        self.sched.invalidate_selection(&self.space);
        let previous = self.panels.plugin_panels(&self.space);
        self.panels.apply_listing(
            &self.space,
            Ok(Some(DirListing {
                entries: members
                    .iter()
                    .map(|(id, _)| ListedEntry {
                        name: (*id).to_owned(),
                        kind: EntryKind::Directory,
                    })
                    .collect(),
                truncated: false,
            })),
            Millis(NOW),
        );
        for entry in previous
            .iter()
            .filter(|entry| !members.iter().any(|(id, _)| *id == entry.id))
        {
            self.panels.apply_read(
                &PanelFolder::Workspace {
                    space: self.space.clone(),
                    panel: entry.id.clone(),
                },
                PANEL_FILE,
                PanelRead::Missing,
                Millis(NOW),
                &mut self.ids,
            );
        }
        for (id, reference) in members {
            let text = format!(r#"{{"version":1,"plugin":"{reference}"}}"#);
            self.panels.apply_read(
                &PanelFolder::Workspace {
                    space: self.space.clone(),
                    panel: id.to_owned(),
                },
                PANEL_FILE,
                PanelRead::Found {
                    hash: ContentHash(Sha256::digest(text.as_bytes()).into()),
                    bytes: text.into_bytes(),
                },
                Millis(NOW),
                &mut self.ids,
            );
        }
        let entries = self.panels.plugin_panels(&self.space);
        self.sched
            .set_panels(&self.space, entries, Millis(NOW), WALL);
        self.step();
    }

    fn status(&self, id: &str) -> PluginPanelStatus {
        let mut status = self
            .sched
            .statuses(&self.space, Millis(NOW))
            .into_iter()
            .find(|status| status.panel == id)
            .unwrap_or_else(|| panic!("no panel {id}"));
        if self.sched.is_dependent(&self.space, id) {
            status.run = self
                .sched
                .client_view(&self.space, id, ConnectionId(1), Millis(NOW))
                .status()
                .cloned();
        }
        status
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
            self.finish_order(&order);
            self.step();
        }
    }

    fn finish_order(&mut self, order: &RunOrder) {
        let paged = match &order.descriptor {
            combined::core::RunDescriptor::Registry(descriptor) => descriptor.paging.is_some(),
            combined::core::RunDescriptor::Own(descriptor) => descriptor.paging().is_some(),
        };
        let text = if paged {
            serde_json::json!({
                "type": order.descriptor.name(), "records": [],
                "page": {"next_cursor": null, "truncated": false}
            })
            .to_string()
        } else {
            "[]".to_owned()
        };
        let completion = order.s2.validation.validate(
            RecordTypeRegistry::shipped().unwrap(),
            &LoaderRun {
                output: LoaderOutput::Returned(text),
                trace: Trace::default(),
                finished_ms: WALL,
                stream: None,
            },
        );
        self.sched.apply_run_with_events(
            order.ticket,
            completion,
            Millis(NOW),
            Scheduler::publication_context(&mut self.bus, WALL, &mut || {
                self.epoch += 1;
                Some(self.epoch)
            }),
        );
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

fn shared_fill_charge(list: &str, revision: u64) -> usize {
    let seal_bytes = serde_json::json!({
        "kind": "0".repeat(64),
        "last": null,
        "manifest": "0".repeat(64),
        "page": null,
        "params": {},
        "revision": revision,
        "state": null,
    })
    .to_string()
    .len();
    list.len() + 64 + EMPTY_ISSUES.len() + seal_bytes
}

#[test]
fn shared_admission_charges_exact_definition_and_hash_bytes() {
    let list = base_list();
    let charge = shared_fill_charge(&list, 101);
    for budget in [charge - 1, charge] {
        let mut rig = Rig::holding(&list, budget);
        rig.panels(&[("p", "jira@2/fills")]);
        rig.approve_all();
        rig.finish_runs();
        let kept = rig.sched.last_good(&rig.space, "p");
        assert_eq!(kept.is_some(), budget == charge);
        if let Some(good) = kept {
            assert_eq!(good.bytes, EMPTY_ISSUES.len());
            assert_eq!(good.kind.as_ref().unwrap().definition.as_str(), list);
        }
    }
}

#[test]
fn last_owner_release_makes_an_obsolete_hash_unavailable() {
    let list = base_list();
    let initial_hash = kind_hash("acme/list", 1, &list);
    let budget = shared_fill_charge(&list, 101) + shared_fill_charge(&list, 102);
    let mut rig = Rig::holding(&list, budget);
    rig.panels(&[("p", "jira@2/fills"), ("q", "jira@2/fills")]);
    rig.approve_all();
    rig.finish_runs();
    assert!(rig.sched.last_good(&rig.space, "p").is_some());
    assert!(rig.sched.last_good(&rig.space, "q").is_some());
    rig.reinstall_acme(&list.replace("List", "Next"));
    let mut runs = std::mem::take(&mut rig.runs);
    assert_eq!(runs.len(), 2);
    // Keep each replacement at the same charge as the initial result.
    rig.finish_order(&runs.remove(0));
    assert!(rig
        .sched
        .kind_definition(&rig.space, &initial_hash)
        .is_some());
    rig.finish_order(&runs.remove(0));
    assert!(rig
        .sched
        .kind_definition(&rig.space, &initial_hash)
        .is_none());
}

#[test]
fn dependent_readers_use_client_targets_and_keep_default_status_neutral() {
    let mut rig = Rig::new(&base_list());
    rig.panels(&[
        ("explicit", "jira@2/follows"),
        ("default", "jira@2/default-reader"),
    ]);
    rig.approve_all();
    assert_eq!(rig.runs.len(), 2);
    assert!(rig.runs.iter().all(|run| run.s2.selection.is_some()));
    rig.finish_runs();
    for panel in ["explicit", "default"] {
        let id = rig
            .sched
            .client_view(&rig.space, panel, ConnectionId(1), Millis(NOW))
            .result_id()
            .unwrap();
        assert_eq!(
            rig.sched
                .current_client_result(&rig.space, panel, ConnectionId(1), id)
                .unwrap()
                .text
                .as_ref(),
            "[]"
        );
        assert_eq!(
            rig.sched
                .client_announcements(&rig.space, ConnectionId(1), Millis(NOW))[panel]
                .result
                .as_ref()
                .unwrap()
                .result_id,
            id
        );
        assert_eq!(rig.sched.streamable_id(&rig.space, panel), None);
        assert!(rig.sched.current_result(&rig.space, panel, id).is_err());
        let default = rig
            .sched
            .statuses(&rig.space, Millis(NOW))
            .into_iter()
            .find(|status| status.panel == panel)
            .unwrap()
            .run
            .unwrap();
        assert_eq!(default.generation, 0);
        assert!(!default.queued && !default.deferred && !default.running);
        assert_eq!(default.dropped, 0);
        assert!(default.last.is_none() && default.last_good.is_none() && default.stream.is_none());
    }
    assert_eq!(
        rig.sched.refresh(&rig.space, "explicit", Millis(NOW)),
        Err(combined::core::RefreshRefusal::FollowedInputRequired)
    );
    rig.sched
        .refresh_for_connection(&rig.space, "explicit", ConnectionId(1), Millis(NOW))
        .unwrap();
    rig.step();
    assert_eq!(rig.runs.len(), 1);
    assert_eq!(rig.runs[0].panel, "explicit");
    assert!(rig.runs[0].s2.selection.is_some());
    rig.finish_runs();
    rig.sched.tick(Millis(NOW + 10_000));
    rig.step();
    assert_eq!(rig.runs.len(), 1);
    assert_eq!(rig.runs[0].panel, "default");
    assert!(rig.runs[0].s2.selection.is_some());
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
    rig.finish_order(&late);
    assert_eq!(rig.sched.last_good(&rig.space, "p"), Some(&first));
    assert!(rig
        .sched
        .kind_definition(&rig.space, late.kind.as_ref().unwrap().kind_hash())
        .is_none());
    rig.finish_order(&next);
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
    let announcements = rig
        .sched
        .client_announcements(&rig.space, ConnectionId(1), Millis(NOW));
    let announced = &announcements[id];
    assert_eq!(announced.state, PanelState::Failed);
    assert_eq!(
        announced.error,
        Some(("kind_missing".to_owned(), message.to_owned()))
    );
    let result = announced.result.as_ref().expect("the result is announced");
    assert!(result.failed, "the announcement greys the result");
    if rig.sched.is_dependent(&rig.space, id) {
        assert!(rig
            .sched
            .current_client_result(&rig.space, id, ConnectionId(1), result.result_id)
            .is_ok());
    } else {
        assert!(rig
            .sched
            .current_result(&rig.space, id, result.result_id)
            .is_ok());
    }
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
fn a_followed_kind_removal_empties_the_client_and_keeps_the_kind_missing_problem() {
    let mut rig = Rig::running(&base_list(), "p", "jira@2/follows");
    let old = rig
        .sched
        .client_view(&rig.space, "p", ConnectionId(1), Millis(NOW))
        .result_id()
        .unwrap();
    rig.trust.uninstall(&Scope::Host, "acme");
    rig.sync();
    let status = rig.status("p");
    let problem = status.problem.unwrap();
    assert_eq!(problem.code, ProblemCode::KindMissing);
    assert_eq!(problem.message,
        "This panel follows acme@1/list, which isn't installed on this host: the plugin acme isn't installed");
    assert_eq!(status.state, PanelState::Failed);
    assert!(rig.runs.is_empty());
    assert!(rig
        .sched
        .client_view(&rig.space, "p", ConnectionId(1), Millis(NOW))
        .is_empty());
    assert!(rig
        .sched
        .current_client_result(&rig.space, "p", ConnectionId(1), old)
        .is_err());
    let announced = rig
        .sched
        .client_announcements(&rig.space, ConnectionId(1), Millis(NOW));
    assert_eq!(announced["p"].state, PanelState::Failed);
    assert!(announced["p"].result.is_none());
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

#[test]
fn kind_listing_and_space_kind_wait_for_the_lockfiles_first_read() {
    let mut rig = Rig::loading(&base_list(), RESULTS_MAX_BYTES);
    let list = KindRef::parse("acme@1/list").unwrap();
    assert!(rig.sched.kind_listing(&rig.space).is_none());
    assert!(rig.sched.space_kind(&rig.space, &list).is_none());

    rig.sched
        .apply_space_file(&rig.space, SpaceFile::Lock, stored(None), Millis(NOW), WALL);
    let listed = rig.sched.kind_listing(&rig.space).unwrap();
    let names: Vec<String> = listed
        .iter()
        .map(|entry| entry.reference.to_string())
        .collect();
    assert_eq!(names.len(), 10);
    assert!(names[..7].iter().all(|name| name.starts_with("combine@1/")));
    assert_eq!(&names[7..], ["acme@1/list", "jira@2/detail", "jira@2/seed"]);
    assert!(listed[..7].iter().all(|entry| entry.availability.is_none()));
    assert!(listed[7..]
        .iter()
        .all(|entry| entry.availability == Some(ListedAvailability::Available)));
    let kind = rig.sched.space_kind(&rig.space, &list).unwrap().unwrap();
    assert_eq!(kind.kind_hash(), listed[7].kind.kind_hash());
}

#[test]
fn kind_listing_waits_for_the_first_trust_snapshot() {
    let trust = FixedHostTrust::new();
    trust.install(
        Scope::Host,
        &[
            ("plugin.json", ACME),
            ("l.js", LOADER),
            ("kinds/list.json", &base_list()),
        ],
    );
    let mut sched = Scheduler::new_selection_aware(
        SchedulerSettings {
            limits: SchedulerLimits {
                host_permits: 4,
                space_permits: 4,
                queue_max: QUEUE_MAX,
                results_max_bytes: RESULTS_MAX_BYTES,
            },
            timing: SchedulerTiming {
                busy_retry_ms: 1_000,
            },
        },
        Default::default(),
    );
    let space = SpaceId("/work/p".to_owned());
    let list = KindRef::parse("acme@1/list").unwrap();
    sched.add_space(&space);
    sched.apply_space_file(&space, SpaceFile::Lock, stored(None), Millis(NOW), WALL);
    assert!(sched.kind_listing(&space).is_none());
    assert!(sched.space_kind(&space, &list).is_none());

    sched.trust_changed(trust.current(), Millis(NOW), WALL);
    assert_eq!(sched.kind_listing(&space).unwrap().len(), 8);
    assert!(sched.space_kind(&space, &list).unwrap().is_ok());
}

const MAPS: &str = r#"{"version":1,"name":"maps","release":"1.0.0","panels":{"map":{
"title":"Map","page":"pages/map","loader":"l.js","refresh":{"interval_secs":60},
"selects":["file","layer"],"follows":["file","layer"],"loads_for":["file"]}}}"#;

const FIRST: ConnectionId = ConnectionId(1);
const SECOND: ConnectionId = ConnectionId(2);

/// The page of a plugin, whose loader runs for `file`.
struct PageRig(Rig);

impl PageRig {
    fn new() -> PageRig {
        combined::core::allow_page_types();
        let mut rig = Rig::new(&base_list());
        rig.trust.install(
            Scope::Host,
            &[
                ("plugin.json", MAPS),
                ("l.js", LOADER),
                ("pages/map/index.html", "<h1>map</h1>"),
            ],
        );
        rig.sync();
        rig.panels(&[("map", "maps@1/map")]);
        assert!(rig.runs.is_empty(), "nothing runs before the approval");
        rig.approve_all();
        PageRig(rig)
    }

    fn select(&mut self, connection: ConnectionId, key: &str, value: serde_json::Value) {
        let rig = &mut self.0;
        let mut turn = rig
            .selections
            .scheduling_turn(&rig.space, &rig.panels, &mut rig.sched)
            .unwrap();
        let gesture = SelectionOperation::Gesture(NonNullSelectionValue::from_json(value));
        let applied = turn.apply(connection, key, gesture).unwrap();
        assert!(
            matches!(
                applied,
                combined::core::SelectionOutcome::Applied {
                    value_changed: true,
                    ..
                }
            ),
            "{applied:?}"
        );
        let batch = turn.seal();
        rig.sched
            .apply_selection_turn(
                batch,
                Millis(NOW),
                Scheduler::publication_context(&mut rig.bus, WALL, &mut || Some(7)),
            )
            .unwrap();
        rig.step();
    }

    /// The one run that is under way, and what its loader is told is selected.
    fn run(&mut self) -> (RunOrder, serde_json::Value) {
        assert_eq!(self.0.runs.len(), 1);
        let order = self.0.runs.pop().unwrap();
        let selection = order.s2.selection.as_ref().unwrap();
        let told = serde_json::json!(selection.state);
        (order, told)
    }

    /// Ends the run with this value, or fails it.
    fn finish(&mut self, order: &RunOrder, value: Option<&str>) {
        let rig = &mut self.0;
        let output = match value {
            Some(value) => LoaderOutput::Returned(
                serde_json::json!({"type": "combine/page@1", "records": [value]}).to_string(),
            ),
            None => LoaderOutput::Returned("[]".to_owned()),
        };
        let completion = order.s2.validation.validate(
            RecordTypeRegistry::shipped().unwrap(),
            &LoaderRun {
                output,
                trace: Trace::default(),
                finished_ms: WALL,
                stream: None,
            },
        );
        rig.sched.apply_run_with_events(
            order.ticket,
            completion,
            Millis(NOW),
            Scheduler::publication_context(&mut rig.bus, WALL, &mut || Some(7)),
        );
        rig.step();
    }

    /// What the connection's app is told: the value it has, and how it is marked.
    fn shown(&self, connection: ConnectionId) -> Option<(String, LastGoodMark)> {
        let rig = &self.0;
        let told = rig
            .sched
            .client_announcements(&rig.space, connection, Millis(NOW));
        assert!(!told["map"].selection_empty, "a page is never told so");
        let result = told["map"].result.as_ref()?;
        let good = rig
            .sched
            .current_client_result(&rig.space, "map", connection, result.result_id)
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(&good.text).unwrap();
        let value = value["records"][0].as_str().unwrap().to_owned();
        let mark = match (result.failed, result.stale) {
            (true, _) => LastGoodMark::Failed,
            (false, true) => LastGoodMark::Stale,
            (false, false) => LastGoodMark::Current,
        };
        Some((value, mark))
    }

    fn tick(&mut self, at: u64) {
        self.0.sched.tick(Millis(at));
        self.0.step();
    }
}

fn shown(value: &str, mark: LastGoodMark) -> Option<(String, LastGoodMark)> {
    Some((value.to_owned(), mark))
}

#[test]
fn a_page_loads_with_nothing_selected() {
    use combined::model::Provenance;
    use serde_json::json;
    use LastGoodMark::{Current, Failed, Stale};

    let mut page = PageRig::new();
    // Never set. The first run fails, and Retry runs it again.
    let (order, told) = page.run();
    assert_eq!(told, json!({}));
    page.finish(&order, None);
    assert_eq!(page.shown(FIRST), None);
    let space = page.0.space.clone();
    let retried = page
        .0
        .sched
        .retry_failed(&space, "map", FIRST, order.generation, Millis(NOW));
    assert!(retried.unwrap().is_some());
    page.0.step();
    let (order, told) = page.run();
    assert_eq!(told, json!({}));
    page.finish(&order, Some("overview"));
    assert_eq!(page.shown(FIRST), shown("overview", Current));

    // A key the page only follows runs nothing.
    page.select(FIRST, "layer", json!("core"));
    assert!(page.0.runs.is_empty());
    assert_eq!(page.shown(FIRST), shown("overview", Current));

    // Set: the old value is out of date until the run ends.
    page.select(FIRST, "file", json!("a.rs"));
    assert_eq!(page.shown(FIRST), shown("overview", Stale));
    let (order, told) = page.run();
    assert_eq!(told, json!({"file": "a.rs"}));
    page.finish(&order, Some("a"));
    assert_eq!(page.shown(FIRST), shown("a", Current));

    // Cleared: what it had for nothing selected comes back, out of date until the run ends.
    page.select(FIRST, "file", json!(null));
    assert_eq!(page.shown(FIRST), shown("overview", Stale));
    let (order, told) = page.run();
    assert_eq!(told, json!({}));
    page.finish(&order, Some("overview 2"));
    assert_eq!(page.shown(FIRST), shown("overview 2", Current));

    // Refresh, as the tile sends it.
    let told = page
        .0
        .sched
        .client_announcements(&space, FIRST, Millis(NOW));
    let result = told["map"].result.clone().unwrap();
    let revision = page.0.sched.statuses(&space, Millis(NOW))[0].revision;
    let generation = result.target_generation.unwrap();
    let offer = Some((revision, generation, result.result_id));
    let refresh = |page: &mut PageRig, provenance, at| {
        let draw = (result.result_id, Some(generation), provenance);
        let refreshed =
            page.0
                .sched
                .refresh_from_view(&space, "map", FIRST, draw, offer, Millis(at));
        page.0.step();
        refreshed.unwrap()
    };
    assert_eq!(refresh(&mut page, Provenance::Automatic, NOW), None);
    assert!(refresh(&mut page, Provenance::Gesture, NOW).is_some());
    let (order, told) = page.run();
    assert_eq!(told, json!({}));
    page.finish(&order, None);
    assert_eq!(page.shown(FIRST), shown("overview 2", Failed));

    // The interval.
    page.tick(NOW + 59_999);
    assert!(page.0.runs.is_empty());
    page.tick(NOW + 60_000);
    let (order, told) = page.run();
    assert_eq!(told, json!({}));
    page.finish(&order, Some("overview 3"));
    assert_eq!(page.shown(FIRST), shown("overview 3", Current));
}

#[test]
fn a_cleared_page_keeps_its_old_value_until_the_run_ends() {
    use serde_json::json;
    use LastGoodMark::{Current, Stale};

    let mut page = PageRig::new();
    // The run for nothing selected is overtaken, so there is no result of it to go back to.
    let (first, _) = page.run();
    page.select(FIRST, "file", json!("a.rs"));
    let (order, _) = page.run();
    page.finish(&first, Some("overview"));
    assert_eq!(page.shown(FIRST), None);
    page.finish(&order, Some("a"));
    page.select(FIRST, "file", json!(null));
    assert_eq!(page.shown(FIRST), shown("a", Stale));
    let (order, told) = page.run();
    assert_eq!(told, json!({}));
    page.finish(&order, Some("overview"));
    assert_eq!(page.shown(FIRST), shown("overview", Current));
}

#[test]
fn each_window_has_its_pages_result() {
    use serde_json::json;
    use LastGoodMark::Current;

    let mut page = PageRig::new();
    let (order, _) = page.run();
    page.finish(&order, Some("overview"));
    page.0.sched.connect_selection(SECOND);
    page.0.sched.invalidate_selection(&page.0.space.clone());
    page.0.step();
    let (order, told) = page.run();
    assert_eq!(told, json!({}), "the second window has nothing selected");
    page.finish(&order, Some("overview 2"));
    page.select(FIRST, "file", json!("a.rs"));
    let (order, _) = page.run();
    page.finish(&order, Some("a"));
    page.select(SECOND, "file", json!("b.rs"));
    let (order, _) = page.run();
    page.finish(&order, Some("b"));
    assert_eq!(page.shown(FIRST), shown("a", Current));
    assert_eq!(page.shown(SECOND), shown("b", Current));
    page.select(SECOND, "file", json!(null));
    let (order, _) = page.run();
    page.finish(&order, Some("overview 3"));
    assert_eq!(page.shown(FIRST), shown("a", Current));
    assert_eq!(page.shown(SECOND), shown("overview 3", Current));
}

#[test]
fn an_agent_names_nothing_selected_only_for_a_page() {
    use combined::core::{ExplicitStatus, SelectionReadRefusal, SelectionRefreshRefusal};

    let mut page = PageRig::new();
    let (order, _) = page.run();
    page.finish(&order, Some("overview"));
    let space = page.0.space.clone();
    let sched = &mut page.0.sched;
    sched
        .refresh_explicit(&space, "map", BTreeMap::new(), None, Millis(NOW))
        .unwrap();
    page.0.step();
    let (order, told) = page.run();
    assert_eq!(told, serde_json::json!({}));
    page.finish(&order, Some("mine"));
    let status = page
        .0
        .sched
        .explicit_status(&space, "map", BTreeMap::new(), None);
    let Ok(ExplicitStatus::Attempt { last, .. }) = status else {
        panic!("no attempt: {status:?}");
    };
    assert_eq!(last.unwrap().outcome, RunOutcome::Ok);
    assert_eq!(
        page.shown(FIRST),
        shown("overview", LastGoodMark::Current),
        "the window keeps its own"
    );

    let mut rig = Rig::running(&base_list(), "follows", "jira@2/follows");
    let refused = rig
        .sched
        .refresh_explicit(&space, "follows", BTreeMap::new(), None, Millis(NOW));
    assert_eq!(
        refused,
        Err(SelectionRefreshRefusal::Input(
            SelectionReadRefusal::InvalidInput
        ))
    );
}
