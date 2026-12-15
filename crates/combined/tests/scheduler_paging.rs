#![cfg(feature = "test-support")]
//! Later pages of a paged panel in the scheduler: what a target may ask for, the page run and its
//! generation, the kept pages and the page cache, and what a first page, an event, an evaluation
//! change or the interval does to them. Every test drives `Scheduler` with explicit times.

use std::collections::BTreeMap;

use combine_protocol::{HostId, TermId};
use combined::core::{
    canonical_json, AppendTime, Audience, BuiltIn, BuiltInNote, ConnectionId, DependentCacheLimits,
    EventBus, EventLimits, IdSource, NonNullSelectionValue, PageRefusal, PageRunState, PanelFolder,
    PanelRead, PanelStore, PanelTiming, RecordTypeRegistry, RefreshRefusal, RunOrder, RunOutcome,
    RunTicket, Scheduler, SchedulerEffect, SchedulerLimits, SchedulerSettings, SchedulerTiming,
    SelectionOperation, SelectionReadRefusal, SelectionStore, PAGES_MAX, PANEL_FILE, QUEUE_MAX,
    RESULTS_MAX_BYTES,
};
use combined::model::{ContentHash, Millis, Provenance, Scope, SpaceFile, SpaceId};
use combined::ports::{
    DirListing, EntryKind, HostTrust, ListedEntry, LoaderOutput, LoaderRun, PageContext,
    StoreError, StoreRevision, StoredFile, Trace,
};
use combined::testing::FixedHostTrust;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const LOADER: &str = "export default function load(ctx) { return []; }";
const T0: u64 = 1_000;
const WALL: u64 = 5_000_000;

const LIST: &str = r#"{"version":1,"title":"List","record":"combine/issue@1","paging":{"mode":"append","key":"/ref"},"view":{}}"#;
const SNAP: &str = r#"{"version":1,"title":"List","record":"combine/issue@1","paging":{"mode":"snapshot","key":"/ref"},"view":{}}"#;
const PDETAIL: &str = r#"{"version":1,"title":"P","record":"combine/issue@1","selection":{"reads":"selected_issue"},"paging":{"mode":"append","key":"/ref"},"view":{}}"#;
const SEED: &str = r#"{"version":1,"title":"Fixture setter","record":"combine/log@1","selection":{"sets":"selected_issue","value":"/message","schema":{"type":"object"}},"view":{}}"#;

const ACME: &str = r#"{"version":1,"name":"acme","release":"1.0.0","kinds":["list","snap"],
"panels":{}}"#;

const JIRA: &str = r#"{"version":1,"name":"jira","release":"2.0.0","kinds":["pdetail","seed"],
"panels":{
  "appends":{"title":"Appends","kind":"acme@1/list","loader":"l.js"},
  "snapshots":{"title":"Snapshots","kind":"acme@1/snap","loader":"l.js"},
  "plain":{"title":"Plain","produces":"combine/issue@1","loader":"l.js"},
  "heard":{"title":"Heard","kind":"acme@1/list","loader":"l.js","refresh":{"on_event":[{"topic":"terminal.*"}]}},
  "ticking":{"title":"Ticking","kind":"acme@1/list","loader":"l.js","refresh":{"interval_secs":30}},
  "fixture-setter":{"title":"Fixture setter","kind":"jira@2/seed","loader":"l.js"},
  "follows":{"title":"Follows","kind":"jira@2/pdetail","reads":["jira@2/seed"],"loader":"l.js"}}}"#;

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

fn install(trust: &FixedHostTrust) {
    trust.install(
        Scope::Host,
        &[
            ("plugin.json", ACME),
            ("l.js", LOADER),
            ("kinds/list.json", LIST),
            ("kinds/snap.json", SNAP),
        ],
    );
    trust.install(
        Scope::Host,
        &[
            ("plugin.json", JIRA),
            ("l.js", LOADER),
            ("kinds/pdetail.json", PDETAIL),
            ("kinds/seed.json", SEED),
        ],
    );
}

fn issue(id: &str) -> Value {
    json!({
        "ref": {"backend":"github","site":"github.com","scope":"acme/app","id":id},
        "title":"Issue", "state":"Open", "native_state":"open",
        "url":"https://example.test/issue", "assignees":[], "labels":[],
        "updated_at":"1970-01-01T00:00:00Z"
    })
}

fn page_text(ids: &[&str], next: Option<&str>, truncated: bool) -> String {
    json!({
        "type": "combine/issue@1",
        "records": ids.iter().map(|id| issue(id)).collect::<Vec<_>>(),
        "page": {"next_cursor": next, "truncated": truncated}
    })
    .to_string()
}

struct Rig {
    sched: Scheduler,
    trust: FixedHostTrust,
    space: SpaceId,
    revision: u64,
    runs: Vec<RunOrder>,
    cancelled: Vec<RunTicket>,
    bus: EventBus,
    epoch: u64,
    panels: PanelStore,
    selections: SelectionStore,
    ids: Ids,
    seed: Option<Value>,
    /// A selection the connection changes to in the next turn.
    gesture: Option<Value>,
    now: u64,
}

impl Rig {
    fn new() -> Rig {
        Rig::with_limits(DependentCacheLimits::default())
    }

    /// A rig whose dependent results cache and page cache have `limits`.
    fn with_limits(limits: DependentCacheLimits) -> Rig {
        let trust = FixedHostTrust::new();
        install(&trust);
        let space = SpaceId("/work/p".to_owned());
        let mut rig = Rig {
            sched: Scheduler::new_selection_aware(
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
                limits,
            ),
            trust,
            space: space.clone(),
            revision: 0,
            runs: Vec::new(),
            cancelled: Vec::new(),
            bus: EventBus::new(HostId("test".to_owned()), EventLimits::default()),
            epoch: 1,
            panels: PanelStore::new(PanelTiming::default()),
            selections: SelectionStore::new().unwrap(),
            ids: Ids(100),
            seed: None,
            gesture: None,
            now: T0,
        };
        rig.sync();
        rig.sched.add_space(&space);
        rig.sched.connect_selection(ConnectionId(1));
        rig.panels.start(Millis(T0));
        rig.panels.add_space(&space, Millis(T0));
        rig.step();
        for file in [SpaceFile::Settings, SpaceFile::Lock] {
            rig.sched
                .apply_space_file(&rig.space, file, stored(None), Millis(T0), WALL);
        }
        rig.step();
        rig
    }

    /// The panels placed and approved; the first runs wait in `runs`.
    fn placed(list: &[&str]) -> Rig {
        Rig::placed_in(Rig::new(), list)
    }

    fn placed_in(mut rig: Rig, list: &[&str]) -> Rig {
        let members: Vec<(&str, String)> = list
            .iter()
            .map(|id| (*id, format!("jira@2/{id}")))
            .collect();
        let refs: Vec<(&str, &str)> = members
            .iter()
            .map(|(id, reference)| (*id, reference.as_str()))
            .collect();
        rig.panels(&refs);
        rig.approve_all();
        rig
    }

    /// One panel placed, approved, and its first page finished offering `c1`.
    fn paged(id: &str) -> Rig {
        let mut rig = Rig::placed(&[id]);
        let first = rig.take(id);
        rig.finish_with(&first, &page_text(&["1", "2"], Some("c1"), false));
        rig
    }

    fn at(&self) -> Millis {
        Millis(self.now)
    }

    fn step(&mut self) {
        loop {
            if self.sched.selection_dirty(&self.space) {
                let mut turn = self
                    .selections
                    .scheduling_turn(&self.space, &self.panels, &mut self.sched)
                    .unwrap();
                if let Some(value) = self.seed.clone() {
                    let operation = SelectionOperation::Restore(
                        NonNullSelectionValue::from_json(value).unwrap(),
                    );
                    if turn
                        .apply(ConnectionId(1), "selected_issue", operation)
                        .is_some()
                    {
                        self.seed = None;
                    }
                }
                if let Some(value) = self.gesture.take() {
                    let operation = SelectionOperation::Gesture(Some(
                        NonNullSelectionValue::from_json(value).unwrap(),
                    ));
                    turn.apply(ConnectionId(1), "selected_issue", operation);
                }
                let batch = turn.seal();
                self.sched
                    .apply_selection_turn(
                        batch,
                        Millis(self.now),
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
                match effect {
                    SchedulerEffect::Run(order) if order.panel == "fixture-setter" => {
                        self.finish_with(&order, "[]");
                    }
                    SchedulerEffect::Run(order) => self.runs.push(order),
                    SchedulerEffect::Cancel(ticket) => self.cancelled.push(ticket),
                    _ => {}
                }
            }
        }
        self.sched.queue_consistency().unwrap();
    }

    fn sync(&mut self) {
        self.sched
            .trust_changed(self.trust.current(), self.at(), WALL);
        self.step();
    }

    fn panels(&mut self, list: &[(&str, &str)]) {
        self.revision += 1;
        let mut members = list.to_vec();
        if list
            .iter()
            .any(|(_, reference)| *reference == "jira@2/follows")
        {
            members.push(("fixture-setter", "jira@2/fixture-setter"));
            self.seed = Some(json!({"id":"1"}));
        }
        self.sched.invalidate_selection(&self.space);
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
            self.at(),
        );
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
                self.at(),
                &mut self.ids,
            );
        }
        let entries = self.panels.plugin_panels(&self.space);
        self.sched.set_panels(&self.space, entries, self.at(), WALL);
        self.step();
    }

    fn approve_all(&mut self) {
        for status in self.sched.statuses(&self.space, self.at()) {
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

    /// Takes away every approval, as the owner revoking them would.
    fn revoke(&mut self) {
        let fresh = FixedHostTrust::new();
        install(&fresh);
        self.sched.trust_changed(fresh.current(), self.at(), WALL);
        self.step();
    }

    /// The oldest run of `panel` in flight.
    fn take(&mut self, panel: &str) -> RunOrder {
        let at = self
            .runs
            .iter()
            .position(|order| order.panel == panel)
            .unwrap_or_else(|| panic!("no run of {panel} is waiting"));
        self.runs.remove(at)
    }

    fn finish_with(&mut self, order: &RunOrder, text: &str) {
        let completion = order.s2.validation.validate(
            RecordTypeRegistry::shipped().unwrap(),
            &LoaderRun {
                output: LoaderOutput::Returned(text.to_owned()),
                trace: Trace::default(),
                finished_ms: WALL,
                stream: None,
            },
        );
        self.sched.apply_run_with_events(
            order.ticket,
            completion,
            self.at(),
            Scheduler::publication_context(&mut self.bus, WALL, &mut || {
                self.epoch += 1;
                Some(self.epoch)
            }),
        );
        self.step();
    }

    fn request(
        &mut self,
        panel: &str,
        audience: Audience,
        cursor: &str,
    ) -> Result<u64, PageRefusal> {
        let result = self
            .sched
            .request_page(&self.space, panel, audience, cursor, self.at());
        self.step();
        result.map(|refreshed| refreshed.generation)
    }

    /// Asks for a shared target's page and takes its run.
    fn page(&mut self, panel: &str, cursor: &str) -> RunOrder {
        self.request(panel, Audience::Shared, cursor).unwrap();
        self.take(panel)
    }

    fn refresh(&mut self, panel: &str) {
        self.sched.refresh(&self.space, panel, self.at()).unwrap();
        self.step();
    }

    fn cancels(&mut self) -> Vec<RunTicket> {
        std::mem::take(&mut self.cancelled)
    }

    fn tick(&mut self, at: u64) {
        self.now = at;
        self.sched.tick(self.at());
        self.step();
    }

    fn pull(&mut self) {
        self.sched.pull_events(&self.bus, self.at());
        self.step();
    }

    fn finished(&mut self) {
        let note = BuiltInNote {
            space: self.space.clone(),
            event: BuiltIn::TerminalFinished {
                terminal: TermId("t1".to_owned()),
                exit_code: Some(0),
            },
        };
        let at = AppendTime {
            now: self.at(),
            time_ms: self.now,
        };
        self.bus.publish(note, at, &mut self.ids);
    }

    fn kept(&self, panel: &str, audience: Audience) -> Vec<(String, u64)> {
        self.sched
            .kept_pages(&self.space, panel, audience)
            .iter()
            .map(|page| (page.cursor.to_owned(), page.result_id))
            .collect()
    }

    fn cursors(&self, panel: &str) -> Vec<String> {
        self.kept(panel, Audience::Shared)
            .into_iter()
            .map(|(cursor, _)| cursor)
            .collect()
    }

    fn cache(&self, panel: &str) -> Vec<u64> {
        self.sched.page_cache_ids(&self.space, panel)
    }

    fn offer(&self, panel: &str) -> Option<&str> {
        self.sched.page_offer(&self.space, panel, Audience::Shared)
    }

    fn good(&self, panel: &str) -> u64 {
        self.sched.last_good_id(&self.space, panel).unwrap()
    }
}

#[test]
fn a_paged_panels_first_page_runs_with_a_null_cursor() {
    let mut rig = Rig::placed(&["appends", "plain"]);
    assert_eq!(rig.take("appends").page, Some(PageContext { cursor: None }));
    assert_eq!(rig.take("plain").page, None);
}

#[test]
fn append_keeps_each_later_page_in_order() {
    let mut rig = Rig::paged("appends");
    let first = rig.good("appends");
    assert_eq!(rig.offer("appends"), Some("c1"));
    let one = rig.page("appends", "c1");
    assert_eq!(
        one.page,
        Some(PageContext {
            cursor: Some("c1".to_owned())
        })
    );
    rig.finish_with(&one, &page_text(&["3"], Some("c2"), false));
    assert_eq!(rig.offer("appends"), Some("c2"));
    let two = rig.page("appends", "c2");
    rig.finish_with(&two, &page_text(&["4"], None, false));
    let kept = rig.kept("appends", Audience::Shared);
    assert_eq!(
        kept.iter()
            .map(|(cursor, _)| cursor.as_str())
            .collect::<Vec<_>>(),
        ["c1", "c2"]
    );
    let ids: Vec<u64> = kept.iter().map(|(_, id)| *id).collect();
    assert_eq!(rig.cache("appends"), ids);
    for page in rig
        .sched
        .kept_pages(&rig.space, "appends", Audience::Shared)
    {
        assert!(page.result.is_some());
    }
    assert_eq!(rig.offer("appends"), None);
    assert_eq!(rig.good("appends"), first);
}

#[test]
fn snapshot_keeps_only_the_latest_later_page() {
    let mut rig = Rig::paged("snapshots");
    let one = rig.page("snapshots", "c1");
    rig.finish_with(&one, &page_text(&["3"], Some("c2"), false));
    let two = rig.page("snapshots", "c2");
    rig.finish_with(&two, &page_text(&["4"], Some("c3"), false));
    let kept = rig.kept("snapshots", Audience::Shared);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].0, "c2");
    assert_eq!(rig.cache("snapshots"), [kept[0].1]);
    assert_eq!(rig.offer("snapshots"), Some("c3"));
}

#[test]
fn a_refresh_discards_later_pages_and_reruns_the_first_page() {
    let mut rig = Rig::paged("appends");
    let one = rig.page("appends", "c1");
    rig.finish_with(&one, &page_text(&["3"], Some("c2"), false));
    let two = rig.page("appends", "c2");
    rig.finish_with(&two, &page_text(&["4"], Some("c3"), false));
    assert_eq!(rig.cursors("appends"), ["c1", "c2"]);

    rig.refresh("appends");
    let rerun = rig.take("appends");
    assert_eq!(rerun.page, Some(PageContext { cursor: None }));
    assert_eq!(
        rig.request("appends", Audience::Shared, "c3"),
        Err(PageRefusal::Busy)
    );
    assert_eq!(rig.cursors("appends"), ["c1", "c2"]);

    rig.finish_with(&rerun, &page_text(&["1"], Some("d1"), false));
    assert!(rig.kept("appends", Audience::Shared).is_empty());
    assert!(rig.cache("appends").is_empty());
    assert_eq!(rig.offer("appends"), Some("d1"));
    assert_eq!(
        rig.request("appends", Audience::Shared, "c2"),
        Err(PageRefusal::NotOffered)
    );
}

#[test]
fn a_first_page_that_fails_keeps_later_pages() {
    let mut rig = Rig::paged("appends");
    let one = rig.page("appends", "c1");
    rig.finish_with(&one, &page_text(&["3"], Some("c2"), false));
    let kept = rig.kept("appends", Audience::Shared);
    rig.refresh("appends");
    let rerun = rig.take("appends");
    rig.finish_with(&rerun, "[]");
    assert_eq!(rig.kept("appends", Audience::Shared), kept);
    assert_eq!(rig.cache("appends").len(), 1);
    assert_eq!(rig.offer("appends"), Some("c2"));
}

#[test]
fn a_late_page_is_dropped_after_a_refresh() {
    let mut rig = Rig::paged("appends");
    let late = rig.page("appends", "c1");
    rig.refresh("appends");
    assert!(rig.cancels().contains(&late.ticket));
    let rerun = rig.take("appends");
    rig.finish_with(&late, &page_text(&["3"], Some("c2"), false));
    assert!(rig.kept("appends", Audience::Shared).is_empty());
    assert!(rig.cache("appends").is_empty());
    assert!(rig
        .sched
        .last_page_run(&rig.space, "appends", Audience::Shared)
        .is_none());
    rig.finish_with(&rerun, &page_text(&["5"], None, false));
    assert_eq!(
        rig.good("appends"),
        rig.sched.last_good_id(&rig.space, "appends").unwrap()
    );
    let good = rig.sched.last_good(&rig.space, "appends").unwrap();
    assert_eq!(good.generation, rerun.generation);
}

#[test]
fn a_cursor_the_latest_page_did_not_offer_is_refused_without_a_run() {
    let mut rig = Rig::paged("appends");
    let refused = |rig: &mut Rig, cursor: &str, expect: PageRefusal| {
        assert_eq!(
            rig.request("appends", Audience::Shared, cursor),
            Err(expect)
        );
        assert!(rig.runs.is_empty());
    };
    refused(&mut rig, "nope", PageRefusal::NotOffered);
    let one = rig.page("appends", "c1");
    assert_eq!(
        rig.request("appends", Audience::Shared, "c1"),
        Err(PageRefusal::Busy)
    );
    rig.finish_with(&one, &page_text(&["3"], Some("c2"), false));
    refused(&mut rig, "c1", PageRefusal::NotOffered);
    let two = rig.page("appends", "c2");
    rig.finish_with(&two, &page_text(&["4"], None, false));
    refused(&mut rig, "c2", PageRefusal::NotOffered);
    refused(&mut rig, "c3", PageRefusal::NotOffered);

    let mut rig = Rig::paged("appends");
    rig.refresh("appends");
    let rerun = rig.take("appends");
    rig.finish_with(&rerun, &page_text(&["9"], Some("t1"), true));
    refused(&mut rig, "t1", PageRefusal::NotOffered);

    let mut rig = Rig::placed(&["plain"]);
    let first = rig.take("plain");
    rig.finish_with(&first, "[]");
    assert_eq!(
        rig.request("plain", Audience::Shared, "c1"),
        Err(PageRefusal::NotPaged)
    );
    assert!(rig.runs.is_empty());
}

#[test]
fn a_later_page_publishes_no_refreshed_event() {
    let mut rig = Rig::placed(&["appends"]);
    let first = rig.take("appends");
    let before = rig.bus.head(&rig.space);
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    let after_first = rig.bus.head(&rig.space);
    assert_ne!(after_first, before);
    let one = rig.page("appends", "c1");
    rig.finish_with(&one, &page_text(&["2"], None, false));
    assert_eq!(rig.bus.head(&rig.space), after_first);
    assert_eq!(rig.cursors("appends"), ["c1"]);
}

#[test]
fn a_failed_later_page_leaves_the_panel_as_it_was() {
    let mut rig = Rig::paged("appends");
    let good = rig.good("appends");
    let last = rig
        .sched
        .statuses(&rig.space, rig.at())
        .into_iter()
        .find(|status| status.panel == "appends")
        .unwrap()
        .run
        .unwrap()
        .last;
    for text in [
        page_text(&["7", "7"], Some("c2"), false),
        json!({
            "type": "combine/issue@1",
            "records": [{"title": "no ref"}],
            "page": {"next_cursor": null, "truncated": false}
        })
        .to_string(),
    ] {
        let one = rig.page("appends", "c1");
        rig.finish_with(&one, &text);
        let run = rig
            .sched
            .last_page_run(&rig.space, "appends", Audience::Shared)
            .unwrap();
        assert_eq!(run.outcome, RunOutcome::Failed);
        assert_eq!(run.code.as_deref(), Some("invalid_output"));
        assert!(rig.kept("appends", Audience::Shared).is_empty());
        assert!(rig.cache("appends").is_empty());
        assert_eq!(rig.good("appends"), good);
        assert_eq!(rig.offer("appends"), Some("c1"));
    }
    let now = rig
        .sched
        .statuses(&rig.space, rig.at())
        .into_iter()
        .find(|status| status.panel == "appends")
        .unwrap()
        .run
        .unwrap()
        .last;
    assert_eq!(now, last);
}

#[test]
fn a_page_runs_input_holds_its_cursor() {
    let mut rig = Rig::placed(&["appends"]);
    let first = rig.take("appends");
    let first_input = rig.sched.run_input(first.ticket).unwrap();
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    let mut expected: Value = serde_json::from_str(&first_input).unwrap();
    assert_eq!(expected["page"], Value::Null);
    assert_eq!(expected["state"], Value::Null);
    assert_eq!(expected["last"], Value::Null);
    assert_eq!(expected["params"], json!({}));
    assert_eq!(canonical_json(&expected), *first_input);
    let one = rig.page("appends", "c1");
    expected["page"] = json!("c1");
    assert_eq!(
        rig.sched.run_input(one.ticket).as_deref(),
        Some(canonical_json(&expected).as_str())
    );
}

#[test]
fn a_connections_later_pages_are_kept_for_its_target() {
    let mut rig = Rig::placed(&["follows"]);
    let client = Audience::Client(ConnectionId(1));
    let first = rig.take("follows");
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    let drawn = rig
        .sched
        .client_view(&rig.space, "follows", ConnectionId(1), rig.at())
        .result_id();
    assert!(drawn.is_some());

    let one = {
        rig.request("follows", client, "c1").unwrap();
        rig.take("follows")
    };
    let selection = one
        .s2
        .selection
        .as_ref()
        .expect("a client run has a selection");
    assert!(!selection.state.is_empty());
    assert_eq!(
        one.page,
        Some(PageContext {
            cursor: Some("c1".to_owned())
        })
    );
    rig.finish_with(&one, &page_text(&["2"], None, false));
    let kept = rig.kept("follows", client);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].0, "c1");
    assert_eq!(rig.cache("follows"), [kept[0].1]);
    assert_eq!(
        rig.sched
            .client_view(&rig.space, "follows", ConnectionId(1), rig.at())
            .result_id(),
        drawn
    );
    assert!(rig.kept("follows", Audience::Shared).is_empty());

    rig.gesture = Some(json!({"id":"2"}));
    rig.sched.invalidate_selection(&rig.space);
    rig.step();
    assert!(rig.kept("follows", client).is_empty());
    assert!(rig.cache("follows").is_empty());
}

fn explicit_state(id: &str) -> BTreeMap<String, Value> {
    BTreeMap::from([("selected_issue".to_owned(), json!({ "id": id }))])
}

impl Rig {
    fn refresh_explicit(&mut self, id: &str) {
        let at = self.at();
        self.sched
            .refresh_explicit(&self.space, "follows", explicit_state(id), None, at)
            .unwrap();
        self.step();
    }

    fn explicit_offer(&self) -> Option<&str> {
        self.sched
            .page_offer(&self.space, "follows", Audience::Explicit)
    }

    /// `follows` with its explicit slot's first page for issue 1 published and one later page
    /// kept, offering `c2`. Returns the kept page's result ID.
    fn explicit_paged() -> (Rig, u64) {
        let mut rig = Rig::placed(&["follows"]);
        let first = rig.take("follows");
        rig.finish_with(&first, &page_text(&["1"], None, false));
        rig.refresh_explicit("1");
        let explicit_first = rig.take("follows");
        rig.finish_with(&explicit_first, &page_text(&["1"], Some("c1"), false));
        rig.request("follows", Audience::Explicit, "c1").unwrap();
        let one = rig.take("follows");
        rig.finish_with(&one, &page_text(&["2"], Some("c2"), false));
        let kept = rig.kept("follows", Audience::Explicit);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].0, "c1");
        let cached = kept[0].1;
        assert!(rig.cache("follows").contains(&cached));
        assert_eq!(rig.explicit_offer(), Some("c2"));
        (rig, cached)
    }
}

#[test]
fn the_explicit_slot_pages_and_refuses_a_refresh_while_a_page_runs() {
    let mut rig = Rig::placed(&["follows"]);
    let first = rig.take("follows");
    rig.finish_with(&first, &page_text(&["1"], None, false));
    rig.refresh_explicit("1");
    let explicit_first = rig.take("follows");
    rig.finish_with(&explicit_first, &page_text(&["1"], Some("c1"), false));

    rig.request("follows", Audience::Explicit, "c1").unwrap();
    let one = rig.take("follows");
    assert_eq!(
        one.page,
        Some(PageContext {
            cursor: Some("c1".to_owned())
        })
    );
    let selection = one
        .s2
        .selection
        .as_ref()
        .expect("an explicit run has a selection");
    assert!(!selection.state.is_empty());
    let at = rig.at();
    assert_eq!(
        format!(
            "{:?}",
            rig.sched
                .refresh_explicit(&rig.space, "follows", explicit_state("1"), None, at)
                .unwrap_err()
        ),
        "Busy"
    );
    rig.finish_with(&one, &page_text(&["2"], None, false));
    let kept = rig.kept("follows", Audience::Explicit);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].0, "c1");
    assert!(rig.cache("follows").contains(&kept[0].1));
}

#[test]
fn a_same_input_explicit_refresh_keeps_the_pages_while_its_first_page_runs() {
    let (mut rig, cached) = Rig::explicit_paged();
    let kept = rig.kept("follows", Audience::Explicit);
    rig.refresh_explicit("1");
    let rerun = rig.take("follows");
    assert_eq!(rerun.page, Some(PageContext { cursor: None }));
    assert_eq!(rig.kept("follows", Audience::Explicit), kept);
    assert!(rig.cache("follows").contains(&cached));
    assert_eq!(rig.explicit_offer(), Some("c2"));
    assert_eq!(
        rig.request("follows", Audience::Explicit, "c2"),
        Err(PageRefusal::Busy)
    );
    assert!(rig.runs.is_empty());
}

#[test]
fn a_same_input_explicit_refresh_that_fails_keeps_the_pages_and_the_offer() {
    let (mut rig, cached) = Rig::explicit_paged();
    let kept = rig.kept("follows", Audience::Explicit);
    rig.refresh_explicit("1");
    let rerun = rig.take("follows");
    rig.finish_with(&rerun, "[]");
    assert_eq!(rig.kept("follows", Audience::Explicit), kept);
    assert!(rig.cache("follows").contains(&cached));
    assert_eq!(rig.explicit_offer(), Some("c2"));
    rig.request("follows", Audience::Explicit, "c2").unwrap();
    let two = rig.take("follows");
    assert_eq!(
        two.page,
        Some(PageContext {
            cursor: Some("c2".to_owned())
        })
    );
}

#[test]
fn a_same_input_explicit_refresh_that_publishes_discards_the_pages() {
    let (mut rig, cached) = Rig::explicit_paged();
    rig.refresh_explicit("1");
    let rerun = rig.take("follows");
    rig.finish_with(&rerun, &page_text(&["1"], Some("d1"), false));
    assert!(rig.kept("follows", Audience::Explicit).is_empty());
    assert!(!rig.cache("follows").contains(&cached));
    assert_eq!(rig.explicit_offer(), Some("d1"));
    assert_eq!(
        rig.request("follows", Audience::Explicit, "c2"),
        Err(PageRefusal::NotOffered)
    );
}

#[test]
fn an_explicit_refresh_for_another_input_discards_the_pages_at_once() {
    let (mut rig, cached) = Rig::explicit_paged();
    rig.refresh_explicit("2");
    assert!(rig.kept("follows", Audience::Explicit).is_empty());
    assert!(!rig.cache("follows").contains(&cached));
    assert_eq!(rig.explicit_offer(), None);
    let rerun = rig.take("follows");
    assert_eq!(rerun.page, Some(PageContext { cursor: None }));
    rig.finish_with(&rerun, "[]");
    assert!(rig.kept("follows", Audience::Explicit).is_empty());
    assert_eq!(rig.explicit_offer(), None);
}

#[test]
fn replacing_a_snapshot_in_a_full_page_cache_keeps_another_targets_page() {
    let rig = Rig::with_limits(DependentCacheLimits {
        max_bytes: 16 * 1024,
        max_entries: 2,
    });
    let mut rig = Rig::placed_in(rig, &["appends", "snapshots"]);
    for panel in ["appends", "snapshots"] {
        let first = rig.take(panel);
        rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    }
    rig.now += 1_000;
    let one = rig.page("appends", "c1");
    rig.finish_with(&one, &page_text(&["2"], Some("c2"), false));
    rig.now += 1_000;
    let snap = rig.page("snapshots", "c1");
    rig.finish_with(&snap, &page_text(&["2"], Some("c2"), false));
    let append_page = rig.kept("appends", Audience::Shared)[0].1;
    let old = rig.kept("snapshots", Audience::Shared)[0].1;
    assert_eq!(rig.cache("appends"), [append_page]);
    assert_eq!(rig.cache("snapshots"), [old]);

    rig.now += 1_000;
    let next = rig.page("snapshots", "c2");
    rig.finish_with(&next, &page_text(&["3"], Some("c3"), false));
    let kept = rig.kept("snapshots", Audience::Shared);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].0, "c2");
    assert_ne!(kept[0].1, old);
    assert_eq!(rig.cache("snapshots"), [kept[0].1]);
    assert_eq!(rig.cache("appends"), [append_page]);
    for panel in ["appends", "snapshots"] {
        for page in rig.sched.kept_pages(&rig.space, panel, Audience::Shared) {
            assert!(page.result.is_some(), "{panel}'s page was evicted");
        }
    }

    // A replacement the cache can't take keeps the snapshot it would have replaced.
    let replacing = kept[0].1;
    rig.now += 1_000;
    let big = rig.page("snapshots", "c3");
    let ids: Vec<String> = (0..100).map(|i| format!("r{i}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    rig.finish_with(&big, &page_text(&ids, Some("c4"), false));
    let run = rig
        .sched
        .last_page_run(&rig.space, "snapshots", Audience::Shared)
        .unwrap();
    assert_eq!(run.code.as_deref(), Some("result_unavailable"));
    assert_eq!(
        rig.kept("snapshots", Audience::Shared),
        [("c2".to_owned(), replacing)]
    );
    assert_eq!(rig.cache("snapshots"), [replacing]);
    assert_eq!(rig.cache("appends"), [append_page]);
    assert_eq!(rig.offer("snapshots"), Some("c3"));
}

#[test]
fn an_append_target_keeping_the_most_pages_is_refused_as_full() {
    let mut rig = Rig::paged("appends");
    for i in 1..=PAGES_MAX {
        let page = rig.page("appends", &format!("c{i}"));
        let (id, next) = (format!("p{i}"), format!("c{}", i + 1));
        rig.finish_with(
            &page,
            &page_text(&[id.as_str()], Some(next.as_str()), false),
        );
    }
    assert_eq!(rig.kept("appends", Audience::Shared).len(), PAGES_MAX);
    let next = format!("c{}", PAGES_MAX + 1);
    assert_eq!(rig.offer("appends"), Some(next.as_str()));
    assert_eq!(
        rig.request("appends", Audience::Shared, &next),
        Err(PageRefusal::Full)
    );
    assert!(rig.runs.is_empty());
}

#[test]
fn a_page_request_for_the_wrong_audience_is_refused_without_a_run() {
    let mut rig = Rig::placed(&["appends", "follows"]);
    let first = rig.take("appends");
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    let first = rig.take("follows");
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    let refused = |rig: &mut Rig, panel: &str, audience: Audience, expect: PageRefusal| {
        assert_eq!(rig.request(panel, audience, "c1"), Err(expect), "{panel}");
        assert!(rig.runs.is_empty(), "{panel}");
    };

    refused(
        &mut rig,
        "appends",
        Audience::Explicit,
        PageRefusal::Input(SelectionReadRefusal::InvalidInput),
    );
    refused(
        &mut rig,
        "follows",
        Audience::Shared,
        PageRefusal::Evaluation(RefreshRefusal::FollowedInputRequired),
    );
    refused(
        &mut rig,
        "follows",
        Audience::Client(ConnectionId(9)),
        PageRefusal::Input(SelectionReadRefusal::Gone),
    );
    refused(
        &mut rig,
        "follows",
        Audience::Explicit,
        PageRefusal::Input(SelectionReadRefusal::Gone),
    );

    // An independent panel's connection pages its shared target.
    rig.request("appends", Audience::Client(ConnectionId(1)), "c1")
        .unwrap();
    let one = rig.take("appends");
    rig.finish_with(&one, &page_text(&["2"], None, false));
    assert_eq!(rig.cursors("appends"), ["c1"]);
}

#[test]
fn an_event_during_a_page_run_supersedes_it() {
    let mut rig = Rig::placed(&["heard"]);
    let first = rig.take("heard");
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    rig.pull();
    let one = rig.page("heard", "c1");
    rig.finish_with(&one, &page_text(&["2"], Some("c2"), false));
    assert_eq!(rig.cursors("heard"), ["c1"]);
    let two = rig.page("heard", "c2");
    let dropped = |rig: &Rig| {
        rig.sched
            .statuses(&rig.space, rig.at())
            .into_iter()
            .find(|status| status.panel == "heard")
            .unwrap()
            .run
            .unwrap()
            .dropped
    };
    let before = dropped(&rig);

    rig.now += 5_000;
    rig.finished();
    rig.pull();
    assert!(rig.cancels().contains(&two.ticket));
    let event = rig.take("heard");
    assert_eq!(event.page, Some(PageContext { cursor: None }));
    assert_eq!(event.trigger.as_ref().unwrap().topic, "terminal.finished");
    assert_eq!(
        event.trigger.as_ref().unwrap().provenance,
        Provenance::Backend
    );
    assert_eq!(dropped(&rig), before);

    rig.finish_with(&two, &page_text(&["3"], None, false));
    assert_eq!(rig.cursors("heard"), ["c1"]);
    rig.finish_with(&event, &page_text(&["1"], Some("e1"), false));
    assert!(rig.kept("heard", Audience::Shared).is_empty());
    assert!(rig.cache("heard").is_empty());
    assert_eq!(
        rig.sched.last_good(&rig.space, "heard").unwrap().generation,
        event.generation
    );
}

#[test]
fn an_evaluation_change_during_a_page_run_cancels_it_and_drops_the_pages() {
    let mut rig = Rig::paged("appends");
    let one = rig.page("appends", "c1");
    rig.finish_with(&one, &page_text(&["3"], Some("c2"), false));
    let two = rig.page("appends", "c2");
    assert_eq!(rig.cursors("appends"), ["c1"]);

    rig.revoke();
    assert!(rig.cancels().contains(&two.ticket));
    assert!(rig.kept("appends", Audience::Shared).is_empty());
    assert!(rig.cache("appends").is_empty());
    rig.finish_with(&two, &page_text(&["4"], None, false));
    assert!(rig.kept("appends", Audience::Shared).is_empty());
    assert!(rig
        .sched
        .last_page_run(&rig.space, "appends", Audience::Shared)
        .is_none());

    rig.approve_all();
    let rerun = rig.take("appends");
    assert_eq!(rerun.page, Some(PageContext { cursor: None }));
    assert!(rig.kept("appends", Audience::Shared).is_empty());
}

#[test]
fn a_page_run_leaves_the_interval_due_on_schedule() {
    let mut rig = Rig::placed(&["ticking"]);
    let first = rig.take("ticking");
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    assert_eq!(rig.sched.next_deadline(), Some(Millis(T0 + 30_000)));

    rig.now = T0 + 1_000;
    let one = rig.page("ticking", "c1");
    rig.now = T0 + 5_000;
    rig.finish_with(&one, &page_text(&["2"], Some("c2"), false));
    assert_eq!(rig.cursors("ticking"), ["c1"]);
    assert_eq!(rig.sched.next_deadline(), Some(Millis(T0 + 30_000)));

    rig.tick(T0 + 30_000);
    let interval = rig.take("ticking");
    assert_eq!(interval.page, Some(PageContext { cursor: None }));
    let t1 = T0 + 30_000;
    rig.finish_with(&interval, &page_text(&["1"], Some("d1"), false));
    assert!(rig.kept("ticking", Audience::Shared).is_empty());
    assert_eq!(rig.sched.next_deadline(), Some(Millis(t1 + 30_000)));

    rig.now = t1 + 20_000;
    let two = rig.page("ticking", "d1");
    rig.tick(t1 + 30_000);
    assert!(rig.runs.is_empty());
    rig.now = t1 + 40_000;
    rig.finish_with(&two, &page_text(&["2"], None, false));
    let again = rig.take("ticking");
    assert_eq!(again.page, Some(PageContext { cursor: None }));
}

#[test]
fn due_automatic_view_interval_leaves_live_page_and_deadline_unchanged() {
    let mut rig = Rig::paged("ticking");
    let space = rig.space.clone();
    let panel = "ticking";
    let audience = Audience::Shared;
    let base = rig.sched.announcements(&space)[panel]
        .result
        .clone()
        .unwrap();
    let revision = rig.panels.get(&space, panel).unwrap().0.revision;
    let offer = (revision, base.target_generation.unwrap(), base.result_id);
    let due = rig.sched.next_deadline().unwrap();
    let one = rig.page(panel, "c1");
    rig.finish_with(&one, &page_text(&["3"], Some("c2"), false));
    let kept = rig.kept(panel, audience);
    let two = rig.page(panel, "c2");
    rig.page_ended();
    rig.sched.take_wire_changes();
    rig.now = due.0 + 1;
    assert_eq!(
        rig.sched.refresh_from_view(
            &space,
            panel,
            ConnectionId(1),
            (base.result_id, None, Provenance::Automatic),
            Some(offer),
            rig.at(),
        ),
        Ok(None)
    );
    assert!(rig.sched.drain_effects().is_empty());
    assert!(!rig.page_ended());
    assert!(rig.sched.take_wire_changes().is_empty());
    assert_eq!(
        rig.page_run(panel, audience, two.generation),
        PageRunState::Pending
    );
    assert_eq!(rig.sched.page_offer(&space, panel, audience), Some("c2"));
    assert_eq!(rig.kept(panel, audience), kept);
    assert_eq!(
        rig.sched.announcements(&space)[panel]
            .result
            .as_ref()
            .unwrap()
            .target_generation,
        base.target_generation
    );

    // Finishing pumps the scheduler, so hold the automatic timer until we can read it again.
    rig.sched.set_active(&Default::default());
    rig.finish_with(&two, &page_text(&["4"], None, false));
    assert!(matches!(
        rig.page_run(panel, audience, two.generation),
        PageRunState::Published(_)
    ));
    assert_eq!(rig.cursors(panel), ["c1", "c2"]);
    rig.sched.set_active(&[space].into());
    assert_eq!(rig.sched.next_deadline(), Some(due));
    rig.tick(rig.now);
    assert_eq!(rig.take(panel).page, Some(PageContext { cursor: None }));
}

impl Rig {
    fn page_run(&self, panel: &str, audience: Audience, generation: u64) -> PageRunState {
        self.sched
            .page_run(&self.space, panel, audience, generation)
    }

    /// Whether `take_page_ends` names the space, draining it.
    fn page_ended(&mut self) -> bool {
        self.sched.take_page_ends().contains(&self.space)
    }

    fn running(&self, panel: &str) -> (bool, Option<combined::core::LastGoodMark>) {
        let run = self
            .sched
            .statuses(&self.space, self.at())
            .into_iter()
            .find(|status| status.panel == panel)
            .unwrap()
            .run
            .unwrap();
        (run.running, run.last_good.map(|good| good.mark))
    }

    fn announced_pages(&self, panel: &str) -> Vec<u64> {
        self.sched.announcements(&self.space)[panel]
            .result
            .as_ref()
            .unwrap()
            .later_pages
            .clone()
    }
}

#[test]
fn a_page_run_is_pending_until_it_publishes() {
    let mut rig = Rig::paged("appends");
    let generation = rig.request("appends", Audience::Shared, "c1").unwrap();
    let one = rig.take("appends");
    assert_eq!(one.generation, generation);
    assert_eq!(
        rig.page_run("appends", Audience::Shared, generation),
        PageRunState::Pending
    );
    rig.finish_with(&one, &page_text(&["3"], None, false));
    let id = rig.kept("appends", Audience::Shared)[0].1;
    assert_eq!(
        rig.page_run("appends", Audience::Shared, generation),
        PageRunState::Published(id)
    );
}

#[test]
fn a_page_run_that_fails_reads_failed_with_its_code_and_message() {
    let mut rig = Rig::paged("appends");
    let generation = rig.request("appends", Audience::Shared, "c1").unwrap();
    let one = rig.take("appends");
    rig.finish_with(&one, &page_text(&["7", "7"], Some("c2"), false));
    let last = rig
        .sched
        .last_page_run(&rig.space, "appends", Audience::Shared)
        .unwrap()
        .clone();
    assert_eq!(
        rig.page_run("appends", Audience::Shared, generation),
        PageRunState::Failed {
            code: last.code.clone().unwrap(),
            message: last.message.clone().unwrap_or_default(),
        }
    );
    assert_eq!(last.code.as_deref(), Some("invalid_output"));
}

#[test]
fn a_page_run_a_refresh_overtakes_reads_superseded() {
    let mut rig = Rig::paged("appends");
    let queued = rig.request("appends", Audience::Shared, "c1").unwrap();
    assert_eq!(
        rig.page_run("appends", Audience::Shared, queued),
        PageRunState::Pending
    );
    let _ = rig.page_ended();
    rig.refresh("appends");
    assert!(rig.page_ended(), "the cancelled page is a page end");
    assert_eq!(
        rig.page_run("appends", Audience::Shared, queued),
        PageRunState::Superseded
    );
    let rerun = rig.take("appends");
    let late = rig.take("appends");
    rig.finish_with(&late, &page_text(&["9"], None, false));
    assert_eq!(
        rig.page_run("appends", Audience::Shared, queued),
        PageRunState::Superseded
    );
    rig.finish_with(&rerun, &page_text(&["1"], Some("d1"), false));
}

#[test]
fn a_page_run_whose_pages_were_dropped_reads_superseded() {
    let mut rig = Rig::paged("appends");
    let generation = rig.request("appends", Audience::Shared, "c1").unwrap();
    let one = rig.take("appends");
    let _ = rig.page_ended();
    rig.revoke();
    assert!(rig.page_ended(), "dropping a pending page is a page end");
    assert_eq!(
        rig.page_run("appends", Audience::Shared, generation),
        PageRunState::Superseded
    );
    rig.finish_with(&one, &page_text(&["3"], None, false));
    assert_eq!(
        rig.page_run("appends", Audience::Shared, generation),
        PageRunState::Superseded
    );
    assert_eq!(
        rig.page_run("missing", Audience::Shared, generation),
        PageRunState::Superseded
    );
}

#[test]
fn a_published_page_still_reads_published_after_another_connections_run_failed() {
    let mut rig = Rig::paged("appends");
    let (one, two) = (
        Audience::Client(ConnectionId(1)),
        Audience::Client(ConnectionId(2)),
    );
    let first = rig.request("appends", one, "c1").unwrap();
    let run = rig.take("appends");
    rig.finish_with(&run, &page_text(&["3"], Some("c2"), false));
    let kept = rig.kept("appends", Audience::Shared)[0].1;
    let second = rig.request("appends", two, "c2").unwrap();
    let run = rig.take("appends");
    rig.finish_with(&run, &page_text(&["7", "7"], Some("c3"), false));
    assert_eq!(
        rig.page_run("appends", one, first),
        PageRunState::Published(kept)
    );
    assert!(matches!(
        rig.page_run("appends", two, second),
        PageRunState::Failed { .. }
    ));
}

#[test]
fn a_snapshots_older_page_reads_superseded_once_a_later_one_publishes() {
    let mut rig = Rig::paged("snapshots");
    let first = rig.request("snapshots", Audience::Shared, "c1").unwrap();
    let run = rig.take("snapshots");
    rig.finish_with(&run, &page_text(&["3"], Some("c2"), false));
    let kept = rig.kept("snapshots", Audience::Shared)[0].1;
    assert_eq!(
        rig.page_run("snapshots", Audience::Shared, first),
        PageRunState::Published(kept)
    );
    let second = rig.request("snapshots", Audience::Shared, "c2").unwrap();
    let run = rig.take("snapshots");
    rig.finish_with(&run, &page_text(&["4"], None, false));
    assert_eq!(
        rig.page_run("snapshots", Audience::Shared, first),
        PageRunState::Superseded
    );
    assert!(matches!(
        rig.page_run("snapshots", Audience::Shared, second),
        PageRunState::Published(_)
    ));
}

#[test]
fn a_page_reply_dropped_after_it_was_held_does_not_leave_the_page_run_pending() {
    let mut rig = Rig::placed(&["follows"]);
    let client = Audience::Client(ConnectionId(1));
    let first = rig.take("follows");
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    let generation = rig.request("follows", client, "c1").unwrap();
    let run = rig.take("follows");
    assert_eq!(
        rig.page_run("follows", client, generation),
        PageRunState::Pending
    );
    let _ = rig.page_ended();

    // The reply lands while the space's selection bindings are being rebuilt, so it is held;
    // the revoke fence then drops the target's pages and cancels the pending page.
    rig.sched.invalidate_selection(&rig.space);
    let completion = run.s2.validation.validate(
        RecordTypeRegistry::shipped().unwrap(),
        &LoaderRun {
            output: LoaderOutput::Returned(page_text(&["2"], None, false)),
            trace: Trace::default(),
            finished_ms: WALL,
            stream: None,
        },
    );
    rig.sched.apply_run_with_events(
        run.ticket,
        completion,
        rig.at(),
        Scheduler::publication_context(&mut rig.bus, WALL, &mut || {
            rig.epoch += 1;
            Some(rig.epoch)
        }),
    );
    assert_eq!(
        rig.page_run("follows", client, generation),
        PageRunState::Pending,
        "a held reply has not ended the run"
    );
    rig.revoke();
    assert!(rig.page_ended(), "a dropped page reply is a page end");
    assert_eq!(
        rig.page_run("follows", client, generation),
        PageRunState::Superseded
    );
    assert!(rig.kept("follows", client).is_empty());
    rig.approve_all();
    assert_eq!(
        rig.page_run("follows", client, generation),
        PageRunState::Superseded
    );
}

#[test]
fn every_page_end_names_the_space() {
    let mut rig = Rig::paged("appends");
    let _ = rig.page_ended();

    let run = rig.page("appends", "c1");
    assert!(!rig.page_ended(), "a run in flight has not ended");
    rig.finish_with(&run, &page_text(&["7", "7"], Some("c2"), false));
    assert!(rig.page_ended(), "a failed page run");

    let run = rig.page("appends", "c1");
    rig.finish_with(&run, &page_text(&["3"], Some("c2"), false));
    assert!(rig.page_ended(), "a published page run");

    rig.request("appends", Audience::Shared, "c2").unwrap();
    assert!(!rig.page_ended());
    rig.refresh("appends");
    assert!(rig.page_ended(), "a page cancelled by a refresh");

    let cancelled = rig.take("appends");
    let rerun = rig.take("appends");
    rig.finish_with(&cancelled, &page_text(&["9"], None, false));
    rig.finish_with(&rerun, &page_text(&["1"], Some("d1"), false));
    let _ = rig.page_ended();
    assert!(rig.sched.take_page_ends().is_empty(), "the set is drained");
}

#[test]
fn a_page_the_cache_cannot_keep_is_a_page_end() {
    let rig = Rig::with_limits(DependentCacheLimits {
        max_bytes: 16 * 1024,
        max_entries: 2,
    });
    let mut rig = Rig::placed_in(rig, &["snapshots"]);
    let first = rig.take("snapshots");
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    let _ = rig.page_ended();
    let generation = rig.request("snapshots", Audience::Shared, "c1").unwrap();
    let big = rig.take("snapshots");
    let ids: Vec<String> = (0..100).map(|i| format!("r{i}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    rig.finish_with(&big, &page_text(&ids, Some("c2"), false));
    assert!(rig.page_ended());
    assert_eq!(
        rig.page_run("snapshots", Audience::Shared, generation),
        PageRunState::Failed {
            code: "result_unavailable".to_owned(),
            message: "the scheduled result could not be retained and published".to_owned(),
        }
    );
}

#[test]
fn a_published_page_changes_the_announcement_and_is_listed() {
    let mut rig = Rig::paged("appends");
    let first = rig.good("appends");
    assert!(rig.sched.announcements(&rig.space)["appends"]
        .result
        .as_ref()
        .unwrap()
        .later_pages
        .is_empty());
    let _ = rig.sched.take_wire_changes();
    let run = rig.page("appends", "c1");
    assert!(!rig.sched.take_wire_changes().contains(&rig.space));
    rig.finish_with(&run, &page_text(&["3"], Some("c2"), false));
    assert!(rig.sched.take_wire_changes().contains(&rig.space));
    let ids: Vec<u64> = rig
        .kept("appends", Audience::Shared)
        .iter()
        .map(|(_, id)| *id)
        .collect();
    assert_eq!(rig.announced_pages("appends"), ids);
    let announced = rig.sched.announcements(&rig.space)["appends"]
        .result
        .clone()
        .unwrap();
    assert_eq!(announced.result_id, first);
    assert_eq!(
        announced.generation,
        rig.sched
            .last_good(&rig.space, "appends")
            .unwrap()
            .generation
    );
    assert_eq!(announced.target_generation, Some(announced.generation));

    let run = rig.page("appends", "c2");
    rig.finish_with(&run, &page_text(&["4"], None, false));
    let ids: Vec<u64> = rig
        .kept("appends", Audience::Shared)
        .iter()
        .map(|(_, id)| *id)
        .collect();
    assert_eq!(ids.len(), 2);
    assert_eq!(rig.announced_pages("appends"), ids);

    let _ = rig.sched.take_wire_changes();
    rig.refresh("appends");
    let rerun = rig.take("appends");
    rig.finish_with(&rerun, &page_text(&["1"], Some("d1"), false));
    assert!(rig.sched.take_wire_changes().contains(&rig.space));
    assert!(rig.announced_pages("appends").is_empty());
}

#[test]
fn dropping_kept_pages_changes_the_announcement_at_once() {
    let mut rig = Rig::paged("appends");
    let run = rig.page("appends", "c1");
    rig.finish_with(&run, &page_text(&["3"], None, false));
    assert_eq!(rig.announced_pages("appends").len(), 1);
    let _ = rig.sched.take_wire_changes();
    rig.revoke();
    assert!(rig.sched.take_wire_changes().contains(&rig.space));
    rig.approve_all();
    assert!(rig
        .sched
        .announcements(&rig.space)
        .get("appends")
        .and_then(|announced| announced.result.as_ref())
        .is_none_or(|result| result.later_pages.is_empty()));
}

#[test]
fn a_clients_announcement_lists_only_its_own_pages() {
    let mut rig = Rig::placed(&["follows"]);
    let client = Audience::Client(ConnectionId(1));
    let first = rig.take("follows");
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    rig.request("follows", client, "c1").unwrap();
    let run = rig.take("follows");
    rig.finish_with(&run, &page_text(&["2"], None, false));
    let kept: Vec<u64> = rig
        .kept("follows", client)
        .iter()
        .map(|(_, id)| *id)
        .collect();
    assert_eq!(kept.len(), 1);
    let listed = |rig: &Rig, connection: u64| {
        rig.sched
            .client_announcements(&rig.space, ConnectionId(connection), rig.at())["follows"]
            .result
            .as_ref()
            .map(|result| result.later_pages.clone())
    };
    assert_eq!(listed(&rig, 1), Some(kept));
    assert_ne!(
        listed(&rig, 2),
        Some(
            rig.kept("follows", client)
                .iter()
                .map(|(_, id)| *id)
                .collect()
        )
    );
}

#[test]
fn a_kept_page_is_readable_until_it_is_evicted_or_discarded() {
    let mut rig = Rig::paged("appends");
    let run = rig.page("appends", "c1");
    rig.finish_with(&run, &page_text(&["3"], Some("c2"), false));
    let id = rig.kept("appends", Audience::Shared)[0].1;
    let read = |rig: &Rig, id: u64| {
        rig.sched
            .kept_page(&rig.space, "appends", Audience::Shared, id)
            .map(|good| good.result_id)
    };
    assert_eq!(read(&rig, id), Some(id));
    assert_eq!(read(&rig, id + 1000), None);
    assert_eq!(
        rig.sched
            .kept_page(&rig.space, "appends", Audience::Client(ConnectionId(1)), id)
            .map(|good| good.result_id),
        Some(id),
        "an independent panel's connection reads its shared target"
    );

    rig.refresh("appends");
    let rerun = rig.take("appends");
    rig.finish_with(&rerun, &page_text(&["1"], Some("d1"), false));
    assert_eq!(read(&rig, id), None, "a discarded page");

    let rig = Rig::with_limits(DependentCacheLimits {
        max_bytes: 16 * 1024,
        max_entries: 1,
    });
    let mut rig = Rig::placed_in(rig, &["appends"]);
    let first = rig.take("appends");
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    let run = rig.page("appends", "c1");
    rig.finish_with(&run, &page_text(&["2"], Some("c2"), false));
    let old = rig.kept("appends", Audience::Shared)[0].1;
    let run = rig.page("appends", "c2");
    rig.finish_with(&run, &page_text(&["3"], None, false));
    let kept = rig.kept("appends", Audience::Shared);
    assert_eq!(kept.len(), 2, "an evicted page stays listed");
    assert_eq!(read(&rig, old), None, "an evicted page");
    assert_eq!(read(&rig, kept[1].1), Some(kept[1].1));
}

#[test]
fn a_page_run_leaves_the_last_good_result_current() {
    let mut rig = Rig::paged("appends");
    assert_eq!(
        rig.running("appends").1,
        Some(combined::core::LastGoodMark::Current)
    );
    let run = rig.page("appends", "c1");
    let (running, mark) = rig.running("appends");
    assert!(running);
    assert_eq!(mark, Some(combined::core::LastGoodMark::Current));
    assert_eq!(
        rig.sched.announcements(&rig.space)["appends"]
            .result
            .as_ref()
            .map(|result| (result.stale, result.failed)),
        Some((false, false))
    );
    rig.finish_with(&run, &page_text(&["3"], None, false));

    let mut rig = Rig::placed(&["follows"]);
    let client = Audience::Client(ConnectionId(1));
    let first = rig.take("follows");
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    rig.request("follows", client, "c1").unwrap();
    let run = rig.take("follows");
    let combined::core::ClientView::Eligible { status, .. } =
        rig.sched
            .client_view(&rig.space, "follows", ConnectionId(1), rig.at())
    else {
        panic!("the client's target is eligible");
    };
    assert!(status.running);
    assert_eq!(
        status.last_good.map(|good| good.mark),
        Some(combined::core::LastGoodMark::Current)
    );
    let announced = rig
        .sched
        .client_announcements(&rig.space, ConnectionId(1), rig.at())["follows"]
        .result
        .clone()
        .unwrap();
    assert!(!announced.stale);
    rig.finish_with(&run, &page_text(&["2"], None, false));
}

#[test]
fn the_later_page_limits_agree() {
    assert_eq!(PAGES_MAX, combine_protocol::LATER_PAGES_MAX);
}
