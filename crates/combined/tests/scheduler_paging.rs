#![cfg(feature = "test-support")]
//! Later pages of a paged panel in the scheduler: what a target may ask for, the page run and its
//! generation, the kept pages and the page cache, and what a first page, an event, an evaluation
//! change or the interval does to them. Every test drives `Scheduler` with explicit times.

use std::collections::BTreeMap;

use combine_protocol::{HostId, PanelState, TermId};
use combined::core::{
    canonical_json, AppendTime, Audience, BuiltIn, BuiltInNote, ConnectionId, DependentCacheLimits,
    EventBus, EventLimits, IdSource, LastGoodMark, LastRun, NonNullSelectionValue, PageRefusal,
    PageRunState, PanelAnnouncement, PanelFolder, PanelRead, PanelStore, PanelTiming,
    PluginPanelStatus, RecordTypeRegistry, RefreshRefusal, RunOrder, RunOutcome, RunTicket,
    Scheduler, SchedulerEffect, SchedulerLimits, SchedulerSettings, SchedulerTiming,
    SelectionContext, SelectionOperation, SelectionReadRefusal, SelectionStore, StatusSelector,
    PAGES_MAX, PANEL_FILE, QUEUE_MAX, RESTORE_PAGES_MAX, RESULTS_MAX_BYTES,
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
const PSNAP: &str = r#"{"version":1,"title":"P","record":"combine/issue@1","selection":{"reads":"selected_issue"},"paging":{"mode":"snapshot","key":"/ref"},"view":{}}"#;
const SEED: &str = r#"{"version":1,"title":"Fixture setter","record":"combine/log@1","selection":{"sets":"selected_issue","value":"/message","schema":{"type":"object"}},"view":{}}"#;

const ACME: &str = r#"{"version":1,"name":"acme","release":"1.0.0","kinds":["list","snap"],
"panels":{}}"#;

const JIRA: &str = r#"{"version":1,"name":"jira","release":"2.0.0","kinds":["pdetail","psnap","seed"],
"panels":{
  "appends":{"title":"Appends","kind":"acme@1/list","loader":"l.js"},
  "snapshots":{"title":"Snapshots","kind":"acme@1/snap","loader":"l.js"},
  "plain":{"title":"Plain","produces":"combine/issue@1","loader":"l.js"},
  "heard-snap":{"title":"Heard snapshot","kind":"acme@1/snap","loader":"l.js","refresh":{"on_event":[{"topic":"terminal.*"}]}},
  "ticking-snap":{"title":"Ticking snapshot","kind":"acme@1/snap","loader":"l.js","refresh":{"interval_secs":30}},
  "follows-snap":{"title":"Follows snapshot","kind":"jira@2/psnap","reads":["jira@2/seed"],"loader":"l.js","refresh":{"interval_secs":30}},
  "follows-ticking":{"title":"Follows ticking","kind":"jira@2/pdetail","reads":["jira@2/seed"],"loader":"l.js","refresh":{"interval_secs":30}},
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
            ("kinds/psnap.json", PSNAP),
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
    /// The selection a second app starts with, in its next turn.
    second_seed: Option<Value>,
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
            second_seed: None,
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
                if let Some(value) = self.second_seed.clone() {
                    let operation = SelectionOperation::Restore(
                        NonNullSelectionValue::from_json(value).unwrap(),
                    );
                    if turn
                        .apply(ConnectionId(2), "selected_issue", operation)
                        .is_some()
                    {
                        self.second_seed = None;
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
            .any(|(_, reference)| reference.starts_with("jira@2/follows"))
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
    rig.finish_with(&event, &page_text(&["1"], None, false));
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
    let catch_up = rig.take("ticking");
    assert_eq!(cursor_of(&catch_up), Some("d1"));
    rig.finish_with(&catch_up, &page_text(&["2"], Some("d2"), false));
    assert_eq!(rig.cursors("ticking"), ["d1"]);
    assert_eq!(rig.sched.next_deadline(), Some(Millis(t1 + 30_000)));

    rig.now = t1 + 20_000;
    let two = rig.page("ticking", "d2");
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

// Restoring (#434): a background refresh loads the pages the user had loaded again.

const APP: ConnectionId = ConnectionId(1);
const OTHER_APP: ConnectionId = ConnectionId(2);
const CLIENT: Audience = Audience::Client(APP);
const OTHER_CLIENT: Audience = Audience::Client(OTHER_APP);

fn cursor_of(order: &RunOrder) -> Option<&str> {
    order.page.as_ref().unwrap().cursor.as_deref()
}

/// The followed issue of a dependent target's run.
fn followed(order: &RunOrder) -> String {
    let selection = order.s2.selection.as_ref().unwrap();
    selection.state["selected_issue"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

impl Rig {
    fn audience_of(panel: &str) -> Audience {
        if panel.starts_with("follows") {
            CLIENT
        } else {
            Audience::Shared
        }
    }

    /// Loads `pages` later pages of the target after its first page offered `c1`: page `n`
    /// asks for `c<n>` and offers the next.
    fn load(&mut self, panel: &str, audience: Audience, issue: &str, pages: usize) {
        for n in 1..=pages {
            self.request(panel, audience, &format!("c{n}")).unwrap();
            let run = if panel.starts_with("follows") {
                self.take_following(panel, issue)
            } else {
                self.take(panel)
            };
            let (id, next) = (format!("p{n}"), format!("c{}", n + 1));
            self.finish_with(&run, &page_text(&[&id], Some(&next), false));
        }
    }

    /// One panel with its first page and `pages` later pages loaded.
    fn loaded(panel: &str, pages: usize) -> Rig {
        Rig::loaded_in(Rig::new(), panel, pages)
    }

    fn loaded_in(rig: Rig, panel: &str, pages: usize) -> Rig {
        let mut rig = Rig::placed_in(rig, &[panel]);
        let first = rig.take(panel);
        rig.finish_with(&first, &page_text(&["1", "2"], Some("c1"), false));
        rig.pull();
        rig.load(panel, Rig::audience_of(panel), "1", pages);
        rig
    }

    fn take_following(&mut self, panel: &str, issue: &str) -> RunOrder {
        let at = self
            .runs
            .iter()
            .position(|order| order.panel == panel && followed(order) == issue)
            .unwrap_or_else(|| panic!("no run of {panel} for {issue} is waiting"));
        self.runs.remove(at)
    }

    /// A second app, following issue 2.
    fn second_app(&mut self) {
        assert!(self.sched.connect_selection(OTHER_APP));
        self.second_seed = Some(json!({"id":"2"}));
        self.sched.invalidate_selection(&self.space);
        self.step();
    }

    fn disconnect(&mut self, connection: ConnectionId) {
        self.selections
            .disconnect_scheduling(&mut self.sched, connection);
        self.step();
    }

    fn matching_event(&mut self) {
        self.now += 5_000;
        self.finished();
        self.pull();
    }

    fn until_due(&mut self) {
        let due = self.sched.next_deadline().expect("an interval is armed");
        self.tick(due.0);
    }

    /// Has the panel's background refresh trigger fire: its interval or a matching event.
    fn trigger(&mut self, panel: &str) {
        if panel.starts_with("heard") {
            self.matching_event();
        } else {
            self.until_due();
        }
    }

    /// The first run of a background refresh.
    fn background(&mut self, panel: &str) -> RunOrder {
        self.trigger(panel);
        let first = self.take(panel);
        assert_eq!(cursor_of(&first), None);
        first
    }

    /// A background refresh whose first page offers `d1`, and the catch-up run it then makes.
    fn catching_up(&mut self, panel: &str) -> RunOrder {
        let first = self.background(panel);
        self.finish_with(&first, &page_text(&["1"], Some("d1"), false));
        self.take(panel)
    }

    fn fail(&mut self, order: &RunOrder) {
        self.finish_with(order, "[]");
    }

    /// Finishes catch-up runs, starting at `d1`, until the refresh stops asking. Returns the
    /// cursors asked for.
    fn catch_up(&mut self, panel: &str) -> Vec<String> {
        let mut asked = Vec::new();
        while !self.runs.is_empty() {
            let run = self.take(panel);
            asked.push(cursor_of(&run).unwrap().to_owned());
            let n = asked.len();
            let (id, next) = (format!("q{n}"), format!("d{}", n + 1));
            self.finish_with(&run, &page_text(&[&id], Some(&next), false));
        }
        asked
    }

    fn announced(&self, panel: &str) -> PanelAnnouncement {
        self.sched.announcements(&self.space)[panel].clone()
    }

    fn client_announced(&self, panel: &str, connection: ConnectionId) -> PanelAnnouncement {
        self.sched
            .client_announcements(&self.space, connection, self.at())[panel]
            .clone()
    }

    fn status(&self, panel: &str) -> PluginPanelStatus {
        self.sched
            .statuses(&self.space, self.at())
            .into_iter()
            .find(|status| status.panel == panel)
            .unwrap()
    }

    fn last(&self, panel: &str) -> LastRun {
        self.status(panel).run.unwrap().last.unwrap()
    }

    fn last_code(&self, panel: &str) -> Option<String> {
        self.last(panel).code
    }

    /// The app is sent the space's list and then leaves it, as a watch and an unwatch do.
    fn leave_space(&mut self) {
        let listed = self.sched.announcements(&self.space).clone();
        self.sched.note_offered(APP, &self.space, &listed);
        self.sched.forget_offered(APP);
        self.step();
    }

    fn unused(&mut self) {
        self.sched.set_active(&Default::default());
        self.step();
    }

    fn used(&mut self) {
        self.sched.set_active(&[self.space.clone()].into());
        self.step();
    }
}

#[test]
fn only_a_first_page_names_the_next_run() {
    let again = |ids: &[&str], next: &str, secs: u64| {
        let mut envelope: Value = serde_json::from_str(&page_text(ids, Some(next), false)).unwrap();
        envelope["retry_secs"] = json!(secs);
        envelope.to_string()
    };
    let mut rig = Rig::placed(&["ticking"]);
    let first = rig.take("ticking");
    rig.finish_with(&first, &again(&["1"], "c1", 20));
    assert_eq!(rig.sched.next_deadline(), Some(Millis(T0 + 20_000)));
    let page = rig.page("ticking", "c1");
    rig.finish_with(&page, &again(&["2"], "c2", 12));
    assert_eq!(rig.sched.next_deadline(), Some(Millis(T0 + 20_000)));

    // A background refresh counts the first page's time from when all its pages are there.
    let first = rig.background("ticking");
    rig.finish_with(&first, &again(&["1"], "d1", 15));
    let page = rig.take("ticking");
    assert_eq!(cursor_of(&page), Some("d1"));
    rig.now += 4_000;
    rig.finish_with(&page, &again(&["2"], "d2", 12));
    let due = Millis(rig.now + 15_000);
    assert_eq!(rig.sched.next_deadline(), Some(due));

    // One that fails over a later page waits the interval.
    let page = rig.background("ticking");
    rig.finish_with(&page, &again(&["1"], "e1", 15));
    let page = rig.take("ticking");
    rig.fail(&page);
    assert_eq!(
        rig.last_code("ticking").as_deref(),
        Some("later_page_failed")
    );
    assert_eq!(rig.sched.next_deadline(), Some(Millis(rig.now + 30_000)));
}

#[test]
fn a_background_refresh_restores_append_depth_in_one_announcement() {
    for panel in ["ticking", "heard"] {
        let mut rig = Rig::loaded(panel, 2);
        let before = rig.announced(panel);
        let kept = rig.kept(panel, Audience::Shared);

        let first = rig.background(panel);
        // Admitting the refresh moves the announced target generation, as any refresh does.
        let _ = rig.sched.take_wire_changes();
        rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
        let one = rig.take(panel);
        assert_eq!(cursor_of(&one), Some("d1"));
        rig.finish_with(&one, &page_text(&["3"], Some("d2"), false));
        let two = rig.take(panel);
        assert_eq!(cursor_of(&two), Some("d2"));
        assert!(rig.sched.take_wire_changes().is_empty());
        let (during, old) = (
            rig.announced(panel).result.unwrap(),
            before.result.clone().unwrap(),
        );
        assert_eq!(during.result_id, old.result_id);
        assert_eq!(during.later_pages, old.later_pages);
        assert_eq!(rig.kept(panel, Audience::Shared), kept);
        assert_eq!(rig.offer(panel), Some("c3"));

        rig.now += 7_000;
        rig.finish_with(&two, &page_text(&["4"], Some("d3"), false));
        assert!(rig.runs.is_empty());
        assert!(rig.sched.take_wire_changes().contains(&rig.space));
        let after = rig.announced(panel).result.unwrap();
        assert_ne!(after.result_id, before.result.unwrap().result_id);
        assert_eq!(rig.cursors(panel), ["d1", "d2"]);
        assert_eq!(after.later_pages, rig.cache(panel));
        assert!(after.later_pages.iter().all(|id| *id > after.result_id));
        assert_eq!(rig.offer(panel), Some("d3"));
        assert_eq!(rig.last(panel).outcome, RunOutcome::Ok);

        if panel == "ticking" {
            let due = Millis(rig.now + 30_000);
            assert_eq!(rig.sched.next_deadline(), Some(due));
            let revision = rig.panels.get(&rig.space, panel).unwrap().0.revision;
            let offer = (revision, after.target_generation.unwrap(), after.result_id);
            rig.now = due.0 + 1;
            let admitted = rig
                .sched
                .refresh_from_view(
                    &rig.space,
                    panel,
                    APP,
                    (after.result_id, None, Provenance::Automatic),
                    Some(offer),
                    rig.at(),
                )
                .unwrap();
            assert!(admitted.is_some(), "no page is left pending");
        }
    }
}

#[test]
fn a_background_refresh_restores_a_snapshot_with_one_jump_run() {
    for panel in ["ticking-snap", "heard-snap"] {
        let mut rig = Rig::loaded(panel, 2);
        let before = rig.good(panel);
        assert_eq!(rig.cursors(panel), ["c2"]);

        let jump = rig.catching_up(panel);
        assert_eq!(cursor_of(&jump), Some("c2"));
        assert_eq!(rig.good(panel), before);
        rig.finish_with(&jump, &page_text(&["1", "3"], Some("d9"), false));
        assert!(rig.runs.is_empty());
        assert_ne!(rig.good(panel), before);
        assert_eq!(rig.cursors(panel), ["c2"]);
        assert_eq!(rig.cache(panel).len(), 1);
        assert_eq!(rig.offer(panel), Some("d9"));

        // The jump stood for both pages, so a refused one chains through two.
        let jump = rig.catching_up(panel);
        rig.fail(&jump);
        assert_eq!(rig.catch_up(panel), ["d1", "d2"]);
    }
}

#[test]
fn a_refused_jump_run_falls_back_to_the_fresh_chain() {
    let mut rig = Rig::loaded("ticking-snap", 3);
    let jump = rig.catching_up("ticking-snap");
    assert_eq!(cursor_of(&jump), Some("c3"));
    rig.fail(&jump);
    assert_eq!(rig.catch_up("ticking-snap"), ["d1", "d2", "d3"]);
    assert_eq!(rig.cursors("ticking-snap"), ["d3"]);
    assert_eq!(rig.cache("ticking-snap").len(), 1);
    assert_eq!(rig.offer("ticking-snap"), Some("d4"));
    assert_eq!(rig.last_code("ticking-snap"), None);

    // A failure in the chain fails the catch-up.
    let jump = rig.catching_up("ticking-snap");
    rig.fail(&jump);
    let chain = rig.take("ticking-snap");
    rig.fail(&chain);
    assert!(rig.runs.is_empty());
    assert_eq!(
        rig.last_code("ticking-snap").as_deref(),
        Some("later_page_failed")
    );
    assert_eq!(rig.cursors("ticking-snap"), ["d3"]);

    // A chain that would start at the refused cursor isn't run.
    let mut rig = Rig::loaded("ticking-snap", 1);
    let first = rig.background("ticking-snap");
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    let jump = rig.take("ticking-snap");
    rig.fail(&jump);
    assert!(rig.runs.is_empty());
    assert_eq!(
        rig.last_code("ticking-snap").as_deref(),
        Some("later_page_failed")
    );
}

#[test]
fn a_catch_up_stops_at_the_sources_end() {
    for (next, truncated) in [(None, false), (Some("d2"), true)] {
        let mut rig = Rig::loaded("ticking", 3);
        let before = rig.good("ticking");
        let one = rig.catching_up("ticking");
        rig.finish_with(&one, &page_text(&["3"], next, truncated));
        assert!(rig.runs.is_empty());
        assert_ne!(rig.good("ticking"), before);
        assert_eq!(rig.cursors("ticking"), ["d1"]);
        assert_eq!(rig.offer("ticking"), None);
        assert_eq!(rig.last_code("ticking"), None);
    }
}

#[test]
fn a_catch_up_stops_at_the_cap_and_keeps_an_offer() {
    let mut rig = Rig::loaded("ticking", RESTORE_PAGES_MAX + 1);
    let first = rig.background("ticking");
    rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
    assert_eq!(rig.catch_up("ticking").len(), RESTORE_PAGES_MAX);
    assert_eq!(rig.cursors("ticking").len(), 16);
    assert_eq!(rig.offer("ticking"), Some("d17"));
}

#[test]
fn a_failed_catch_up_page_keeps_the_old_assembly_and_offer() {
    for (panel, cursor) in [("ticking", "c3"), ("ticking-snap", "c3")] {
        let mut rig = Rig::loaded(panel, 2);
        let before = rig.announced(panel);
        let kept = rig.kept(panel, Audience::Shared);
        let mut run = rig.catching_up(panel);
        rig.now += 2_000;
        rig.fail(&run);
        // A snapshot's refused jump still has the chain to try.
        if panel == "ticking-snap" {
            run = rig.take(panel);
            rig.fail(&run);
        }
        assert!(rig.runs.is_empty());

        let after = rig.announced(panel);
        assert_eq!(after.state, PanelState::Failed);
        assert_eq!(after.error.as_ref().unwrap().0, "later_page_failed");
        let (result, old) = (after.result.unwrap(), before.result.unwrap());
        assert!(!result.failed && !result.stale);
        assert_eq!(result.result_id, old.result_id);
        assert_eq!(result.later_pages, old.later_pages);
        assert_eq!(rig.kept(panel, Audience::Shared), kept);
        let last = rig.last(panel);
        assert_eq!(last.outcome, RunOutcome::Failed);
        assert!(!last.message.unwrap().is_empty());
        let mark = rig.status(panel).run.unwrap().last_good.unwrap().mark;
        assert_eq!(mark, LastGoodMark::Stale);
        assert_eq!(rig.sched.next_deadline(), Some(Millis(rig.now + 30_000)));
        assert_eq!(rig.offer(panel), Some(cursor));
        rig.request(panel, Audience::Shared, cursor).unwrap();
    }

    for panel in ["follows-ticking", "follows-snap"] {
        let mut rig = Rig::loaded(panel, 2);
        let old = rig.client_announced(panel, APP).result.unwrap();
        let mut run = rig.catching_up(panel);
        rig.fail(&run);
        if panel == "follows-snap" {
            run = rig.take(panel);
            rig.fail(&run);
        }
        assert!(rig.runs.is_empty());
        let after = rig.client_announced(panel, APP);
        assert_eq!(after.state, PanelState::Failed);
        assert_eq!(after.error.unwrap().0, "later_page_failed");
        let result = after.result.unwrap();
        assert!(!result.failed && !result.stale);
        assert_eq!(result.result_id, old.result_id);
        assert_eq!(result.later_pages, old.later_pages);
        let input = SelectionContext {
            state: explicit_state("1"),
            last: None,
        };
        let status = rig
            .sched
            .selected_status(&rig.space, panel, StatusSelector::Input(input), rig.at())
            .unwrap()
            .unwrap()
            .run
            .unwrap();
        assert_eq!(
            status.last.unwrap().code.as_deref(),
            Some("later_page_failed")
        );
        assert_ne!(status.last_good.unwrap().mark, LastGoodMark::Failed);
        assert!(rig.sched.next_deadline().is_some());
        rig.request(panel, CLIENT, "c3").unwrap();
    }
}

#[test]
fn an_explicit_refresh_supersedes_a_catch_up() {
    for panel in ["ticking", "ticking-snap"] {
        for gesture in [false, true] {
            let mut rig = Rig::loaded(panel, 2);
            let shown = rig.announced(panel).result.unwrap();
            let head = rig.bus.head(&rig.space);
            let late = rig.catching_up(panel);
            if gesture {
                let revision = rig.panels.get(&rig.space, panel).unwrap().0.revision;
                let offer = (revision, shown.target_generation.unwrap(), shown.result_id);
                rig.sched
                    .refresh_from_view(
                        &rig.space,
                        panel,
                        APP,
                        (shown.result_id, None, Provenance::Gesture),
                        Some(offer),
                        rig.at(),
                    )
                    .unwrap()
                    .unwrap();
                rig.step();
            } else {
                rig.refresh(panel);
            }
            assert!(rig.cancels().contains(&late.ticket));
            let rerun = rig.take(panel);
            assert_eq!(cursor_of(&rerun), None);
            rig.finish_with(&late, &page_text(&["3"], Some("d2"), false));
            assert_eq!(rig.good(panel), shown.result_id);
            assert_eq!(rig.bus.head(&rig.space), head);
            rig.finish_with(&rerun, &page_text(&["1"], Some("e1"), false));
            assert!(rig.runs.is_empty());
            assert!(rig.cursors(panel).is_empty());
            assert!(rig.cache(panel).is_empty());
            assert_eq!(rig.offer(panel), Some("e1"));
        }
    }
}

#[test]
fn a_request_joining_a_background_run_starts_from_the_first_page() {
    let mut rig = Rig::loaded("ticking", 2);
    let shown = rig.announced("ticking").result.unwrap();
    let interval = rig.background("ticking");
    rig.sched.apply_engine_busy(interval.ticket, rig.at());
    rig.step();
    let revision = rig.panels.get(&rig.space, "ticking").unwrap().0.revision;
    let generation = rig.sched.panel_generation(&rig.space, "ticking").unwrap();
    rig.sched
        .refresh_from_view(
            &rig.space,
            "ticking",
            APP,
            (shown.result_id, None, Provenance::Gesture),
            Some((revision, generation, shown.result_id)),
            rig.at(),
        )
        .unwrap()
        .unwrap();
    rig.step();
    assert!(rig.runs.is_empty(), "the engine is still busy");
    rig.tick(rig.now + 1_000);
    let joined = rig.take("ticking");
    rig.finish_with(&joined, &page_text(&["1"], Some("d1"), false));
    assert!(rig.runs.is_empty());
    assert!(rig.cursors("ticking").is_empty());
}

#[test]
fn a_matching_event_over_a_queued_load_more_keeps_the_depth() {
    let mut rig = Rig::loaded("heard", 2);
    let before = rig.announced("heard").result.unwrap();
    let generation = rig.request("heard", Audience::Shared, "c3").unwrap();
    let pushed_back = rig.take("heard");
    rig.sched.apply_engine_busy(pushed_back.ticket, rig.at());
    rig.step();
    assert!(rig.runs.is_empty(), "the Load more waits");

    rig.matching_event();
    assert_eq!(
        rig.page_run("heard", Audience::Shared, generation),
        PageRunState::Superseded
    );
    let first = rig.take("heard");
    assert_eq!(cursor_of(&first), None);
    assert!(rig.runs.is_empty());
    rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
    let one = rig.take("heard");
    assert_eq!(cursor_of(&one), Some("d1"));
    rig.finish_with(&one, &page_text(&["3"], Some("d2"), false));
    let during = rig.announced("heard").result.unwrap();
    assert_eq!(during.result_id, before.result_id);
    assert_eq!(during.later_pages, before.later_pages);
    assert_eq!(rig.catch_up("heard"), ["d2"]);
    assert_eq!(rig.cursors("heard"), ["d1", "d2"]);
    assert_ne!(rig.good("heard"), before.result_id);
}

#[test]
fn a_refresh_without_result_id_headroom_publishes_nothing() {
    let mut rig = Rig::loaded("ticking", 2);
    let before = rig.announced("ticking").result.unwrap();
    let kept = rig.kept("ticking", Audience::Shared);
    let one = rig.catching_up("ticking");
    rig.finish_with(&one, &page_text(&["3"], Some("d2"), false));
    let two = rig.take("ticking");
    // Room for the first page's ID and one page's, not for all three.
    rig.sched.seed_run_counters(0, 0, 0, u64::MAX - 2);
    rig.finish_with(&two, &page_text(&["4"], Some("d3"), false));
    assert!(rig.runs.is_empty());
    let after = rig.announced("ticking").result.unwrap();
    assert_eq!(after.result_id, before.result_id);
    assert_eq!(after.later_pages, before.later_pages);
    assert_eq!(rig.kept("ticking", Audience::Shared), kept);
    assert_eq!(rig.offer("ticking"), Some("c3"));
    assert_eq!(
        rig.last_code("ticking").as_deref(),
        Some("result_unavailable")
    );
    assert_eq!(rig.sched.next_deadline(), Some(Millis(rig.now + 30_000)));
}

#[test]
fn a_first_page_finishing_in_an_unused_space_starts_over() {
    let mut rig = Rig::loaded("ticking", 2);
    let shown = rig.good("ticking");
    let going = rig.background("ticking");
    rig.unused();
    rig.finish_with(&going, &page_text(&["1"], Some("d1"), false));
    assert!(rig.runs.is_empty(), "the catch-up is held");
    // The server marks the spaces in use again on each turn of its loop.
    rig.unused();
    rig.used();
    rig.tick(rig.now);
    let first = rig.take("ticking");
    assert_eq!(cursor_of(&first), None);
    assert_eq!(rig.good("ticking"), shown);
    rig.finish_with(&first, &page_text(&["1"], Some("e1"), false));
    let run = rig.take("ticking");
    assert_eq!(cursor_of(&run), Some("e1"));
}

#[test]
fn an_input_change_or_revoke_drops_a_catch_up() {
    for revoke in [false, true] {
        let mut rig = Rig::loaded("follows-ticking", 2);
        let panel = "follows-ticking";
        let late = rig.catching_up(panel);
        if revoke {
            rig.revoke();
        } else {
            rig.gesture = Some(json!({"id":"2"}));
            rig.sched.invalidate_selection(&rig.space);
            rig.step();
        }
        assert!(rig.cancels().contains(&late.ticket));
        assert!(rig.kept(panel, CLIENT).is_empty());
        rig.finish_with(&late, &page_text(&["3"], Some("d2"), false));
        assert!(rig.kept(panel, CLIENT).is_empty());
        assert!(rig.cache(panel).is_empty());
        if revoke {
            assert!(rig.runs.is_empty());
        } else {
            let fresh = rig.take(panel);
            assert_eq!(followed(&fresh), "2");
            rig.finish_with(&fresh, &page_text(&["1"], Some("e1"), false));
            assert!(rig.runs.is_empty());
        }
    }

    // A rewritten panel.json is a new input of a shared target.
    let mut rig = Rig::loaded("ticking", 2);
    let late = rig.catching_up("ticking");
    rig.rewrite("ticking", r#""title":"Renamed""#);
    assert!(rig.cancels().contains(&late.ticket));
    let fresh = rig.take("ticking");
    assert_eq!(cursor_of(&fresh), None);
    rig.finish_with(&late, &page_text(&["3"], Some("d2"), false));
    assert!(rig.kept("ticking", Audience::Shared).is_empty());
    rig.finish_with(&fresh, &page_text(&["1"], Some("e1"), false));
    assert!(rig.runs.is_empty());
}

impl Rig {
    /// Writes a shared panel's `panel.json` again with one more field.
    fn rewrite(&mut self, panel: &str, field: &str) {
        let text = format!(r#"{{"version":1,"plugin":"jira@2/{panel}",{field}}}"#);
        self.sched.invalidate_selection(&self.space);
        self.panels.apply_read(
            &PanelFolder::Workspace {
                space: self.space.clone(),
                panel: panel.to_owned(),
            },
            PANEL_FILE,
            PanelRead::Found {
                hash: ContentHash(Sha256::digest(text.as_bytes()).into()),
                bytes: text.into_bytes(),
            },
            self.at(),
            &mut self.ids,
        );
        let entries = self.panels.plugin_panels(&self.space);
        self.sched.set_panels(&self.space, entries, self.at(), WALL);
        self.step();
    }
}

#[test]
fn automatic_triggers_during_a_catch_up_start_nothing() {
    let mut rig = Rig::loaded("heard", 2);
    let run = rig.catching_up("heard");
    let dropped = |rig: &Rig| rig.status("heard").run.unwrap().dropped;
    let before = dropped(&rig);
    rig.matching_event();
    assert!(rig.runs.is_empty());
    assert!(rig.cancels().is_empty());
    assert_eq!(dropped(&rig), before + 1);
    assert_eq!(rig.status("heard").state, PanelState::Fetching);
    let mark = rig.status("heard").run.unwrap().last_good.unwrap().mark;
    assert_eq!(mark, LastGoodMark::Stale);
    rig.finish_with(&run, &page_text(&["3"], None, false));
    assert_eq!(rig.cursors("heard"), ["d1"]);

    let mut rig = Rig::loaded("ticking", 2);
    let shown = rig.announced("ticking").result.unwrap();
    let run = rig.catching_up("ticking");
    assert_eq!(rig.sched.next_deadline(), None);
    rig.tick(rig.now + 60_000);
    let revision = rig.panels.get(&rig.space, "ticking").unwrap().0.revision;
    let generation = rig.sched.panel_generation(&rig.space, "ticking").unwrap();
    assert_eq!(
        rig.sched.refresh_from_view(
            &rig.space,
            "ticking",
            APP,
            (shown.result_id, None, Provenance::Automatic),
            Some((revision, generation, shown.result_id)),
            rig.at(),
        ),
        Ok(None)
    );
    rig.step();
    assert!(rig.runs.is_empty());
    assert!(rig.cancels().is_empty());
    rig.finish_with(&run, &page_text(&["3"], None, false));
    assert_eq!(rig.cursors("ticking"), ["d1"]);
}

#[test]
fn a_load_more_during_a_catch_up_is_busy() {
    let mut rig = Rig::loaded("heard", 2);
    let late = rig.page("heard", "c3");
    rig.matching_event();
    assert!(rig.cancels().contains(&late.ticket));
    let first = rig.take("heard");
    assert_eq!(
        rig.request("heard", Audience::Shared, "c3"),
        Err(PageRefusal::Busy)
    );
    rig.finish_with(&late, &page_text(&["9"], None, false));
    rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
    for cursor in ["c3", "d1"] {
        assert_eq!(
            rig.request("heard", Audience::Shared, cursor),
            Err(PageRefusal::Busy)
        );
    }
    assert_eq!(rig.catch_up("heard"), ["d1", "d2"]);
    assert_eq!(rig.cursors("heard"), ["d1", "d2"]);
}

#[test]
fn a_background_refresh_keeps_the_depth_in_a_space_the_app_left() {
    for panel in ["ticking", "heard", "follows-ticking"] {
        for during in [false, true] {
            let mut rig = Rig::loaded(panel, 2);
            if !during {
                rig.leave_space();
            }
            let first = rig.background(panel);
            rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
            if during {
                rig.leave_space();
            }
            assert_eq!(rig.catch_up(panel), ["d1", "d2"], "{panel}");
            let kept = rig.kept(panel, Rig::audience_of(panel));
            assert_eq!(kept.len(), 2, "{panel}");
        }
    }
}

#[test]
fn a_catch_up_in_an_unused_space_starts_over() {
    for panel in ["heard", "ticking"] {
        let mut rig = Rig::loaded(panel, 2);
        let late = rig.catching_up(panel);
        rig.unused();
        assert!(rig.cancels().contains(&late.ticket), "{panel}");
        rig.finish_with(&late, &page_text(&["3"], Some("d2"), false));
        assert!(rig.runs.is_empty(), "{panel}");
        assert_eq!(rig.cursors(panel), ["c1", "c2"]);
        rig.used();
        rig.tick(rig.now);
        let first = rig.take(panel);
        assert_eq!(cursor_of(&first), None);
        if panel == "heard" {
            assert_eq!(first.trigger.as_ref().unwrap().topic, "terminal.finished");
        }
        rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
        assert_eq!(rig.catch_up(panel), ["d1", "d2"]);
        assert_eq!(rig.cursors(panel), ["d1", "d2"]);
    }
}

#[test]
fn followed_targets_restore_their_own_depths() {
    let mut rig = Rig::loaded("follows-ticking", 1);
    let panel = "follows-ticking";
    rig.second_app();
    let first = rig.take_following(panel, "2");
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    rig.load(panel, OTHER_CLIENT, "2", 2);

    rig.tick(rig.now + 30_000);
    for issue in ["1", "2"] {
        let first = rig.take_following(panel, issue);
        rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
    }
    let mut asked = BTreeMap::new();
    while !rig.runs.is_empty() {
        let run = rig.take(panel);
        *asked.entry(followed(&run)).or_insert(0) += 1;
        let cursor = cursor_of(&run).unwrap().to_owned();
        let next = if cursor == "d1" { "d2" } else { "d3" };
        rig.finish_with(&run, &page_text(&["3"], Some(next), false));
    }
    assert_eq!(
        asked,
        BTreeMap::from([("1".to_owned(), 1), ("2".to_owned(), 2)])
    );
    assert_eq!(rig.kept(panel, CLIENT).len(), 1);
    assert_eq!(rig.kept(panel, OTHER_CLIENT).len(), 2);
}

#[test]
fn an_evicted_page_counts_toward_the_restored_depth() {
    let rig = Rig::with_limits(DependentCacheLimits {
        max_bytes: 16 * 1024,
        max_entries: 3,
    });
    let mut rig = Rig::loaded_in(rig, "ticking", 3);
    rig.panels(&[("ticking", "jira@2/ticking"), ("heard", "jira@2/heard")]);
    rig.approve_all();
    let other = rig.take("heard");
    rig.finish_with(&other, &page_text(&["1"], Some("c1"), false));
    rig.load("heard", Audience::Shared, "1", 1);
    assert_eq!(rig.cache("ticking").len(), 2, "one page was evicted");
    let first = rig.background("ticking");
    rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
    assert_eq!(rig.catch_up("ticking"), ["d1", "d2", "d3"]);
    assert_eq!(rig.cursors("ticking"), ["d1", "d2", "d3"]);
}

#[test]
fn a_partial_catch_up_page_counts() {
    let mut rig = Rig::loaded("ticking", 2);
    let one = rig.catching_up("ticking");
    let mut partial: Value = serde_json::from_str(&page_text(&["3"], Some("d2"), false)).unwrap();
    partial["errors"] =
        json!([{"source":"example","code":"source_failed","message":"unavailable"}]);
    rig.finish_with(&one, &partial.to_string());
    let two = rig.take("ticking");
    assert_eq!(cursor_of(&two), Some("d2"));
    rig.finish_with(&two, &page_text(&["4"], Some("d3"), false));
    assert!(rig.runs.is_empty());
    assert_eq!(rig.cursors("ticking"), ["d1", "d2"]);
}

#[test]
fn a_restored_refresh_publishes_one_refreshed_event() {
    let mut rig = Rig::loaded("ticking", 2);
    let before = rig.bus.head(&rig.space).unwrap().seq;
    let first = rig.background("ticking");
    rig.finish_with(&first, &page_text(&["1", "2", "3"], Some("d1"), false));
    assert_eq!(rig.bus.head(&rig.space).unwrap().seq, before);
    assert_eq!(rig.catch_up("ticking"), ["d1", "d2"]);
    let events: Vec<_> = rig.bus.events_after(&rig.space, before).collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].topic, "issue.refreshed");
    let payload: Value = serde_json::from_str(&events[0].payload).unwrap();
    assert_eq!(payload["count"], 3);
}

#[test]
fn a_busy_engine_puts_a_catch_up_run_back() {
    let mut rig = Rig::loaded("heard", 2);
    let one = rig.catching_up("heard");
    rig.sched.apply_engine_busy(one.ticket, rig.at());
    rig.step();
    assert!(rig.runs.is_empty());
    rig.tick(rig.now + 1_000);
    assert_eq!(rig.catch_up("heard"), ["d1", "d2"]);
    assert_eq!(rig.cursors("heard"), ["d1", "d2"]);
    assert!(rig.last("heard").event.is_some());
}

#[test]
fn a_space_used_again_restores_its_depth() {
    let mut rig = Rig::loaded("ticking", 2);
    rig.leave_space();
    rig.unused();
    rig.tick(rig.now + 90_000);
    assert!(rig.runs.is_empty());
    rig.used();
    rig.tick(rig.now);
    let first = rig.take("ticking");
    rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
    assert_eq!(rig.catch_up("ticking"), ["d1", "d2"]);
    assert_eq!(rig.cursors("ticking"), ["d1", "d2"]);
}

#[test]
fn the_depth_ends_with_the_last_app_connection() {
    for panel in ["ticking", "heard"] {
        let mut rig = Rig::loaded(panel, 2);
        // A transport that never watched a layout isn't an app.
        assert!(rig.sched.observe_selection_transport(ConnectionId(5)));
        rig.disconnect(APP);
        let first = rig.background(panel);
        rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
        assert!(rig.runs.is_empty(), "{panel}");
        assert!(rig.cursors(panel).is_empty(), "{panel}");
        assert_eq!(rig.offer(panel), Some("d1"));
    }
}

#[test]
fn a_catch_up_outlives_the_last_app_only_for_a_shared_target() {
    let mut rig = Rig::loaded("ticking", 2);
    rig.panels(&[
        ("ticking", "jira@2/ticking"),
        ("follows-ticking", "jira@2/follows-ticking"),
    ]);
    rig.approve_all();
    let first = rig.take("follows-ticking");
    rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
    rig.load("follows-ticking", CLIENT, "1", 1);
    rig.tick(rig.now + 30_000);
    for panel in ["ticking", "follows-ticking"] {
        let first = rig.take(panel);
        rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
    }
    let shared = rig.take("ticking");
    let own = rig.take("follows-ticking");

    rig.disconnect(APP);
    assert!(rig.cancels().contains(&own.ticket));
    rig.finish_with(&own, &page_text(&["3"], None, false));
    assert!(rig.cache("follows-ticking").is_empty());
    rig.finish_with(&shared, &page_text(&["3"], Some("d2"), false));
    assert_eq!(rig.catch_up("ticking"), ["d2"]);
    assert_eq!(rig.cursors("ticking"), ["d1", "d2"]);
}

#[test]
fn the_depth_stays_while_another_app_is_connected() {
    for (leaving, staying, issue) in [(APP, OTHER_APP, "2"), (OTHER_APP, APP, "1")] {
        let mut rig = Rig::loaded("ticking", 2);
        rig.panels(&[
            ("ticking", "jira@2/ticking"),
            ("follows-ticking", "jira@2/follows-ticking"),
        ]);
        rig.approve_all();
        rig.second_app();
        for (audience, issue) in [(CLIENT, "1"), (OTHER_CLIENT, "2")] {
            let first = rig.take_following("follows-ticking", issue);
            rig.finish_with(&first, &page_text(&["1"], Some("c1"), false));
            rig.load("follows-ticking", audience, issue, 1);
        }
        rig.disconnect(leaving);
        rig.tick(rig.now + 30_000);
        let shared = rig.take("ticking");
        rig.finish_with(&shared, &page_text(&["1"], Some("d1"), false));
        let own = rig.take_following("follows-ticking", issue);
        rig.finish_with(&own, &page_text(&["1"], Some("d1"), false));
        assert_eq!(rig.runs.len(), 2, "both catch up");
        while !rig.runs.is_empty() {
            let run = rig.runs.remove(0);
            rig.finish_with(&run, &page_text(&["3"], None, false));
        }
        assert_eq!(rig.cursors("ticking"), ["d1"]);
        let kept = rig.kept("follows-ticking", Audience::Client(staying));
        assert_eq!(kept.len(), 1);
    }
}

#[test]
fn a_quick_reconnect_keeps_a_shared_lists_depth() {
    let mut rig = Rig::loaded("ticking", 2);
    rig.disconnect(APP);
    assert!(rig.sched.connect_selection(ConnectionId(3)));
    rig.step();
    let first = rig.background("ticking");
    rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
    assert_eq!(rig.catch_up("ticking"), ["d1", "d2"]);
}

#[test]
fn a_load_more_after_a_failed_catch_up_clears_its_note() {
    for panel in ["ticking", "follows-ticking"] {
        let mut rig = Rig::loaded(panel, 2);
        let audience = Rig::audience_of(panel);
        let listed = |rig: &Rig| match audience {
            Audience::Shared => rig.announced(panel),
            _ => rig.client_announced(panel, APP),
        };
        let run = rig.catching_up(panel);
        rig.fail(&run);

        rig.request(panel, audience, "c3").unwrap();
        let more = rig.take(panel);
        rig.fail(&more);
        assert_eq!(
            listed(&rig).error.unwrap().0,
            "later_page_failed",
            "{panel}"
        );

        rig.request(panel, audience, "c3").unwrap();
        let more = rig.take(panel);
        rig.finish_with(&more, &page_text(&["9"], Some("c4"), false));
        let after = listed(&rig);
        assert_eq!(after.state, PanelState::Validated, "{panel}");
        assert_eq!(after.error, None, "{panel}");
        assert_eq!(after.result.unwrap().later_pages.len(), 3, "{panel}");
    }
}

#[test]
fn a_settings_reread_puts_a_catch_up_run_back() {
    let mut rig = Rig::loaded("heard", 2);
    let one = rig.catching_up("heard");
    rig.sched
        .space_file_changed(&rig.space, SpaceFile::Settings);
    rig.step();
    assert!(rig.cancels().contains(&one.ticket));
    rig.sched.apply_skipped(one.ticket, rig.at());
    rig.step();
    assert!(rig.runs.is_empty());
    rig.sched.apply_space_file(
        &rig.space,
        SpaceFile::Settings,
        stored(None),
        rig.at(),
        WALL,
    );
    rig.step();
    assert_eq!(rig.catch_up("heard"), ["d1", "d2"]);
    assert_eq!(rig.cursors("heard"), ["d1", "d2"]);
    assert!(rig.last("heard").event.is_some());

    // A read that changes the evaluation drops the catch-up.
    let mut rig = Rig::loaded("ticking", 2);
    let one = rig.catching_up("ticking");
    rig.sched.space_file_changed(&rig.space, SpaceFile::Lock);
    rig.step();
    rig.sched.apply_skipped(one.ticket, rig.at());
    rig.sched.apply_space_file(
        &rig.space,
        SpaceFile::Lock,
        stored(Some("not a lock")),
        rig.at(),
        WALL,
    );
    rig.step();
    assert!(rig.runs.is_empty());
    assert!(rig.kept("ticking", Audience::Shared).is_empty());
    assert!(rig.cache("ticking").is_empty());
}

#[test]
fn a_held_catch_up_reply_continues_or_is_dropped() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Meanwhile {
        SameInput,
        NewInput,
        Revoked,
    }
    for meanwhile in [
        Meanwhile::SameInput,
        Meanwhile::NewInput,
        Meanwhile::Revoked,
    ] {
        let mut rig = Rig::loaded("follows-ticking", 2);
        let panel = "follows-ticking";
        let shown = rig.client_announced(panel, APP).result.unwrap();
        let run = rig.catching_up(panel);

        rig.sched.invalidate_selection(&rig.space);
        rig.hold(&run, &page_text(&["3"], Some("d2"), false));
        match meanwhile {
            Meanwhile::SameInput => rig.step(),
            Meanwhile::NewInput => {
                rig.gesture = Some(json!({"id":"2"}));
                rig.step();
            }
            Meanwhile::Revoked => rig.revoke(),
        }
        match meanwhile {
            Meanwhile::SameInput => {
                assert_eq!(rig.catch_up(panel).len(), 1);
                assert_eq!(rig.kept(panel, CLIENT).len(), 2);
                let after = rig.client_announced(panel, APP).result.unwrap();
                assert_ne!(after.result_id, shown.result_id);
            }
            Meanwhile::NewInput => {
                let fresh = rig.take(panel);
                assert_eq!(cursor_of(&fresh), None);
                assert_eq!(followed(&fresh), "2");
                assert!(rig.runs.is_empty());
                assert!(rig.cache(panel).is_empty());
            }
            Meanwhile::Revoked => {
                assert!(rig.runs.is_empty());
                assert!(rig.cache(panel).is_empty());
            }
        }
    }
}

impl Rig {
    /// Applies a run's reply without taking the selection turn that is due.
    fn hold(&mut self, order: &RunOrder, text: &str) {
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
    }
}

/// A page of `records` issues of about 2 KiB each, offering `next`.
fn sized_page(id: &str, next: &str, records: usize) -> String {
    let records: Vec<_> = (0..records)
        .map(|n| {
            let mut record = issue(&format!("{id}-{n}"));
            record["labels"] = json!(["x".repeat(1_800)]);
            record
        })
        .collect();
    json!({
        "type": "combine/issue@1",
        "records": records,
        "page": {"next_cursor": next, "truncated": false}
    })
    .to_string()
}

/// Everything a client can see of a list, and the event history.
#[derive(Debug, PartialEq)]
struct Shown {
    result: u64,
    later: Vec<u64>,
    kept: Vec<(String, u64)>,
    offer: Option<String>,
    head: Option<u64>,
}

impl Rig {
    /// Lists with their first page and `pages` small later pages, in caches of these limits.
    fn lists(panels: &[&str], pages: usize, max_bytes: usize, max_entries: usize) -> Rig {
        let mut rig = Rig::placed_in(
            Rig::with_limits(DependentCacheLimits {
                max_bytes,
                max_entries,
            }),
            panels,
        );
        for panel in panels {
            let first = rig.take(panel);
            rig.finish_with(&first, &page_text(&["1", "2"], Some("c1"), false));
        }
        rig.pull();
        for panel in panels {
            rig.load(panel, Audience::Shared, "1", pages);
        }
        rig
    }

    fn staged(&self) -> usize {
        self.sched.staged_page_bytes()
    }

    fn shown(&self, panel: &str) -> Shown {
        let result = self.announced(panel).result.unwrap();
        Shown {
            result: result.result_id,
            later: result.later_pages,
            kept: self.kept(panel, Audience::Shared),
            offer: self.offer(panel).map(str::to_owned),
            head: self.bus.head(&self.space).map(|head| head.seq),
        }
    }

    fn all_readable(&self, panel: &str) -> bool {
        self.sched
            .kept_pages(&self.space, panel, Audience::Shared)
            .iter()
            .all(|page| page.result.is_some())
    }

    /// The refresh published nothing and left no mark on the old list.
    fn assert_refused(&self, panel: &str, before: &Shown) {
        assert_eq!(&self.shown(panel), before, "{panel}");
        assert_eq!(
            self.last_code(panel).as_deref(),
            Some("later_page_failed"),
            "{panel}"
        );
        let result = self.announced(panel).result.unwrap();
        assert!(!result.failed && !result.stale, "{panel}");
    }
}

#[test]
fn a_replacement_the_page_cache_cannot_hold_leaves_the_old_list() {
    // By size: two pages of `records` each in a 24 KiB cache.
    for (records, fits) in [(1, true), (4, true), (7, false), (20, false)] {
        let mut rig = Rig::lists(&["ticking"], 2, 24 * 1024, 256);
        let first = rig.background("ticking");
        let before = rig.shown("ticking");
        rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
        let mut next = 1;
        while !rig.runs.is_empty() {
            let run = rig.take("ticking");
            next += 1;
            let text = sized_page(&format!("q{next}"), &format!("d{next}"), records);
            rig.finish_with(&run, &text);
        }
        assert_eq!(rig.staged(), 0, "{records}");
        assert!(rig.all_readable("ticking"), "{records}");
        if fits {
            assert_eq!(rig.cursors("ticking"), ["d1", "d2"], "{records}");
            continue;
        }
        rig.assert_refused("ticking", &before);
        // The next refresh tries again.
        let first = rig.background("ticking");
        rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
        assert_eq!(rig.catch_up("ticking"), ["d1", "d2"]);
        assert_eq!(rig.cursors("ticking"), ["d1", "d2"]);
        assert_eq!(rig.last_code("ticking"), None);
    }

    // By count: three pages can't all be kept in two entries.
    let mut rig = Rig::lists(&["ticking"], 3, 24 * 1024, 2);
    let first = rig.background("ticking");
    let before = rig.shown("ticking");
    rig.finish_with(&first, &page_text(&["1"], Some("d1"), false));
    assert_eq!(rig.catch_up("ticking"), ["d1", "d2", "d3"]);
    rig.assert_refused("ticking", &before);
}

#[test]
fn staged_results_of_every_target_share_one_limit() {
    const LIMIT: usize = 24 * 1024;
    const LISTS: [&str; 4] = ["ticking", "ticking-snap", "heard", "heard-snap"];
    let mut rig = Rig::lists(&LISTS, 2, LIMIT, 256);
    rig.panels(&[
        ("ticking", "jira@2/ticking"),
        ("ticking-snap", "jira@2/ticking-snap"),
        ("heard", "jira@2/heard"),
        ("heard-snap", "jira@2/heard-snap"),
        ("appends", "jira@2/appends"),
    ]);
    rig.approve_all();
    let other = rig.take("appends");
    rig.finish_with(&other, &page_text(&["1"], None, false));

    rig.now += 30_000;
    rig.tick(rig.now);
    rig.finished();
    rig.pull();
    let before: Vec<_> = LISTS.iter().map(|panel| rig.shown(panel)).collect();
    // Every first page is about 8 KiB, so no more than two are held at once.
    for panel in LISTS {
        let first = rig.take(panel);
        rig.finish_with(&first, &sized_page("1", "d1", 4));
        assert!(rig.staged() <= LIMIT, "{panel}: {}", rig.staged());
    }
    assert!(rig.staged() > 0);
    let refused: Vec<_> = LISTS
        .iter()
        .zip(&before)
        .filter(|(panel, _)| rig.last_code(panel).as_deref() == Some("later_page_failed"))
        .collect();
    assert_eq!(refused.len(), 2);
    for (panel, before) in &refused {
        // An event of the other lists' own moves the head.
        let after = rig.shown(panel);
        assert_eq!(after.result, before.result, "{panel}");
        assert_eq!(after.later, before.later, "{panel}");
    }

    // A first page with no later pages to load is never held, so a full limit doesn't stop it.
    let shown = rig.good("appends");
    rig.refresh("appends");
    let other = rig.take("appends");
    rig.finish_with(&other, &sized_page("p", "c1", 4));
    assert_ne!(rig.good("appends"), shown);

    while !rig.runs.is_empty() {
        let run = rig.runs.remove(0);
        rig.finish_with(&run, &page_text(&["3"], None, false));
        assert!(rig.staged() <= LIMIT);
    }
    assert_eq!(rig.staged(), 0);
}

#[test]
fn every_end_of_a_catch_up_frees_what_it_staged() {
    #[derive(Debug, Clone, Copy)]
    enum End {
        Published,
        Failed,
        Superseded,
        NewInput,
        Revoked,
        Removed,
        Disconnected,
        Unused,
    }
    for end in [
        End::Published,
        End::Failed,
        End::Superseded,
        End::NewInput,
        End::Revoked,
        End::Removed,
        End::Disconnected,
        End::Unused,
    ] {
        let panel = "follows-ticking";
        let mut rig = Rig::loaded(panel, 2);
        let one = rig.catching_up(panel);
        rig.finish_with(&one, &page_text(&["3"], Some("d2"), false));
        let two = rig.take(panel);
        assert!(rig.staged() > 0, "{end:?}");
        match end {
            End::Published => rig.finish_with(&two, &page_text(&["4"], None, false)),
            End::Failed => rig.fail(&two),
            End::Superseded => {
                rig.sched
                    .refresh_for_connection(&rig.space, panel, APP, rig.at())
                    .unwrap();
                rig.step();
            }
            End::NewInput => {
                rig.gesture = Some(json!({"id":"2"}));
                rig.sched.invalidate_selection(&rig.space);
                rig.step();
            }
            End::Revoked => rig.revoke(),
            End::Removed => rig.panels(&[]),
            End::Disconnected => rig.disconnect(APP),
            End::Unused => rig.unused(),
        }
        assert_eq!(rig.staged(), 0, "{end:?}");
    }
}

#[test]
fn a_failed_first_page_then_a_failed_catch_up_reads_current_again() {
    let mut rig = Rig::loaded("ticking", 2);
    let first = rig.background("ticking");
    rig.fail(&first);
    assert!(rig.announced("ticking").result.unwrap().failed);
    let run = rig.catching_up("ticking");
    rig.fail(&run);
    let result = rig.announced("ticking").result.unwrap();
    assert!(!result.failed && !result.stale);
    assert_eq!(
        rig.last_code("ticking").as_deref(),
        Some("later_page_failed")
    );
    assert_eq!(rig.cursors("ticking"), ["c1", "c2"]);
}
