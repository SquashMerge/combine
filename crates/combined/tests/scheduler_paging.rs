#![cfg(feature = "test-support")]
//! Later pages of a paged panel in the scheduler: what a target may ask for, the page run and its
//! generation, the kept pages and the page cache, and what a first page, an event, an evaluation
//! change or the interval does to them. Every test drives `Scheduler` with explicit times.

use std::collections::BTreeMap;

use combine_protocol::{HostId, TermId};
use combined::core::{
    canonical_json, AppendTime, Audience, BuiltIn, BuiltInNote, ConnectionId, EventBus,
    EventLimits, IdSource, NonNullSelectionValue, PageRefusal, PanelFolder, PanelRead, PanelStore,
    PanelTiming, RecordTypeRegistry, RunOrder, RunOutcome, RunTicket, Scheduler, SchedulerEffect,
    SchedulerLimits, SchedulerSettings, SchedulerTiming, SelectionOperation, SelectionStore,
    PANEL_FILE, QUEUE_MAX, RESULTS_MAX_BYTES,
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
                Default::default(),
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
        let mut rig = Rig::new();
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

#[test]
fn the_explicit_slot_pages_and_a_later_explicit_refresh_discards_them() {
    let mut rig = Rig::placed(&["follows"]);
    let first = rig.take("follows");
    rig.finish_with(&first, &page_text(&["1"], None, false));
    let state = || BTreeMap::from([("selected_issue".to_owned(), json!({"id":"1"}))]);
    let at = rig.at();
    rig.sched
        .refresh_explicit(&rig.space, "follows", state(), None, at)
        .unwrap();
    rig.step();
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
    assert_eq!(
        format!(
            "{:?}",
            rig.sched
                .refresh_explicit(&rig.space, "follows", state(), None, at)
                .unwrap_err()
        ),
        "Busy"
    );
    rig.finish_with(&one, &page_text(&["2"], None, false));
    let kept = rig.kept("follows", Audience::Explicit);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].0, "c1");
    let cached = kept[0].1;
    assert!(rig.cache("follows").contains(&cached));

    rig.sched
        .refresh_explicit(&rig.space, "follows", state(), None, at)
        .unwrap();
    rig.step();
    assert!(rig.kept("follows", Audience::Explicit).is_empty());
    assert!(!rig.cache("follows").contains(&cached));
    let rerun = rig.take("follows");
    assert_eq!(rerun.page, Some(PageContext { cursor: None }));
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
