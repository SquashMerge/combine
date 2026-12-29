#![cfg(feature = "test-support")]
//! The run scheduler: evaluation, approval, queueing, permits, answers and the last good result.
//! Every test drives `Scheduler` with explicit times.

use std::collections::BTreeMap;
use std::sync::Arc;

use combine_protocol::{HostId, PanelState, TermId};
use combined::core::PluginPanelEntry;
use combined::core::{
    render, select, AppendTime, ApproveRefusal, BaseTicket, BuiltIn, BuiltInNote, ChangeJob,
    ChangeJobs, ChangesKey, ChangesOrder, ChangesSummary, ConnectionId, CountFate, CountTicket,
    DependentCacheLimits, Ended, EventBus, EventLimits, IdSource, JobTicket, LastGoodMark,
    ManifestRefusal, NonNullSelectionValue, PanelFolder, PanelRead, PanelStore, PanelTiming,
    PluginPanelStatus, ProblemCode, ProjectOrder, ReadFate, RecordTypeRegistry, RefreshRefusal,
    Refreshed, ResultRefusal, ResultShape, RunDescriptor, RunOrder, RunOutcome, RunTicket,
    ScheduledPreparation, ScheduledResult, Scheduler, SchedulerEffect, SchedulerLimits,
    SchedulerSettings, SchedulerTiming, SelectionOperation, SelectionReadRefusal,
    SelectionRefreshRefusal, SelectionStore, TriggerEvent, UserApproval,
    ValidatedScheduledCompletion, APPROVAL_OVERLAY_MAX, EVENT_RUN_GAP_MS, JUMP_STREAK_MAX,
    PANEL_FILE, QUEUE_MAX, RESULTS_MAX_BYTES, SPEC_HOST_RUNS, SPEC_SPACE_RUNS,
};
use combined::model::{
    BaseName, ChangesError, ChangesHead, ChangesTarget, ContentHash, EventCursor, EventSource,
    Fingerprint, Millis, Origin, PluginPanelFile, PluginRef, Provenance, RefreshedEvent,
    RefreshedTopic, Scope, SpaceFile, SpaceId, Subject, TrustFile, ValueApproval,
};
use combined::ports::{
    DirListing, EntryKind, HostTrust, HostTrustSnapshot, ListedEntry, LoaderOutput, LoaderRun,
    StoreError, StoreRevision, StoredFile, Trace, ENGINE_CONCURRENCY, LOADER_WORKERS, NOT_APPROVED,
};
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
const EMPTY_ISSUES: &str =
    r#"{"type":"combine/issue@1","records":[],"page":{"next_cursor":null,"truncated":false}}"#;

const SELECTION_PLUGIN: &str = r#"{
 "version":1,"name":"focus","release":"1.0.0",
 "kinds":["set-pr","set-issue","set-other","detail"],
 "panels":{
  "prs":{"title":"PRs","kind":"focus@1/set-pr","loader":"l.js"},
  "issues":{"title":"Issues","kind":"focus@1/set-issue","loader":"l.js"},
  "other":{"title":"Other","kind":"focus@1/set-other","loader":"l.js"},
  "primary":{"title":"Detail","kind":"focus@1/detail","loader":"l.js","refresh":{"interval_secs":10}},
  "minutely":{"title":"Detail","kind":"focus@1/detail","loader":"l.js","refresh":{"interval_secs":60}},
  "external-detail":{"title":"Detail","kind":"focus@1/detail","reads":["focus@1/set-pr","catalog@1/tag"],"loader":"l.js",
    "params":{"type":"object","additionalProperties":false,"properties":{"view":{"type":"string","x-combine-setting":"focus.view"}}}},
  "both":{"title":"Detail","kind":"focus@1/detail","reads":["focus@1/set-pr","focus@1/set-issue"],"loader":"l.js"},
  "issue-only":{"title":"Detail","kind":"focus@1/detail","reads":["focus@1/set-issue"],"loader":"l.js"},
  "plain":{"title":"Plain","produces":"combine/issue@1","loader":"l.js"},
  "list":{"title":"Issues","produces":"combine/issue@1","loader":"l.js","refresh":{"interval_secs":10}},
  "listen":{"title":"Listen","produces":"combine/issue@1","loader":"l.js","refresh":{"on_event":[{"topic":"issue.*"},{"topic":"terminal.finished"}]}},
  "exact":{"title":"Exact","produces":"combine/issue@1","loader":"l.js","refresh":{"on_event":[{"topic":"issue.refreshed"}]}}
 }
}"#;
const SET_PR: &str = r#"{"version":1,"title":"PRs","record":"combine/log@1",
 "selection":{"sets":"picked_pr","value":"/message","schema":{"type":"object"}},"view":{}}"#;
const SET_ISSUE: &str = r#"{"version":1,"title":"Issues","record":"combine/log@1",
 "selection":{"sets":"picked_issue","value":"/message","schema":{"type":"object"}},"view":{}}"#;
const SET_OTHER: &str = r#"{"version":1,"title":"Other","record":"combine/log@1",
 "selection":{"sets":"other","value":"/message","schema":{"type":"object"}},"view":{}}"#;
const DETAIL: &str = r#"{"version":1,"title":"Detail","record":"combine/pull_request@1",
 "selection":{"reads":"picked_pr"},"view":{}}"#;
const CATALOG: &str = r#"{"version":1,"name":"catalog","release":"1.0.0","kinds":["tag"],
 "panels":{"tags":{"title":"Tags","kind":"catalog@1/tag","loader":"l.js"}}}"#;
const TAG: &str = r#"{"version":1,"title":"Tags","record":"combine/log@1",
 "selection":{"sets":"picked_tag","value":"/message","schema":{"type":"object"}},"view":{}}"#;
const A: ConnectionId = ConnectionId(1);
const B: ConnectionId = ConnectionId(2);
const C: ConnectionId = ConnectionId(3);

fn install_focus(trust: &FixedHostTrust, loader: &str) -> String {
    install_focus_with_detail(trust, loader, DETAIL)
}

fn install_focus_with_detail(trust: &FixedHostTrust, loader: &str, detail: &str) -> String {
    install_focus_manifest(trust, SELECTION_PLUGIN, loader, detail)
}

fn install_focus_manifest(
    trust: &FixedHostTrust,
    manifest: &str,
    loader: &str,
    detail: &str,
) -> String {
    trust.install(
        Scope::Host,
        &[
            ("plugin.json", manifest),
            ("l.js", loader),
            ("kinds/set-pr.json", SET_PR),
            ("kinds/set-issue.json", SET_ISSUE),
            ("kinds/set-other.json", SET_OTHER),
            ("kinds/detail.json", detail),
        ],
    )
}

struct SelectionRig {
    rig: Rig,
    panels: PanelStore,
    selections: SelectionStore,
    registry: &'static RecordTypeRegistry,
}

impl SelectionRig {
    fn new(settings: SchedulerSettings, cache: DependentCacheLimits) -> Self {
        let mut rig = Rig::new(settings);
        rig.sched = Scheduler::new_selection_aware(settings, cache);
        install_focus(&rig.trust, LOADER);
        rig.sync_trust();
        let mut panels = PanelStore::new(PanelTiming::default());
        panels.start(Millis(rig.now));
        Self {
            rig,
            panels,
            selections: SelectionStore::new().unwrap(),
            registry: RecordTypeRegistry::shipped().unwrap(),
        }
    }

    fn listing(&mut self, space: &SpaceId, entries: &[(&str, EntryKind)]) {
        self.rig.sched.invalidate_selection(space);
        self.panels.apply_listing(
            space,
            Ok(Some(DirListing {
                entries: entries
                    .iter()
                    .map(|(id, kind)| ListedEntry {
                        name: (*id).to_owned(),
                        kind: *kind,
                    })
                    .collect(),
                truncated: false,
            })),
            Millis(self.rig.now),
        );
    }

    fn read(&mut self, space: &SpaceId, id: &str, kind: &str) {
        let plugin = match kind {
            "changes" => "combine@1/changes".to_owned(),
            kind => format!("focus@1/{kind}"),
        };
        let panel = format!(r#"{{"version":1,"plugin":"{plugin}"}}"#);
        self.read_file(space, id, &panel);
    }

    fn read_file(&mut self, space: &SpaceId, id: &str, panel: &str) {
        self.rig.sched.invalidate_selection(space);
        self.panels.apply_read(
            &PanelFolder::Workspace {
                space: space.clone(),
                panel: id.to_owned(),
            },
            PANEL_FILE,
            PanelRead::Found {
                hash: ContentHash(Sha256::digest(panel.as_bytes()).into()),
                bytes: panel.as_bytes().to_vec(),
            },
            Millis(self.rig.now),
            &mut self.rig.ids,
        );
    }

    fn load(&mut self, path: &str, entries: &[(&str, &str)]) -> SpaceId {
        let space = self.rig.open(path);
        self.panels.add_space(&space, Millis(self.rig.now));
        self.listing(
            &space,
            &entries
                .iter()
                .map(|(id, _)| (*id, EntryKind::Directory))
                .collect::<Vec<_>>(),
        );
        for (id, kind) in entries {
            self.read(&space, id, kind);
        }
        self.rig.sched.set_panels(
            &space,
            self.panels.plugin_panels(&space),
            Millis(self.rig.now),
            self.rig.wall,
        );
        self.rig.approve_all();
        self.panels.take_effects();
        space
    }

    fn turn(
        &mut self,
        space: &SpaceId,
        ops: Vec<(ConnectionId, &str, SelectionOperation)>,
    ) -> Vec<combined::core::AutomaticClear> {
        let mut turn = self
            .selections
            .scheduling_turn(space, &self.panels, &mut self.rig.sched)
            .unwrap();
        for (connection, key, operation) in ops {
            assert!(matches!(
                turn.apply(connection, key, operation),
                Some(combined::core::SelectionOutcome::Applied { .. })
            ));
        }
        let batch = turn.seal();
        let reports = self
            .rig
            .sched
            .apply_selection_turn(
                batch,
                Millis(self.rig.now),
                Scheduler::publication_context(&mut self.rig.bus, self.rig.wall, &mut || {
                    Some(self.rig.ids.take_id())
                }),
            )
            .unwrap();
        self.rig.step();
        reports
    }

    fn finish(&mut self, order: &RunOrder, text: &str) {
        let mut epoch = self.rig.ids.0;
        self.finish_with_epoch(order, LoaderOutput::Returned(text.to_owned()), &mut || {
            epoch += 1;
            Some(epoch)
        });
        self.rig.ids.0 = epoch;
    }

    /// What the server does when it sends `A` the space's `panels`.
    fn offer(&mut self, space: &SpaceId) {
        let shown = self
            .rig
            .sched
            .client_announcements(space, A, Millis(self.rig.now));
        self.rig.sched.note_offered(A, space, &shown);
    }

    /// The spaces marked changed; `A`, watching `space`, is sent its `panels` if it is one.
    fn pushes(&mut self, space: &SpaceId) -> Vec<SpaceId> {
        let changed = self.rig.sched.take_wire_changes();
        if changed.contains(space) {
            self.offer(space);
        }
        changed
    }

    fn fail(&mut self, order: &RunOrder, summary: &str) {
        let output = LoaderOutput::Failed(combined::ports::LoaderFailure {
            code: combined::ports::RunErrorCode::LoaderError,
            summary: summary.to_owned(),
            loader_message: None,
        });
        let mut epoch = self.rig.ids.0;
        self.finish_with_epoch(order, output, &mut || {
            epoch += 1;
            Some(epoch)
        });
        self.rig.ids.0 = epoch;
    }

    fn finish_with_epoch(
        &mut self,
        order: &RunOrder,
        output: LoaderOutput,
        reserve_epoch: &mut dyn FnMut() -> Option<u64>,
    ) {
        let completion = order.s2.validation.validate(
            self.registry,
            &LoaderRun {
                output,
                trace: Trace::default(),
                finished_ms: self.rig.wall,
                stream: None,
            },
        );
        self.rig.sched.apply_run_with_events(
            order.ticket,
            completion,
            Millis(self.rig.now),
            Scheduler::publication_context(&mut self.rig.bus, self.rig.wall, reserve_epoch),
        );
        self.rig.step();
    }

    fn finish_setters(&mut self) {
        for run in self.rig.take_runs() {
            assert_eq!(run.descriptor.name(), "combine/log@1");
            self.finish(&run, "[]");
        }
    }

    fn result_id(&self, space: &SpaceId, panel: &str, id: ConnectionId) -> Option<u64> {
        self.rig
            .sched
            .client_view(space, panel, id, Millis(self.rig.now))
            .result_id()
    }

    fn view_offer(&self, space: &SpaceId, panel: &str, id: ConnectionId) -> (u64, u64, u64) {
        let announced = self
            .rig
            .sched
            .client_announcements(space, id, Millis(self.rig.now));
        let result = announced[panel].result.as_ref().unwrap();
        (
            self.panels.get(space, panel).unwrap().0.revision,
            result.target_generation.unwrap_or(result.generation),
            result.result_id,
        )
    }

    fn request_view_refresh(
        &mut self,
        space: &SpaceId,
        panel: &str,
        connection: ConnectionId,
        provenance: Provenance,
    ) -> Result<Option<Refreshed>, SelectionRefreshRefusal> {
        let offer = self.view_offer(space, panel, connection);
        let generation = self.rig.sched.is_dependent(space, panel).then_some(offer.1);
        self.rig.sched.refresh_from_view(
            space,
            panel,
            connection,
            (offer.2, generation, provenance),
            Some(offer),
            Millis(self.rig.now),
        )
    }

    fn finish_issue_loads(&mut self) {
        while !self.rig.runs.is_empty() {
            for run in self.rig.take_runs() {
                self.finish(&run, "[]");
            }
        }
    }

    fn only_run(&mut self) -> RunOrder {
        let [run]: [RunOrder; 1] = self.rig.take_runs().try_into().expect("one dispatch");
        run
    }

    fn refresh_client(
        &mut self,
        space: &SpaceId,
        panel: &str,
        connection: ConnectionId,
    ) -> RunOrder {
        self.rig
            .sched
            .refresh_for_connection(space, panel, connection, Millis(self.rig.now))
            .unwrap();
        self.rig.step();
        self.only_run()
    }

    fn refresh_explicit(&mut self, space: &SpaceId, id: u64, last: Option<String>) -> RunOrder {
        self.rig
            .sched
            .refresh_explicit(space, "detail", pr_state(id), last, Millis(self.rig.now))
            .unwrap();
        self.rig.step();
        self.only_run()
    }
}

fn picked_pr(id: u64) -> Value {
    json!({"id": id, "project": "demo"})
}

fn gesture(value: Value) -> SelectionOperation {
    SelectionOperation::Gesture(NonNullSelectionValue::from_json(value))
}

fn restore(value: Value) -> SelectionOperation {
    SelectionOperation::Restore(NonNullSelectionValue::from_json(value).unwrap())
}

fn pr_state(id: u64) -> BTreeMap<String, Value> {
    BTreeMap::from([("picked_pr".to_owned(), picked_pr(id))])
}

fn pr_last() -> Option<String> {
    Some("picked_pr".to_owned())
}

fn run_state(run: &RunOrder) -> (&BTreeMap<String, Value>, Option<&str>) {
    let selection = run.s2.selection.as_ref().unwrap();
    (&selection.state, selection.last.as_deref())
}

fn record_ref(id: &str) -> Value {
    json!({"backend":"github","site":"github.com","scope":"demo/example","id":id})
}

fn issue_record(reference: Value) -> Value {
    json!({
        "ref":reference, "title":"Issue", "state":"Open", "native_state":"open",
        "url":"https://example.test/issue", "assignees":[], "labels":[],
        "updated_at":"1970-01-01T00:00:00Z"
    })
}

fn pull_request_record(id: &str) -> Value {
    json!({
        "ref":record_ref(id), "title":"Pull request", "state":"Open", "author":"user",
        "url":"https://example.test/pr", "head":"topic", "base":"main",
        "updated_at":"1970-01-01T00:00:00Z"
    })
}

#[test]
fn observed_transports_activate_once_in_watch_order_not_allocation_order() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.rig.open("/work/transports");
    assert!(s.rig.sched.observe_selection_transport(A));
    assert!(s.rig.sched.observe_selection_transport(B));
    assert!(matches!(
        s.rig.sched.client_view(&space, "detail", A, Millis(1)),
        combined::core::ClientView::Disconnected
    ));
    assert!(s.rig.sched.activate_selection_transport(B));
    assert!(s.rig.sched.activate_selection_transport(A));
    assert!(!s.rig.sched.activate_selection_transport(A));
    assert!(!s.rig.sched.observe_selection_transport(A));
    s.selections.disconnect_scheduling(&mut s.rig.sched, A);
    assert!(!s.rig.sched.activate_selection_transport(A));
    assert!(!s.rig.sched.connect_selection(A));
    assert!(matches!(
        s.rig.sched.client_view(&space, "detail", B, Millis(1)),
        combined::core::ClientView::NotReady
    ));
}

#[test]
fn accepted_turns_fence_held_replies_before_release_even_when_input_recovers() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    s.rig.sched.connect_selection(A);
    let space = s.load("/work/accepted", &[("prs", "prs"), ("detail", "primary")]);
    s.finish_setters();
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(1)))]);
    let old = s.only_run();
    s.rig.sched.invalidate_selection(&space);
    s.finish(&old, "[]");
    assert_eq!(s.result_id(&space, "detail", A), None);

    let mut turn = s
        .selections
        .scheduling_turn(&space, &s.panels, &mut s.rig.sched)
        .unwrap();
    turn.apply(A, "picked_pr", gesture(Value::Null));
    assert!(turn.held_value(A, "picked_pr").is_none());
    let batch = turn.seal();
    let duplicate = batch.clone();
    let (withdrawn, reports) = s
        .rig
        .sched
        .accept_selection_turn(batch, Millis(s.rig.now))
        .unwrap();
    assert!(reports.is_empty());
    assert!(s
        .rig
        .sched
        .accept_selection_turn(duplicate, Millis(s.rig.now))
        .is_none());
    assert_eq!(s.result_id(&space, "detail", A), None);

    let mut turn = s
        .selections
        .scheduling_turn(&space, &s.panels, &mut s.rig.sched)
        .unwrap();
    turn.apply(A, "picked_pr", restore(picked_pr(1)));
    assert_eq!(
        turn.held_value(A, "picked_pr").unwrap().json(),
        &picked_pr(1)
    );
    assert_eq!(
        turn.apply(A, "picked_pr", restore(picked_pr(2))),
        Some(combined::core::SelectionOutcome::IgnoredOccupied)
    );
    assert_eq!(
        turn.held_value(A, "picked_pr").unwrap().json(),
        &picked_pr(1)
    );
    let batch = turn.seal();
    let (recovered, _) = s
        .rig
        .sched
        .accept_selection_turn(batch, Millis(s.rig.now))
        .unwrap();
    s.rig.step();
    assert!(
        s.rig.take_runs().is_empty(),
        "acceptance cannot dispatch dependent work"
    );
    assert!(!s.rig.sched.release_selection_turn(
        withdrawn,
        Millis(s.rig.now),
        Scheduler::publication_context(&mut s.rig.bus, s.rig.wall, &mut || Some(
            s.rig.ids.take_id()
        )),
    ));
    assert_eq!(s.result_id(&space, "detail", A), None);
    assert!(s.rig.sched.release_selection_turn(
        recovered,
        Millis(s.rig.now),
        Scheduler::publication_context(&mut s.rig.bus, s.rig.wall, &mut || Some(
            s.rig.ids.take_id()
        )),
    ));
    s.rig.step();
    let current = s.only_run();
    assert_ne!(current.ticket, old.ticket);
    assert_eq!(run_state(&current).0, &pr_state(1));
    s.finish(&old, "[]");
    assert_eq!(
        s.result_id(&space, "detail", A),
        None,
        "a retired reply cannot revive after recovery"
    );
    s.finish(&current, "[]");
    assert!(s.result_id(&space, "detail", A).is_some());
}

#[test]
fn a_selection_turn_that_changes_nothing_a_client_is_shown_marks_no_wire_change() {
    // #332: every accepted turn marked a space with a dependent panel changed, so each pass
    // that re-dirtied the selection pushed the same `panels` again.
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    s.rig.sched.connect_selection(A);
    let space = s.load("/work/quiet", &[("prs", "prs"), ("detail", "primary")]);
    s.offer(&space);
    s.finish_setters();
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(1)))]);
    let run = s.only_run();
    s.finish(&run, "[]");
    assert!(s.result_id(&space, "detail", A).is_some());
    assert_eq!(s.pushes(&space), std::slice::from_ref(&space));

    for _ in 0..3 {
        s.rig.sched.invalidate_selection(&space);
        s.turn(&space, vec![]);
        assert!(
            s.pushes(&space).is_empty(),
            "a turn that changed nothing a client is shown pushed panels"
        );
    }

    // A real change still pushes: a new pick marks the drawn result as running again, and the
    // run's result is announced.
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(2)))]);
    assert_eq!(s.pushes(&space), std::slice::from_ref(&space));
    let run = s.only_run();
    s.finish(&run, "[]");
    assert_eq!(s.pushes(&space), std::slice::from_ref(&space));
    s.turn(&space, vec![]);
    assert!(s.pushes(&space).is_empty());
}

#[test]
fn an_interval_reader_failing_the_same_way_again_marks_no_wire_change() {
    // #332: each interval retry of a dependent reader marked its space when the run was
    // admitted and again when it failed, though the client is shown neither.
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    s.rig.sched.connect_selection(A);
    let space = s.load("/work/failing", &[("prs", "prs"), ("detail", "primary")]);
    s.offer(&space);
    s.finish_setters();
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(1)))]);
    s.pushes(&space);
    let run = s.only_run();
    s.fail(&run, "the source is down");
    assert_eq!(
        s.pushes(&space),
        std::slice::from_ref(&space),
        "the first failure is announced"
    );

    let shown = |s: &SelectionRig| {
        let announced = &s
            .rig
            .sched
            .client_announcements(&space, A, Millis(s.rig.now))["detail"];
        (announced.error.clone(), announced.failed_generation)
    };
    let (error, mut generation) = shown(&s);
    assert!(generation.is_some(), "a failure names its run (#425)");
    for _ in 0..3 {
        let at = s.rig.now + 10_000;
        s.rig.tick(at);
        let run = s.only_run();
        assert!(
            s.pushes(&space).is_empty(),
            "an admitted retry is not shown"
        );
        s.fail(&run, "the source is down");
        // The same failure on a later run is announced once more: only its run's generation
        // changes, and a Retry binds to the failed run shown (#425). The admitted retry
        // above is still not a change (#332).
        assert_eq!(
            s.pushes(&space),
            std::slice::from_ref(&space),
            "the same failure on a later run re-announces its generation"
        );
        let (again, later) = shown(&s);
        assert_eq!(again, error, "the failure shown is unchanged");
        assert!(later > generation, "the later failed run is named");
        generation = later;
    }

    let at = s.rig.now + 10_000;
    s.rig.tick(at);
    let run = s.only_run();
    s.fail(&run, "the source is still down");
    assert_eq!(
        s.pushes(&space),
        std::slice::from_ref(&space),
        "a different failure is announced"
    );
    let at = s.rig.now + 10_000;
    s.rig.tick(at);
    let run = s.only_run();
    s.finish(&run, "[]");
    assert_eq!(
        s.pushes(&space),
        std::slice::from_ref(&space),
        "a result is announced"
    );
}

#[test]
fn due_idle_attached_selection_stale_cache_ignores_automatic_refresh() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    assert!(s.rig.sched.connect_selection(A));
    assert!(s.rig.sched.connect_selection(B));
    let space = s.load("/work/attached", &[("prs", "prs"), ("detail", "primary")]);
    s.finish_setters();
    s.turn(&space, vec![(B, "picked_pr", restore(picked_pr(1)))]);
    let producer = s.only_run();
    s.finish(&producer, "[]");
    let cached = s.result_id(&space, "detail", B).unwrap();

    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(1)))]);
    let attempt = s.only_run();
    assert_eq!(s.result_id(&space, "detail", A), Some(cached));
    s.fail(&attempt, "the source is down");
    s.turn(&space, vec![(B, "picked_pr", gesture(Value::Null))]);
    s.rig.now += 10_000;
    let now = Millis(s.rig.now);
    let offer = s.view_offer(&space, "detail", A);
    assert_eq!(offer.1, attempt.generation);
    assert_eq!(offer.2, cached);
    let state = s.rig.sched.client_view(&space, "detail", A, now);
    let status = state.status().unwrap();
    assert!(!status.queued && !status.deferred && !status.running);
    let announced = &s.rig.sched.client_announcements(&space, A, now)["detail"];
    let result = announced.result.as_ref().unwrap();
    assert!(result.failed && !result.stale, "the wire mark is failed");
    assert!(s
        .rig
        .sched
        .retained_client_result(&space, "detail", A, cached)
        .is_ok());
    assert_eq!(s.rig.sched.next_deadline(), Some(now));
    assert_eq!(
        s.rig.sched.refresh_from_view(
            &space,
            "detail",
            A,
            (cached, Some(offer.1), Provenance::Automatic),
            Some(offer),
            now,
        ),
        Ok(None),
        "the failed mark must not mask the selection-stale draw fence"
    );
    assert_eq!(s.rig.sched.client_view(&space, "detail", A, now), state);
    assert_eq!(s.rig.sched.next_deadline(), Some(now));
    assert!(s.rig.sched.drain_effects().is_empty());
    s.rig.sched.queue_consistency().unwrap();
}

#[test]
fn view_and_timer_share_one_interval_for_all_viewers_in_either_order() {
    for view_first in [false, true] {
        let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
        for connection in [A, B] {
            assert!(s.rig.sched.connect_selection(connection));
        }
        let space = s.load("/work/shared-interval", &[("issues", "list")]);
        s.finish_issue_loads();
        s.turn(&space, vec![]);
        let due = s.rig.sched.next_deadline().unwrap();
        let head = s.rig.head(&space);
        let starting = generation(&s.rig, &space, "issues");
        s.rig.now = due.0 - 1;
        assert_eq!(
            s.request_view_refresh(&space, "issues", A, Provenance::Automatic),
            Ok(None)
        );
        assert_eq!(s.rig.sched.next_deadline(), Some(due));

        s.rig.now = due.0;
        if view_first {
            assert!(s
                .request_view_refresh(&space, "issues", A, Provenance::Automatic)
                .unwrap()
                .is_some());
        } else {
            s.rig.tick(due.0);
        }
        for connection in [A, B, A, B] {
            assert_eq!(
                s.request_view_refresh(&space, "issues", connection, Provenance::Automatic),
                Ok(None)
            );
        }
        s.rig.tick(due.0);
        let run = s.only_run();
        assert_eq!(run.generation, starting + 1);
        assert!(run.trigger.is_none());
        assert!(s.rig.cancels().is_empty());
        s.finish(&run, "[]");
        let read = s.rig.bus.read(&space, head);
        assert_eq!(read.events.len(), 1);
        assert_eq!(read.events[0].topic, "issue.refreshed");
        assert_eq!(read.events[0].provenance, Provenance::Automatic);
        assert!(read.events[0].cause.is_none());
        assert_eq!(s.rig.sched.next_deadline(), Some(Millis(due.0 + 10_000)));
        assert!(s.rig.take_runs().is_empty());
    }
}

#[test]
fn view_intervals_run_only_the_due_client_with_its_own_input() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    for connection in [A, B] {
        assert!(s.rig.sched.connect_selection(connection));
    }
    let space = s.load(
        "/work/client-interval",
        &[("prs", "prs"), ("detail", "primary")],
    );
    s.finish_setters();
    for (connection, value) in [(A, 1), (B, 2)] {
        s.turn(
            &space,
            vec![(connection, "picked_pr", restore(picked_pr(value)))],
        );
        let initial = s.only_run();
        s.finish(&initial, "[]");
        s.rig.now += 1_000;
    }
    let due_a = s.rig.sched.next_deadline().unwrap();
    s.rig.now = due_a.0;
    let offer_a = s.view_offer(&space, "detail", A);
    let offer_b = s.view_offer(&space, "detail", B);
    assert_eq!(
        s.rig.sched.refresh_from_view(
            &space,
            "detail",
            B,
            (offer_a.2, Some(offer_a.1), Provenance::Automatic),
            Some(offer_b),
            due_a,
        ),
        Ok(None)
    );
    assert!(s
        .request_view_refresh(&space, "detail", A, Provenance::Automatic)
        .unwrap()
        .is_some());
    s.rig.step();
    let first = s.only_run();
    assert_eq!(run_state(&first).0, &pr_state(1));
    assert_eq!(s.view_offer(&space, "detail", B), offer_b);
    assert_eq!(
        s.request_view_refresh(&space, "detail", B, Provenance::Automatic),
        Ok(None)
    );
    let due_b = Millis(due_a.0 + 1_000);
    assert_eq!(s.rig.sched.next_deadline(), Some(due_b));
    s.rig.now = due_b.0;
    assert!(s
        .request_view_refresh(&space, "detail", B, Provenance::Automatic)
        .unwrap()
        .is_some());
    s.rig.step();
    let second = s.only_run();
    assert_eq!(run_state(&second).0, &pr_state(2));
    assert!(s.rig.sched.has_run_ticket(first.ticket));
}

#[test]
fn settled_selection_clear_ignores_the_pre_clear_view_offer() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    assert!(s.rig.sched.connect_selection(A));
    assert!(s.rig.sched.connect_selection(B));
    let space = s.load(
        "/work/cleared-view",
        &[("prs", "prs"), ("detail", "primary")],
    );
    s.finish_setters();
    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(1)))]);
    let first = s.only_run();
    s.finish(&first, "[]");
    let former = s.view_offer(&space, "detail", A);
    s.offer(&space);

    // The clear has settled, but the connection hasn't received the replacement offer yet.
    s.turn(&space, vec![(A, "picked_pr", gesture(Value::Null))]);
    let now = Millis(s.rig.now);
    let empty = s.rig.sched.client_view(&space, "detail", A, now);
    assert!(empty.is_empty());
    assert_ne!(empty.generation(), Some(former.1));
    let announcements = s.rig.sched.client_announcements(&space, A, now);
    assert!(announcements["detail"].result.is_none());
    let deadline = s.rig.sched.next_deadline();
    let head = s.rig.head(&space);
    s.rig.sched.take_wire_changes();
    s.rig.sched.take_page_ends();

    for provenance in [Provenance::Automatic, Provenance::Gesture] {
        assert_eq!(
            s.rig.sched.refresh_from_view(
                &space,
                "detail",
                A,
                (former.2, Some(former.1), provenance),
                Some(former),
                now,
            ),
            Ok(None)
        );
    }
    // An empty client that never had work and a nonmember aren't cleared draws.
    for connection in [B, C] {
        assert_eq!(
            s.rig.sched.refresh_from_view(
                &space,
                "detail",
                connection,
                (former.2, Some(former.1), Provenance::Gesture),
                Some(former),
                now,
            ),
            Err(SelectionRefreshRefusal::Input(SelectionReadRefusal::Gone))
        );
    }
    assert_eq!(s.rig.sched.client_view(&space, "detail", A, now), empty);
    assert_eq!(
        s.rig.sched.client_announcements(&space, A, now),
        announcements
    );
    assert_eq!(s.rig.sched.next_deadline(), deadline);
    assert_eq!(s.rig.head(&space), head);
    assert!(s.rig.sched.take_wire_changes().is_empty());
    assert!(s.rig.sched.take_page_ends().is_empty());
    assert!(s.rig.sched.drain_effects().is_empty());
    assert!(s.rig.take_runs().is_empty());
    s.rig.sched.queue_consistency().unwrap();

    s.rig.sched.invalidate_selection(&space);
    assert_eq!(
        s.rig.sched.refresh_from_view(
            &space,
            "detail",
            A,
            (former.2, Some(former.1), Provenance::Gesture),
            Some(former),
            now,
        ),
        Err(SelectionRefreshRefusal::Input(
            SelectionReadRefusal::NotReady
        ))
    );
}

#[test]
fn unchanged_input_failure_allows_fresh_retained_gesture() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    assert!(s.rig.sched.connect_selection(A));
    let space = s.load(
        "/work/retry-gesture",
        &[("prs", "prs"), ("detail", "primary")],
    );
    s.finish_setters();
    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(1)))]);
    let first = s.only_run();
    s.finish(&first, "[]");
    let former = s.view_offer(&space, "detail", A);
    let retry = s.refresh_client(&space, "detail", A);
    s.fail(&retry, "the source is down");
    let current = s.view_offer(&space, "detail", A);
    assert_eq!(current.2, former.2);
    assert_eq!(current.1, retry.generation);
    assert_ne!(current.1, former.1);
    let now = Millis(s.rig.now);
    for offer in [former, current] {
        assert_eq!(
            s.rig.sched.refresh_from_view(
                &space,
                "detail",
                A,
                (former.2, Some(former.1), Provenance::Gesture),
                Some(offer),
                now,
            ),
            Ok(None),
        );
    }
    assert!(s.rig.sched.drain_effects().is_empty());
    let admitted = s
        .request_view_refresh(&space, "detail", A, Provenance::Gesture)
        .unwrap()
        .unwrap();
    s.rig.step();
    let fresh = s.only_run();
    assert_eq!(fresh.generation, admitted.generation);
    assert_eq!(run_state(&fresh), run_state(&first));
    s.finish(&fresh, "[]");
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(2)))]);
    let replacement = s.only_run();
    s.fail(&replacement, "the source is still down");
    assert!(
        s.result_id(&space, "detail", A).is_some(),
        "the old draw is still visible"
    );
    assert_eq!(
        s.request_view_refresh(&space, "detail", A, Provenance::Gesture),
        Ok(None)
    );
    assert!(s.rig.sched.drain_effects().is_empty());
}

#[test]
fn view_refresh_rejects_a_draw_reoffered_after_a_shared_revision_change() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    assert!(s.rig.sched.connect_selection(A));
    let space = s.load("/work/shared-seal", &[("manual", "plain")]);
    s.finish_issue_loads();
    s.turn(&space, vec![]);
    let former = s.view_offer(&space, "manual", A);
    s.read_file(
        &space,
        "manual",
        r#"{"version":1,"title":"Other","plugin":"focus@1/plain"}"#,
    );
    s.rig.sched.set_panels(
        &space,
        s.panels.plugin_panels(&space),
        Millis(s.rig.now),
        s.rig.wall,
    );
    s.turn(&space, vec![]);
    let updated = s.only_run();
    s.fail(&updated, "the source is down");
    let current = s.view_offer(&space, "manual", A);
    assert_ne!(current.0, former.0);
    assert_eq!(current.1, updated.generation);
    assert_eq!(current.2, former.2);
    assert_eq!(
        s.request_view_refresh(&space, "manual", A, Provenance::Gesture),
        Ok(None)
    );
    assert!(s.rig.sched.drain_effects().is_empty());
    assert!(s.rig.take_runs().is_empty());
    let plugin = install_focus(&s.rig.trust, LOADER);
    s.rig.trust.break_plugin(&plugin, "files changed");
    s.rig.sync_trust();
    s.turn(&space, vec![]);
    assert!(matches!(
        s.rig.sched.refresh_from_view(
            &space,
            "manual",
            A,
            (current.2, None, Provenance::Gesture),
            Some(current),
            Millis(s.rig.now),
        ),
        Err(SelectionRefreshRefusal::Evaluation(
            RefreshRefusal::PluginUnavailable(_)
        ))
    ));
}

#[test]
fn view_refresh_ignores_the_former_offer_after_approval_of_a_new_manifest() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    assert!(s.rig.sched.connect_selection(A));
    let space = s.load("/work/new-manifest", &[("issues", "list")]);
    s.finish_issue_loads();
    s.turn(&space, vec![]);
    let former = s.view_offer(&space, "issues", A);
    let prior_hash = s.rig.status(&space, "issues").trust.unwrap().manifest_hash;

    install_focus(
        &s.rig.trust,
        "export default function load() { return []; }",
    );
    s.rig.sync_trust();
    s.turn(&space, vec![]);
    let now = Millis(s.rig.now);
    assert_eq!(
        s.rig.sched.refresh_from_view(
            &space,
            "issues",
            A,
            (former.2, None, Provenance::Gesture),
            Some(former),
            now,
        ),
        Err(SelectionRefreshRefusal::Evaluation(
            RefreshRefusal::Untrusted
        ))
    );
    s.rig.approve_all();
    s.turn(&space, vec![]);
    let replacement = s.only_run();
    let approved = s.rig.status(&space, "issues").trust.unwrap();
    assert!(approved.approved);
    assert_ne!(prior_hash, approved.manifest_hash);
    assert_eq!(replacement.manifest_hash, approved.manifest_hash);
    s.finish(&replacement, "[]");
    let current = s.view_offer(&space, "issues", A);
    assert_eq!(former.0, current.0, "the panel file was not edited");
    assert_ne!(former.2, current.2);

    let due = s.rig.sched.next_deadline().unwrap();
    s.rig.now = due.0;
    let status = s.rig.status(&space, "issues");
    let head = s.rig.head(&space);
    s.rig.sched.take_wire_changes();
    for provenance in [Provenance::Gesture, Provenance::Automatic] {
        assert_eq!(
            s.rig.sched.refresh_from_view(
                &space,
                "issues",
                A,
                (former.2, None, provenance),
                Some(former),
                due,
            ),
            Ok(None)
        );
    }
    assert_eq!(s.rig.status(&space, "issues"), status);
    assert_eq!(s.view_offer(&space, "issues", A), current);
    assert_eq!(s.rig.sched.next_deadline(), Some(due));
    assert_eq!(s.rig.head(&space), head);
    assert!(s.rig.sched.take_wire_changes().is_empty());
    assert!(s.rig.sched.drain_effects().is_empty());
    assert!(s.rig.take_runs().is_empty());
    s.rig.sched.queue_consistency().unwrap();

    let admitted = s
        .request_view_refresh(&space, "issues", A, Provenance::Gesture)
        .unwrap()
        .unwrap();
    s.rig.step();
    let refresh = s.only_run();
    assert_eq!(refresh.generation, admitted.generation);
    assert_eq!(refresh.manifest_hash, approved.manifest_hash);
}

#[test]
fn automatic_view_refresh_requires_ready_interval_policy() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    assert!(s.rig.sched.connect_selection(A));
    let space = s.load(
        "/work/view-policy",
        &[("interval", "list"), ("manual", "plain")],
    );
    s.finish_issue_loads();
    s.turn(&space, vec![]);
    let due = s.rig.sched.next_deadline().unwrap();
    let base = s.view_offer(&space, "interval", A);

    s.rig.use_only(&[]);
    s.rig.now = due.0;
    assert_eq!(
        s.request_view_refresh(&space, "interval", A, Provenance::Automatic),
        Ok(None)
    );
    assert_eq!(s.rig.sched.next_deadline(), None);
    s.rig.use_only(&[&space]);
    assert_eq!(s.rig.sched.next_deadline(), Some(due));
    s.rig.sched.space_file_changed(&space, SpaceFile::Settings);
    s.rig.step();
    assert_eq!(
        s.request_view_refresh(&space, "interval", A, Provenance::Automatic),
        Err(SelectionRefreshRefusal::Input(
            SelectionReadRefusal::NotReady
        ))
    );
    assert_eq!(
        s.rig.sched.next_deadline(),
        Some(due),
        "the legacy shared timer is not fenced by dirty input"
    );
    assert!(s.rig.sched.drain_effects().is_empty());
    s.rig.now = due.0 - 1;
    s.rig.settings_file(&space, None);
    s.turn(&space, vec![]);
    assert_eq!(s.view_offer(&space, "interval", A), base);
    s.rig.now = due.0;
    let manual = s.rig.status(&space, "manual");
    let offer = s.view_offer(&space, "manual", A);
    let head = s.rig.head(&space);
    s.rig.sched.take_wire_changes();
    assert_eq!(
        s.request_view_refresh(&space, "manual", A, Provenance::Automatic),
        Ok(None)
    );
    assert_eq!(s.rig.status(&space, "manual"), manual);
    assert_eq!(s.view_offer(&space, "manual", A), offer);
    assert_eq!(s.rig.sched.next_deadline(), Some(due));
    assert_eq!(s.rig.head(&space), head);
    assert!(s.rig.sched.take_wire_changes().is_empty());
    assert!(s.rig.sched.drain_effects().is_empty());
    assert!(s.rig.take_runs().is_empty());
    s.rig.sched.queue_consistency().unwrap();
    let gesture = s
        .request_view_refresh(&space, "manual", A, Provenance::Gesture)
        .unwrap()
        .unwrap();
    s.rig.step();
    let run = s.only_run();
    assert_eq!(
        (run.panel.as_str(), run.generation),
        ("manual", gesture.generation)
    );
}

#[test]
fn automatic_view_refresh_does_not_replace_an_interval_targets_waiting_gesture() {
    for queue_max in [1, 2] {
        let mut s = SelectionRig::new(limits(1, 1, queue_max), DependentCacheLimits::default());
        assert!(s.rig.sched.connect_selection(A));
        let space = s.load(
            "/work/held",
            &[("interval", "list"), ("hold", "plain"), ("other", "plain")],
        );
        s.finish_issue_loads();
        s.turn(&space, vec![]);
        s.rig.now = s.rig.sched.next_deadline().unwrap().0;
        s.rig.refresh(&space, "hold").unwrap();
        let held = s.only_run();
        let gesture = s
            .request_view_refresh(&space, "interval", A, Provenance::Gesture)
            .unwrap()
            .unwrap();
        let other_generation = s.rig.refresh(&space, "other").unwrap();
        let waiting = s.rig.status(&space, "interval").run.unwrap();
        assert_eq!(
            (waiting.queued, waiting.deferred),
            (queue_max == 2, queue_max == 1)
        );

        assert_eq!(
            s.request_view_refresh(&space, "interval", A, Provenance::Automatic),
            Ok(None)
        );
        assert_eq!(s.rig.status(&space, "interval").run.unwrap(), waiting);
        assert!(s.rig.sched.drain_effects().is_empty());
        s.rig.sched.queue_consistency().unwrap();

        // Explicit work keeps its order in an inactive space; a relabelled run would wait.
        s.rig.use_only(&[]);
        assert!(s.rig.cancels().is_empty());
        s.finish(&held, "[]");
        let dispatched = s.only_run();
        assert_eq!(
            (dispatched.panel.as_str(), dispatched.generation),
            ("interval", gesture.generation)
        );
        assert!(dispatched.trigger.is_none());
        s.finish(&dispatched, "[]");
        let following = s.only_run();
        assert_eq!(
            (following.panel.as_str(), following.generation),
            ("other", other_generation)
        );
    }
}

#[test]
fn a_view_gesture_merging_with_a_deferred_jump_keeps_its_queue_stamp() {
    let mut s = SelectionRig::new(limits(1, 1, 1), DependentCacheLimits::default());
    assert!(s.rig.sched.connect_selection(A));
    let space = s.load(
        "/work/stamp",
        &[("interval", "list"), ("hold", "plain"), ("other", "plain")],
    );
    s.finish_issue_loads();
    s.turn(&space, vec![]);
    s.rig.refresh(&space, "hold").unwrap();
    s.rig.step();
    let held = s.only_run();
    let jump = s
        .request_view_refresh(&space, "interval", A, Provenance::Gesture)
        .unwrap()
        .unwrap();
    s.rig.refresh(&space, "other").unwrap();
    assert!(s.rig.status(&space, "interval").run.unwrap().deferred);
    s.rig.sched.seed_run_counters(0, u64::MAX, 0, 0);
    let merged = s
        .request_view_refresh(&space, "interval", A, Provenance::Gesture)
        .unwrap()
        .unwrap();
    assert!(merged.generation > jump.generation);
    s.finish(&held, "[]");
    let dispatched = s.only_run();
    assert_eq!(
        (dispatched.panel.as_str(), dispatched.generation),
        ("interval", merged.generation)
    );
    assert!(dispatched.trigger.is_none());
}

#[test]
fn direct_automatic_on_event_refresh_is_not_counted_as_an_event() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    assert!(s.rig.sched.connect_selection(A));
    let space = s.load("/work/event-view", &[("listener", "listen")]);
    s.finish_issue_loads();
    s.turn(&space, vec![]);
    let starting = generation(&s.rig, &space, "listener");
    assert_eq!(
        s.request_view_refresh(&space, "listener", A, Provenance::Automatic),
        Ok(None)
    );
    assert_eq!(generation(&s.rig, &space, "listener"), starting);
    s.rig.finished(&space);
    s.rig.pull();
    let first = s.only_run();
    assert_eq!(first.trigger.as_ref().unwrap().coalesced, 0);
    s.rig.finished(&space);
    s.rig.pull();
    assert_eq!(dropped(&s.rig, &space, "listener"), 1);
    assert_eq!(
        s.request_view_refresh(&space, "listener", A, Provenance::Automatic),
        Ok(None)
    );
    assert_eq!(generation(&s.rig, &space, "listener"), first.generation);
    assert_eq!(dropped(&s.rig, &space, "listener"), 1);
    assert!(s.rig.sched.drain_effects().is_empty());
    s.finish(&first, "[]");
    s.rig.finished(&space);
    s.rig.pull();
    assert_eq!(s.only_run().trigger.unwrap().coalesced, 1);
}

#[test]
fn direct_automatic_refresh_leaves_the_events_projection_alone() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    assert!(s.rig.sched.connect_selection(A));
    let space = s.load("/work/events-view", &[]);
    s.listing(&space, &[("events", EntryKind::Directory)]);
    s.read_file(
        &space,
        "events",
        r#"{"version":1,"plugin":"combine@1/events","params":{"topics":"terminal.*"}}"#,
    );
    s.rig.sched.set_panels(
        &space,
        s.panels.plugin_panels(&space),
        Millis(s.rig.now),
        s.rig.wall,
    );
    s.turn(&space, vec![]);
    let [first]: [ProjectOrder; 1] = s.rig.take_projects().try_into().unwrap();
    s.rig.project(&first);
    assert!(s
        .rig
        .sched
        .last_good(&space, "events")
        .unwrap()
        .effective_input
        .is_none());
    assert_eq!(
        s.request_view_refresh(&space, "events", A, Provenance::Automatic),
        Ok(None)
    );
    assert_eq!(generation(&s.rig, &space, "events"), first.generation);
    assert_eq!(dropped(&s.rig, &space, "events"), 0);
    assert!(s.rig.sched.drain_effects().is_empty());
    s.rig.finished(&space);
    s.rig.pull();
    let [matching]: [ProjectOrder; 1] = s.rig.take_projects().try_into().unwrap();
    assert_eq!(matching.trigger, s.rig.head(&space));
}

#[test]
fn view_refresh_counter_exhaustion_refuses_before_admission() {
    for counter in ["generation", "queue stamp", "ticket"] {
        let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
        assert!(s.rig.sched.connect_selection(A));
        let space = s.load("/work/view-exhaustion", &[("issues", "list")]);
        s.finish_issue_loads();
        s.turn(&space, vec![]);
        let due = s.rig.sched.next_deadline().unwrap();
        s.rig.now = due.0;
        let status = s.rig.status(&space, "issues");
        let offer = s.view_offer(&space, "issues", A);
        s.rig.sched.take_wire_changes();
        match counter {
            "generation" => s.rig.sched.seed_selection_counters(&space, 0, u64::MAX),
            "queue stamp" => s.rig.sched.seed_run_counters(0, u64::MAX, 0, 0),
            _ => s.rig.sched.seed_run_counters(u64::MAX, 0, 0, 0),
        }
        for provenance in [Provenance::Automatic, Provenance::Gesture] {
            assert_eq!(
                s.request_view_refresh(&space, "issues", A, provenance),
                Err(SelectionRefreshRefusal::Exhausted),
                "{counter}, {provenance:?}"
            );
            assert_eq!(s.rig.status(&space, "issues"), status);
            assert_eq!(s.view_offer(&space, "issues", A), offer);
            assert_eq!(s.rig.sched.next_deadline(), Some(due));
            assert!(s.rig.sched.drain_effects().is_empty());
            assert!(s.rig.sched.take_wire_changes().is_empty());
            s.rig.sched.queue_consistency().unwrap();
        }
    }
}

#[test]
fn a_view_passing_unannounced_during_a_turn_is_not_a_change_when_it_returns() {
    // What the dependent panels showed while the turn was open was never marked for a push,
    // so the release that restores the announced view pushes nothing.
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    s.rig.sched.connect_selection(A);
    let space = s.load("/work/passing", &[("prs", "prs"), ("detail", "primary")]);
    s.offer(&space);
    s.finish_setters();
    s.turn(&space, vec![]);
    assert!(
        s.rig
            .sched
            .client_announcements(&space, A, Millis(s.rig.now))["detail"]
            .selection_empty
    );
    assert!(s.pushes(&space).contains(&space));

    s.rig.sched.invalidate_selection(&space);
    assert!(matches!(
        s.rig
            .sched
            .client_view(&space, "detail", A, Millis(s.rig.now)),
        combined::core::ClientView::NotReady
    ));
    assert!(s.pushes(&space).is_empty());
    s.turn(&space, vec![]);
    assert!(
        s.pushes(&space).is_empty(),
        "the release restored the announced view"
    );
}

#[test]
fn a_view_offered_during_a_turn_is_replaced_once_the_turn_ends() {
    // #332 review: a push the server sent for another reason during a turn showed no result; the
    // release that brings the result back pushes it again.
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    s.rig.sched.connect_selection(A);
    let space = s.load("/work/offered", &[("prs", "prs"), ("detail", "primary")]);
    s.offer(&space);
    s.finish_setters();
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(1)))]);
    let run = s.only_run();
    s.finish(&run, "[]");
    assert!(s.pushes(&space).contains(&space));

    s.rig.sched.invalidate_selection(&space);
    s.offer(&space);
    assert!(s
        .rig
        .sched
        .client_announcements(&space, A, Millis(s.rig.now))["detail"]
        .result
        .is_none());
    assert!(s.pushes(&space).is_empty());
    s.turn(&space, vec![]);
    assert_eq!(
        s.pushes(&space),
        std::slice::from_ref(&space),
        "the result offered before the turn is offered again"
    );
    assert!(s.pushes(&space).is_empty());
}

#[test]
fn closing_a_spaces_selection_announces_the_dependent_results_it_removes() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    s.rig.sched.connect_selection(A);
    let space = s.load("/work/closing", &[("prs", "prs"), ("detail", "primary")]);
    s.offer(&space);
    s.finish_setters();
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(1)))]);
    let run = s.only_run();
    s.finish(&run, "[]");
    assert!(s
        .rig
        .sched
        .client_announcements(&space, A, Millis(s.rig.now))["detail"]
        .result
        .is_some());
    s.pushes(&space);

    s.rig.sched.close_selection(&space);
    assert!(s
        .rig
        .sched
        .client_announcements(&space, A, Millis(s.rig.now))["detail"]
        .result
        .is_none());
    assert_eq!(s.pushes(&space), std::slice::from_ref(&space));
    assert!(s.pushes(&space).is_empty());
}

#[test]
fn s2_background_independent() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("list", "list"), ("listener", "listen")]);
    let runs = s.rig.take_runs();
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|run| run.s2.selection.is_none()));
    let list = runs.iter().find(|run| run.panel == "list").unwrap();
    let listener = runs.iter().find(|run| run.panel == "listener").unwrap();
    s.finish(list, "[]");
    s.finish(listener, "[]");
    assert!(s.rig.take_runs().is_empty());
    assert!(s.rig.sched.last_good_id(&space, "list").is_some());
    assert_eq!(
        s.rig.sched.next_deadline(),
        Some(Millis(s.rig.now + 10_000))
    );
    s.rig.sched.set_active(&Default::default());
    s.rig.finished(&space);
    s.rig.tick(20_000);
    s.rig.pull();
    assert!(s.rig.take_runs().is_empty());
    assert_eq!(s.rig.sched.next_deadline(), None);
    s.rig.refresh(&space, "listener").unwrap();
    let manual = s.only_run();
    assert!(
        manual.trigger.is_none(),
        "inactive spaces still allow manual requests"
    );
    s.finish(&manual, "[]");
    s.rig.sched.set_active(&[space.clone()].into());
    s.rig.pull();
    s.rig.tick(20_000);
    let runs = s.rig.take_runs();
    assert_eq!(runs.len(), 2);
    assert!(runs
        .iter()
        .any(|run| run.panel == "list" && run.trigger.is_none()));
    assert!(runs.iter().any(|run| run.panel == "listener"
        && run
            .trigger
            .as_ref()
            .is_some_and(|trigger| trigger.topic == "terminal.finished")));
}

#[test]
fn s2_background_connected() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    assert!(s.rig.sched.connect_selection(A));
    assert!(s.rig.sched.connect_selection(B));
    let space = s.rig.open("/work/a");
    s.turn(&space, vec![]);
    assert_eq!(
        format!(
            "{:?}",
            s.rig
                .sched
                .client_view(&space, "detail", A, Millis(s.rig.now))
        ),
        "NotReady"
    );
    s.load(
        "/work/a",
        &[
            ("selector", "prs"),
            ("issue-selector", "issues"),
            ("detail", "primary"),
            ("both", "both"),
            ("issue-only", "issue-only"),
        ],
    );
    s.finish_setters();
    s.turn(&space, vec![]);
    let empty = s
        .rig
        .sched
        .client_view(&space, "detail", A, Millis(s.rig.now));
    assert!(empty.is_empty());
    assert_eq!(empty.generation(), None);
    assert_eq!(s.rig.sched.next_deadline(), None);
    s.turn(
        &space,
        vec![
            (A, "picked_pr", gesture(picked_pr(123))),
            (B, "picked_issue", gesture(json!({"id":456}))),
        ],
    );
    let mut runs = s.rig.take_runs();
    assert_eq!(runs.len(), 3); // Both followers for B, plus one for A; the space permit cap holds the fourth.
    let first = runs.remove(0);
    s.finish(&first, "[]");
    runs.push(s.only_run());
    runs.push(first);
    assert_eq!(runs.iter().filter(|run| run.panel == "both").count(), 2);
    assert_eq!(
        runs.iter()
            .filter(|run| run.panel == "detail")
            .map(run_state)
            .collect::<Vec<_>>(),
        [(&pr_state(123), Some("picked_pr"))]
    );
    let issue = runs.iter().find(|run| run.panel == "issue-only").unwrap();
    assert_eq!(
        run_state(issue),
        (
            &BTreeMap::from([("picked_issue".to_owned(), json!({"id":456}))]),
            Some("picked_issue")
        )
    );
    assert!(s.rig.sched.panel_generation(&space, "detail").is_none());
    let default = s.rig.status(&space, "detail").run.unwrap();
    assert_eq!(default.generation, 0);
    assert!(!default.queued && !default.deferred && !default.running);
    assert!(default.last.is_none() && default.last_good.is_none());
}

#[test]
fn s2_background_disconnected() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    assert!(s.rig.sched.connect_selection(B));
    s.turn(
        &space,
        vec![
            (A, "picked_pr", restore(picked_pr(123))),
            (B, "picked_pr", restore(picked_pr(456))),
        ],
    );
    let runs = s.rig.take_runs();
    s.finish(&runs[0], "[ ]");
    s.finish(&runs[1], "[]");
    let old_id = s.result_id(&space, "detail", A).unwrap();
    let sibling = s.result_id(&space, "detail", B).unwrap();
    let late = s.refresh_client(&space, "detail", A);
    s.selections.disconnect_scheduling(&mut s.rig.sched, A);
    assert!(!s.rig.sched.connect_selection(A));
    assert!(s
        .rig
        .sched
        .current_client_result(&space, "detail", A, old_id)
        .is_err());
    s.turn(&space, vec![]);
    assert!(s.rig.cancels().contains(&late.ticket));
    s.finish(&late, "[]");
    assert_eq!(s.rig.bus.ring_len(&space), 2);
    assert_eq!(s.result_id(&space, "detail", B), Some(sibling));
    let still_running = s.refresh_client(&space, "detail", B);
    s.finish(&still_running, "[]");
    assert!(s.rig.sched.connect_selection(C));
    s.turn(&space, vec![]);
    assert!(s.rig.take_runs().is_empty());
    assert_eq!(s.result_id(&space, "detail", C), None);
    s.turn(&space, vec![(C, "picked_pr", restore(picked_pr(123)))]);
    let fresh = s.only_run();
    assert!(fresh.generation > late.generation);
    assert_eq!(run_state(&fresh), (&pr_state(123), None));
    assert_eq!(s.result_id(&space, "detail", C), Some(old_id));
    let view = s
        .rig
        .sched
        .client_view(&space, "detail", C, Millis(s.rig.now));
    assert_eq!(view.generation(), Some(fresh.generation));
    assert_eq!(
        view.status().unwrap().last_good.as_ref().unwrap().mark,
        LastGoodMark::Stale
    );
    assert!(view.status().unwrap().last.is_none());
    assert_eq!(
        s.rig.bus.ring_len(&space),
        3,
        "reusing a retained result is not a publication"
    );
    s.finish(&fresh, "[]");
    assert_ne!(s.result_id(&space, "detail", C), Some(old_id));
    assert_eq!(s.rig.bus.ring_len(&space), 4);
    let other = ConnectionId(4);
    assert!(s.rig.sched.connect_selection(other));
    s.turn(&space, vec![(other, "picked_pr", restore(picked_pr(77)))]);
    assert_eq!(s.result_id(&space, "detail", other), None);
    assert_eq!(run_state(&s.only_run()), (&pr_state(77), None));
}

#[test]
fn s2_background_agent_explicit() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    let now = Millis(s.rig.now);
    assert!(matches!(
        s.rig.refresh(&space, "detail"),
        Err(RefreshRefusal::FollowedInputRequired)
    ));
    assert!(s
        .rig
        .sched
        .refresh_explicit(&space, "detail", pr_state(1), None, now)
        .is_err());
    s.turn(&space, vec![]);
    for state in [
        BTreeMap::new(),
        BTreeMap::from([("picked_pr".to_owned(), Value::Null)]),
        BTreeMap::from([("picked_pr".to_owned(), json!(1))]),
        BTreeMap::from([("picked_pr".to_owned(), json!({"id":"a".repeat(4096)}))]),
        BTreeMap::from([("picked_issue".to_owned(), json!({"id":1}))]),
    ] {
        assert!(s
            .rig
            .sched
            .refresh_explicit(&space, "detail", state, None, now)
            .is_err());
    }
    assert!(s
        .rig
        .sched
        .refresh_explicit(
            &space,
            "detail",
            pr_state(1),
            Some("picked_issue".to_owned()),
            now
        )
        .is_err());
    let run = s.refresh_explicit(&space, 1, pr_last());
    assert_eq!(run_state(&run), (&pr_state(1), Some("picked_pr")));
    assert_eq!(
        format!(
            "{:?}",
            s.rig
                .sched
                .refresh_explicit(&space, "detail", pr_state(2), None, now)
                .unwrap_err()
        ),
        "Busy"
    );
    s.finish(&run, "[]");
    let run = s.refresh_explicit(&space, 2, None);
    assert_eq!(run_state(&run), (&pr_state(2), None));
    s.finish(&run, "[]");
    assert_eq!(s.rig.sched.next_deadline(), None);
    s.rig.tick(100_000);
    assert!(s.rig.take_runs().is_empty());
}

#[test]
fn s2_explicit_status_uses_matching_input_across_audiences() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(123)))]);
    let client = s.only_run();
    let check = |s: &SelectionRig, generation, outcome| {
        let status = s
            .rig
            .sched
            .explicit_status(&space, "detail", pr_state(123), None)
            .unwrap();
        let (actual, last) = status.attempt().unwrap();
        assert_eq!(actual, generation);
        assert_eq!(last.map(|last| last.outcome), outcome);
        status
    };
    check(&s, client.generation, None);
    assert_eq!(
        s.rig
            .sched
            .explicit_status(&space, "detail", pr_state(999), None)
            .unwrap(),
        combined::core::ExplicitStatus::NoMatch
    );
    s.finish(&client, "[ ]");
    check(&s, client.generation, Some(RunOutcome::Ok));
    assert!(s.rig.take_runs().is_empty());
    assert!(
        matches!(
            s.rig.refresh(&space, "detail"),
            Err(RefreshRefusal::FollowedInputRequired)
        ),
        "an input-less agent refresh must not borrow the client's selection"
    );
    assert!(s.rig.take_runs().is_empty());
    check(&s, client.generation, Some(RunOutcome::Ok));
    let client_id = s.result_id(&space, "detail", A).unwrap();
    assert!(s
        .rig
        .sched
        .explicit_result(&space, "detail", pr_state(123), None, client_id)
        .is_ok());
    let explicit = s.refresh_explicit(&space, 123, None);
    check(&s, explicit.generation, None);
    let before = s.rig.bus.head(&space).unwrap();
    let partial_pr = pull_request_record("789");
    s.finish(
        &explicit,
        &json!({
            "type": "combine/pull_request@1", "records": [partial_pr],
            "as_of": "1970-01-01T00:00:02.6+00:00",
            "errors": [{"source":"example","code":"source_failed","message":"unavailable"}]
        })
        .to_string(),
    );
    check(&s, explicit.generation, Some(RunOutcome::Partial));
    assert_eq!(s.result_id(&space, "detail", A), Some(client_id));
    assert!(s
        .rig
        .sched
        .retained_client_result(&space, "detail", A, client_id + 1)
        .is_ok());
    let cursor = s.rig.bus.head(&space).unwrap();
    assert_eq!(cursor.seq, before.seq + 1);
    let event = s.rig.bus.event(&space, cursor.seq).unwrap();
    assert_eq!(event.topic, "pull_request.refreshed");
    assert_eq!(event.v, 1);
    assert_eq!(event.source, EventSource::Daemon);
    assert_eq!(event.provenance, Provenance::Automatic);
    assert_eq!(event.cause, None);
    assert_eq!(
        serde_json::from_str::<Value>(&event.payload).unwrap(),
        json!({
            "panel": "detail", "count": 1, "as_of": "1970-01-01T00:00:02.600+00:00",
            "refs": [partial_pr["ref"]], "truncated": false
        })
    );
    let client = s.refresh_client(&space, "detail", A);
    s.finish(&client, "not JSON");
    let failed = check(&s, client.generation, Some(RunOutcome::Failed));
    let last = failed.attempt().unwrap().1.unwrap();
    assert_eq!(last.code.as_deref(), Some("invalid_output"));
    assert_eq!(last.message.as_deref(), Some("the result isn't valid JSON"));
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(456)))]);
    check(&s, explicit.generation, Some(RunOutcome::Partial));

    // Leaving a panel's live audience discards its attempt, but not its retained outcome.
    let other = s.load("/work/b", &[("selector", "prs"), ("detail", "primary")]);
    // The earlier client run is already pulled out of the effect list.
    let mut outstanding = s.rig.take_runs();
    outstanding.retain(|run| {
        if run.space == other {
            s.finish(run, "[]");
            false
        } else {
            true
        }
    });
    s.turn(&other, vec![(A, "picked_pr", restore(picked_pr(42)))]);
    let run = s.only_run();
    s.finish(&run, "[]");
    let retained = s.result_id(&other, "detail", A).unwrap();
    s.selections.disconnect_scheduling(&mut s.rig.sched, A);
    s.turn(&other, vec![]);
    assert_eq!(
        s.rig
            .sched
            .explicit_status(&other, "detail", pr_state(42), None)
            .unwrap()
            .retained(),
        Some((retained, RunOutcome::Ok))
    );

    assert!(s.rig.sched.connect_selection(B));
    s.turn(&space, vec![(B, "picked_pr", restore(picked_pr(123)))]);
    assert_eq!(
        s.result_id(&space, "detail", B),
        Some(client_id + 1),
        "newest matching result came from explicit work"
    );
}

#[test]
fn selected_status_distinguishes_empty_unavailable_unready_and_exhausted() {
    use combined::core::{SelectionContext, SelectionRefreshRefusal, StatusSelector};
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    let now = Millis(s.rig.now);
    assert!(matches!(
        s.rig
            .sched
            .selected_status(&space, "detail", StatusSelector::Connection(A), now),
        Err(combined::core::PanelApiError::SelectionLoading)
    ));
    s.turn(&space, vec![]);
    let empty = s
        .rig
        .sched
        .selected_status(&space, "detail", StatusSelector::Connection(A), now)
        .unwrap()
        .unwrap();
    let run = empty.run.unwrap();
    assert!(!run.queued && !run.deferred && !run.running);
    assert!(run.last.is_none() && run.last_good.is_none() && run.stream.is_none());
    assert_eq!(run.dropped, 0);
    let input = SelectionContext {
        state: pr_state(123),
        last: None,
    };
    let absent = s
        .rig
        .sched
        .selected_status(&space, "detail", StatusSelector::Input(input.clone()), now)
        .unwrap()
        .unwrap();
    assert_eq!(absent.run.as_ref().unwrap().generation, 0);
    assert!(absent.run.unwrap().last_good.is_none());
    assert!(
        s.rig.take_runs().is_empty(),
        "selected reads must never admit work"
    );
    s.rig.sched.seed_selection_counters(&space, 0, u64::MAX);
    assert_eq!(
        s.rig
            .sched
            .refresh_explicit(&space, "detail", input.state, input.last, now),
        Err(SelectionRefreshRefusal::Exhausted)
    );
    assert!(s.rig.take_runs().is_empty());
    s.rig.sched.seed_selection_counters(&space, 0, 10);
    // Omitted by a complete listing: out of selection, its record kept until it is read.
    s.listing(&space, &[("selector", EntryKind::Directory)]);
    s.turn(&space, vec![]);
    let unavailable = s
        .rig
        .sched
        .selected_status(&space, "detail", StatusSelector::Connection(A), now)
        .unwrap()
        .unwrap();
    let run = unavailable.run.unwrap();
    assert_eq!(run.generation, 0);
    assert!(!run.queued && !run.deferred && !run.running);
    assert!(run.last.is_none() && run.last_good.is_none());
    assert!(matches!(
        s.rig
            .sched
            .selected_status(&space, "detail", StatusSelector::Connection(B), now),
        Err(combined::core::PanelApiError::InvalidPluginField {
            field: "connection",
            ..
        })
    ));
}

#[test]
fn explicit_status_reports_only_its_queued_or_deferred_attempt() {
    use combined::core::{SelectionContext, StatusSelector};
    let mut s = SelectionRig::new(limits(1, 1, 1), DependentCacheLimits::default());
    let space = s.load(
        "/work/a",
        &[
            ("selector", "prs"),
            ("first", "primary"),
            ("second", "primary"),
            ("shared", "plain"),
        ],
    );
    for run in s.rig.take_runs() {
        s.finish(&run, "[]");
    }
    for run in s.rig.take_runs() {
        s.finish(&run, "[]");
    }
    s.turn(&space, vec![]);
    s.rig.refresh(&space, "shared").unwrap();
    let shared = s.only_run();
    let now = Millis(s.rig.now);
    let mut generations = BTreeMap::new();
    for panel in ["first", "second"] {
        let refreshed = s
            .rig
            .sched
            .refresh_explicit(&space, panel, pr_state(123), None, now)
            .unwrap();
        generations.insert(panel, refreshed.generation);
    }
    for (panel, queued, deferred) in [("first", false, true), ("second", true, false)] {
        let status = s
            .rig
            .sched
            .selected_status(
                &space,
                panel,
                StatusSelector::Input(SelectionContext {
                    state: pr_state(123),
                    last: None,
                }),
                now,
            )
            .unwrap()
            .unwrap();
        let run = status.run.unwrap();
        assert_eq!(run.generation, generations[panel]);
        assert_eq!(
            (run.queued, run.deferred, run.running),
            (queued, deferred, false)
        );
        assert_eq!(
            run.policy,
            combined::model::RefreshPolicy::Interval { secs: 10 }
        );
        assert!(run.last.is_none() && run.last_good.is_none() && run.stream.is_none());
        assert_eq!(run.dropped, 0);
        assert_eq!(
            s.rig
                .sched
                .statuses(&space, now)
                .iter()
                .find(|status| status.panel == panel)
                .unwrap()
                .run
                .as_ref()
                .unwrap()
                .generation,
            0
        );
    }
    assert!(s.rig.take_runs().is_empty());
    s.finish(&shared, "[]");
    let first = s.only_run();
    assert_eq!(first.panel, "first");
    s.finish(&first, "[]");
    let second = s.only_run();
    assert_eq!(second.panel, "second");
}

#[test]
fn explicit_status_matches_the_admitted_revision_manifest_kind_and_resolved_params() {
    for change in ["revision", "manifest", "kind", "params"] {
        let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
        let mut manifest: Value = serde_json::from_str(SELECTION_PLUGIN).unwrap();
        manifest["panels"]["prs"]["kind"] = json!("draw@1/set-pr");
        manifest["panels"]["primary"]["kind"] = json!("draw@1/detail");
        manifest["panels"]["primary"]["params"] = json!({
            "type":"object","additionalProperties":false,
            "properties":{"limit":{"type":"integer","default":20}}
        });
        let manifest = manifest.to_string();
        install_focus_manifest(&s.rig.trust, &manifest, LOADER, DETAIL);
        install_changed_fills(&mut s, SET_PR, DETAIL);
        let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
        s.finish_setters();
        assert!(s.rig.sched.connect_selection(A));
        s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(123)))]);
        let original = s.only_run();
        let original_revision = s.rig.status(&space, "detail").revision;
        assert_eq!(original.params, r#"{"limit":20}"#);
        assert_eq!(run_state(&original), (&pr_state(123), None));
        assert!(original.trigger.is_none());
        s.finish(&original, "[]");
        let old_id = s.result_id(&space, "detail", A).unwrap();
        assert!(s
            .rig
            .sched
            .explicit_result(&space, "detail", pr_state(123), None, old_id)
            .is_ok());
        match change {
            "revision" => s.read_file(
                &space,
                "detail",
                r#"{"version":1,"plugin":"focus@1/primary","title":"Retitled"}"#,
            ),
            "params" => s.read_file(
                &space,
                "detail",
                r#"{"version":1,"plugin":"focus@1/primary","params":{"limit":21}}"#,
            ),
            "manifest" => {
                install_focus_manifest(
                    &s.rig.trust,
                    &manifest,
                    "export default function load() { return []; }",
                    DETAIL,
                );
                s.rig.sync_trust();
            }
            "kind" => install_changed_fills(
                &mut s,
                SET_PR,
                &DETAIL.replace("Detail", "New presentation"),
            ),
            _ => unreachable!(),
        }
        s.rig.sched.set_panels(
            &space,
            s.panels.plugin_panels(&space),
            Millis(s.rig.now),
            s.rig.wall,
        );
        s.rig.approve_all();
        s.turn(&space, vec![]);
        let mut current = None;
        for run in s.rig.take_runs() {
            if run.panel == "detail" {
                assert!(
                    current.replace(run).is_none(),
                    "{change}: duplicate detail admission"
                );
            } else {
                s.finish(&run, "[]");
            }
        }
        let current = current.expect("the changed full input must be admitted");
        let current_revision = s.rig.status(&space, "detail").revision;
        assert_eq!(run_state(&current), run_state(&original));
        match change {
            "revision" => {
                assert!(current_revision > original_revision);
                assert_eq!(current.manifest_hash, original.manifest_hash);
                assert_eq!(current.params, original.params);
                assert_eq!(
                    current.kind.as_ref().unwrap().kind_hash(),
                    original.kind.as_ref().unwrap().kind_hash()
                );
            }
            "manifest" => {
                assert_eq!(current_revision, original_revision);
                assert_ne!(current.manifest_hash, original.manifest_hash);
                assert_eq!(current.params, original.params);
                assert_eq!(
                    current.kind.as_ref().unwrap().kind_hash(),
                    original.kind.as_ref().unwrap().kind_hash()
                );
            }
            "kind" => {
                assert_eq!(current_revision, original_revision);
                assert_eq!(current.manifest_hash, original.manifest_hash);
                assert_eq!(current.params, original.params);
                assert_ne!(
                    current.kind.as_ref().unwrap().kind_hash(),
                    original.kind.as_ref().unwrap().kind_hash()
                );
            }
            "params" => {
                assert_eq!(current.params, r#"{"limit":21}"#);
                assert_ne!(current.manifest_hash, original.manifest_hash);
            }
            _ => unreachable!(),
        }
        assert!(
            s.rig
                .sched
                .explicit_result(&space, "detail", pr_state(123), None, old_id)
                .is_err(),
            "{change}: old input was reused"
        );
        let status = s
            .rig
            .sched
            .explicit_status(&space, "detail", pr_state(123), None)
            .unwrap();
        let combined::core::ExplicitStatus::Attempt { status, .. } = status else {
            panic!("{change}: the new attempt must be selected");
        };
        assert_eq!(status.generation, current.generation);
        assert!(
            status.last.is_none() && status.last_good.is_none(),
            "{change}: borrowed old metadata"
        );
        s.finish(&current, "[]");
        let published = s
            .rig
            .sched
            .explicit_status(&space, "detail", pr_state(123), None)
            .unwrap();
        let combined::core::ExplicitStatus::Attempt { status, .. } = published else {
            panic!("{change}: the completed attempt must be selected");
        };
        let good = status.last_good.unwrap();
        assert_ne!(good.result_id, old_id);
        assert_eq!(good.generation, current.generation);
    }
}

#[test]
fn s2_late_pr_cannot_replace_current_client_result() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(123)))]);
    let old = s.only_run();
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(456)))]);
    let current = s.only_run();
    assert!(current.generation > old.generation);
    assert_eq!(run_state(&old), (&pr_state(123), Some("picked_pr")));
    assert_eq!(run_state(&current), (&pr_state(456), Some("picked_pr")));
    assert!(s.rig.cancels().contains(&old.ticket));
    let pr456 = json!([pull_request_record("456")]).to_string();
    s.finish(&current, &pr456);
    let view = s
        .rig
        .sched
        .client_view(&space, "detail", A, Millis(s.rig.now));
    let id = view.result_id().unwrap();
    let head = s.rig.bus.head(&space);
    let deadline = s.rig.sched.next_deadline();
    s.finish(&old, &json!([pull_request_record("123")]).to_string());
    s.finish(&current, "[]");
    s.rig.busy(&old);
    assert_eq!(
        s.rig
            .sched
            .current_client_result(&space, "detail", A, id)
            .unwrap()
            .text
            .as_ref(),
        pr456
    );
    assert_eq!(
        s.rig
            .sched
            .client_view(&space, "detail", A, Millis(s.rig.now)),
        view
    );
    assert_eq!(s.rig.sched.next_deadline(), deadline);
    assert_eq!(s.rig.bus.head(&space), head);
    assert_eq!(
        s.rig
            .sched
            .explicit_status(&space, "detail", pr_state(123), pr_last())
            .unwrap(),
        combined::core::ExplicitStatus::NoMatch
    );
    assert!(s.rig.take_runs().is_empty());
}

#[test]
fn d2_retired_linear_success_cannot_replace_current_jira_selection() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let plugins = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
    for provider in ["github", "jira", "linear"] {
        let files: Vec<_> = std::fs::read_dir(plugins.join(provider))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                matches!(
                    path.extension().and_then(|ext| ext.to_str()),
                    Some("json" | "js")
                )
            })
            .map(|path| {
                (
                    path.file_name().unwrap().to_str().unwrap().to_owned(),
                    std::fs::read_to_string(path).unwrap(),
                )
            })
            .collect();
        let borrowed: Vec<_> = files
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_str()))
            .collect();
        s.rig.trust.install(Scope::Host, &borrowed);
    }
    s.rig.sync_trust();
    let space = s.rig.open("/work/d2");
    s.panels.add_space(&space, Millis(s.rig.now));
    s.listing(
        &space,
        &["selector", "github", "jira", "linear"].map(|id| (id, EntryKind::Directory)),
    );
    for (id, reference, params) in [
        ("selector", "github@2/issues", json!({})),
        ("github", "github@2/issue-detail", json!({})),
        (
            "jira",
            "jira@2/issue-detail",
            json!({"site":"acme.atlassian.net","project":"PROJ"}),
        ),
        (
            "linear",
            "linear@1/issue-detail",
            json!({"workspace":"acme","team":"ENG"}),
        ),
    ] {
        s.read_file(
            &space,
            id,
            &json!({"version":1,"plugin":reference,"params":params}).to_string(),
        );
    }
    s.rig.sched.set_panels(
        &space,
        s.panels.plugin_panels(&space),
        Millis(s.rig.now),
        s.rig.wall,
    );
    s.rig.approve_all();
    s.panels.take_effects();
    let setter = s.only_run();
    assert_eq!(setter.panel, "selector");
    s.finish(&setter, EMPTY_ISSUES);
    assert!(s.rig.sched.connect_selection(A));

    let fixtures: Value = serde_json::from_str(include_str!("fixtures/d2-pr-jira.json")).unwrap();
    let jira = &fixtures["jira_detail"];
    let empty = fixtures["jira_empty"].to_string();
    let jira_ref = &jira["records"][0]["issue"]["ref"];
    let linear_ref =
        json!({"backend":"linear","site":"linear.app","scope":"acme/ENG","id":"ENG-1"});
    let linear_body = "The earlier Linear detail must not become current.";
    let linear = json!({"type":"combine/issue_detail@1","records":[{
        "issue":issue_record(linear_ref.clone()),"body_markdown":linear_body,"comments":[]
    }]});

    s.turn(
        &space,
        vec![(A, "selected_issue", gesture(linear_ref.clone()))],
    );
    let mut d2_earlier = BTreeMap::new();
    let mut d2_held = None;
    for order in s.rig.take_runs() {
        assert_eq!(order.space, space);
        assert_eq!(
            run_state(&order),
            (
                &BTreeMap::from([("selected_issue".to_owned(), linear_ref.clone())]),
                Some("selected_issue"),
            )
        );
        assert!(d2_earlier
            .insert(order.panel.clone(), order.generation)
            .is_none());
        if order.panel == "linear" {
            d2_held = Some(order);
        } else {
            s.finish(&order, &empty);
        }
    }
    assert_eq!(d2_earlier.len(), 3);
    let old = d2_held.expect("the earlier Linear detail was dispatched");
    assert!(s.rig.sched.has_run_ticket(old.ticket));
    assert_eq!(s.result_id(&space, "linear", A), None);

    let run = LoaderRun {
        output: LoaderOutput::Returned(linear.to_string()),
        trace: Trace::default(),
        finished_ms: s.rig.wall,
        stream: None,
    };
    let ScheduledPreparation::Admitted(d2_checked) = old.s2.validation.prepare(s.registry, &run)
    else {
        panic!("the retired Linear reply must be a validated nonempty success");
    };
    assert_eq!(d2_checked.shape(), ResultShape::EnvelopeRecords);

    s.turn(
        &space,
        vec![(A, "selected_issue", gesture(jira_ref.clone()))],
    );
    assert_eq!(s.rig.cancels(), vec![old.ticket]);
    assert!(
        s.rig.sched.has_run_ticket(old.ticket),
        "cancellation is not a terminal reply"
    );
    let mut d2_later = BTreeMap::new();
    let mut orders = s.rig.take_runs();
    while !orders.is_empty() {
        for order in orders {
            assert_eq!(order.space, space);
            assert_ne!(order.ticket, old.ticket);
            assert_eq!(
                run_state(&order),
                (
                    &BTreeMap::from([("selected_issue".to_owned(), jira_ref.clone())]),
                    Some("selected_issue"),
                )
            );
            assert!(order.generation > d2_earlier[&order.panel]);
            assert!(d2_later
                .insert(order.panel.clone(), order.generation)
                .is_none());
            if order.panel == "jira" {
                s.finish(&order, &jira.to_string());
            } else {
                s.finish(&order, &empty);
            }
        }
        orders = s.rig.take_runs();
    }
    assert_eq!(d2_later.len(), 3);
    assert_eq!(s.pushes(&space), vec![space.clone()]);
    let d2_public_draws = |s: &SelectionRig| {
        let shown = s
            .rig
            .sched
            .client_announcements(&space, A, Millis(s.rig.now));
        ["github", "jira", "linear"].map(|panel| {
            let announced = &shown[panel];
            assert_eq!(announced.state, PanelState::Validated);
            assert_eq!(announced.error, None);
            assert!(!announced.selection_empty);
            let offer = announced.result.as_ref().unwrap();
            assert!(
                offer.fresh_publication && !offer.stale && !offer.failed,
                "{offer:?}"
            );
            assert_eq!(offer.errors, 0);
            assert_eq!(offer.generation, d2_later[panel]);
            assert_eq!(offer.target_generation, Some(offer.generation));
            assert_eq!(s.result_id(&space, panel, A), Some(offer.result_id));
            let payload = s
                .rig
                .sched
                .current_client_result(&space, panel, A, offer.result_id)
                .unwrap();
            let payload = serde_json::from_str::<Value>(&payload.text).unwrap();
            if panel == "jira" {
                assert_eq!(offer.records, 1);
                assert_eq!(&payload, jira);
            } else {
                assert_eq!(offer.records, 0);
                assert_eq!(payload, fixtures["jira_empty"]);
            }
            (offer.clone(), payload)
        })
    };
    let current = d2_public_draws(&s);
    let [github_id, jira_id, linear_id] = current.each_ref().map(|(offer, _)| offer.result_id);
    assert!(github_id != jira_id && github_id != linear_id && jira_id != linear_id);
    assert!(
        s.rig.sched.has_run_ticket(old.ticket),
        "the obsolete success still has a live slot to retire"
    );

    let ids = s.rig.ids.0;
    let head = s.rig.bus.head(&space);
    s.rig.apply_completion(&old, d2_checked.seal());
    assert!(
        !s.rig.sched.has_run_ticket(old.ticket),
        "the actual scheduler consumed the reply"
    );
    assert_eq!(
        d2_public_draws(&s),
        current,
        "the retired success must not change the public draws"
    );
    assert_eq!(
        s.rig.ids.0, ids,
        "the retired success must not allocate a result ID"
    );
    assert_eq!(s.rig.bus.head(&space), head);
    assert!(
        s.pushes(&space).is_empty(),
        "no public update from the retired ticket"
    );
    assert!(s.rig.take_runs().is_empty());
}

#[test]
fn s2_two_followed_keys_and_last() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load(
        "/work/a",
        &[
            ("prs", "prs"),
            ("issues", "issues"),
            ("other", "other"),
            ("detail", "both"),
        ],
    );
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    let issue = json!({"id":"7", "weight":1.0});
    s.turn(&space, vec![(A, "picked_issue", restore(issue.clone()))]);
    let initial = s.only_run();
    assert_eq!(run_state(&initial).1, None, "restore cannot rank a key");
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(123)))]);
    let both = s.only_run();
    assert_eq!(run_state(&both).0.len(), 2);
    assert_eq!(run_state(&both).1, Some("picked_pr"));
    s.turn(&space, vec![(A, "picked_issue", gesture(issue.clone()))]);
    let last_only = s.only_run();
    assert_eq!(run_state(&last_only).0, run_state(&both).0);
    assert_eq!(run_state(&last_only).1, Some("picked_issue"));
    s.finish(&initial, "[]");
    s.finish(&both, "[]");
    s.finish(&last_only, "[]");
    s.turn(
        &space,
        vec![
            (A, "other", gesture(json!({"id":"unused"}))),
            (
                A,
                "picked_issue",
                gesture(serde_json::from_str(r#"{"weight":1e0,"id":"7"}"#).unwrap()),
            ),
        ],
    );
    assert!(
        s.rig.take_runs().is_empty(),
        "only canonical followed values and last matter"
    );
    let issue_update = json!({"id":"8", "weight":1.0});
    s.turn(
        &space,
        vec![(A, "picked_issue", gesture(issue_update.clone()))],
    );
    let changed_issue = s.only_run();
    let mut expected = pr_state(123);
    expected.insert("picked_issue".to_owned(), issue_update.clone());
    assert_eq!(run_state(&changed_issue), (&expected, Some("picked_issue")));
    s.finish(&changed_issue, "[]");
    // In the same turn, reaffirm the issue so that only the PR changes in the sealed snapshot.
    s.turn(
        &space,
        vec![
            (A, "picked_pr", gesture(picked_pr(456))),
            (A, "picked_issue", gesture(issue_update)),
        ],
    );
    let changed_pr = s.only_run();
    assert!(changed_pr.generation > changed_issue.generation);
    s.turn(&space, vec![(A, "picked_issue", gesture(Value::Null))]);
    let partial_clear = s.only_run();
    assert_eq!(
        run_state(&partial_clear),
        (&pr_state(456), Some("picked_pr"))
    );
    expected.insert("picked_pr".to_owned(), picked_pr(456));
    assert_eq!(run_state(&changed_pr), (&expected, Some("picked_issue")));
    assert_eq!(
        run_state(&both).0["picked_issue"],
        issue,
        "old orders own their input"
    );
}

/// The subject of what `id` is told the result of `panel` is.
fn subject_of(s: &SelectionRig, space: &SpaceId, panel: &str, id: ConnectionId) -> Option<Subject> {
    let announced = s
        .rig
        .sched
        .client_announcements(space, id, Millis(s.rig.now));
    announced[panel].result.as_ref().unwrap().subject.clone()
}

#[test]
fn a_result_names_the_selection_it_was_loaded_for() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load(
        "/work/a",
        &[("prs", "prs"), ("plain", "plain"), ("detail", "primary")],
    );
    for run in s.rig.take_runs() {
        s.finish(&run, "[]");
    }
    for run in s.rig.take_runs() {
        s.finish(&run, "[]");
    }
    assert!(s.rig.sched.connect_selection(A));
    let pick = |s: &mut SelectionRig, id: &str| {
        s.turn(&space, vec![(A, "picked_pr", gesture(record_ref(id)))]);
        for run in s.rig.take_runs() {
            s.finish(&run, "[]");
        }
        subject_of(s, &space, "detail", A).unwrap()
    };
    let first = pick(&mut s, "12");
    let second = pick(&mut s, "13");
    let again = pick(&mut s, "12");
    assert_eq!(first.label, "demo/example#12");
    assert_eq!(first.id.len(), 16);
    assert!(first.id.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_ne!(first.id, second.id);
    assert_eq!(first, again);
    assert_eq!(subject_of(&s, &space, "plain", A), None);

    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(123)))]);
    let run = s.only_run();
    s.finish(&run, "[]");
    let unnamed = subject_of(&s, &space, "detail", A).unwrap();
    assert_eq!(unnamed.label, "");
    assert_ne!(unnamed.id, first.id);
}

#[test]
fn a_private_result_names_its_selection() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("prs", "prs"), ("detail", "primary")]);
    s.finish_setters();
    for id in [A, B] {
        assert!(s.rig.sched.connect_selection(id));
    }
    s.turn(
        &space,
        vec![
            (A, "picked_pr", gesture(record_ref("12"))),
            (B, "picked_pr", gesture(record_ref("13"))),
        ],
    );
    for run in s.rig.take_runs() {
        s.finish(&run, "[]");
    }
    for run in s.rig.take_runs() {
        s.finish(&run, "[]");
    }
    let labels = [A, B].map(|id| subject_of(&s, &space, "detail", id).unwrap().label);
    assert_eq!(labels, ["demo/example#12", "demo/example#13"]);
}

#[test]
fn s2_clear_withdraws_without_replacement() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    for clear in [
        Some(gesture(Value::Null)),
        Some(SelectionOperation::Cleared {
            expected: NonNullSelectionValue::from_json(picked_pr(123)).unwrap(),
        }),
        None,
    ] {
        s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(123)))]);
        let baseline = s.only_run();
        s.finish(&baseline, "[]");
        let previous = s.result_id(&space, "detail", A).unwrap();
        let late = s.refresh_client(&space, "detail", A);
        let head = s.rig.bus.head(&space);
        let automatic = clear.is_none();
        let ops = if let Some(op) = clear {
            vec![(A, "picked_pr", op)]
        } else {
            // The authoritative listing loses the setter. The follower's file and scheduler
            // revision are unchanged; the S1 reduction still clears its held value.
            s.listing(&space, &[("detail", EntryKind::Directory)]);
            Vec::new()
        };
        let reports = s.turn(&space, ops);
        assert_eq!(reports.len(), usize::from(automatic));
        if let Some(report) = reports.first() {
            assert_eq!(report.connection, A);
            assert_eq!(report.key, "picked_pr");
        }
        let view = s
            .rig
            .sched
            .client_view(&space, "detail", A, Millis(s.rig.now));
        assert!(view.generation().unwrap() > late.generation);
        assert!(view.status().is_none());
        assert_eq!(view.result_id(), None);
        assert!(s
            .rig
            .sched
            .current_client_result(&space, "detail", A, previous)
            .is_err());
        assert!(s
            .rig
            .sched
            .retained_client_result(&space, "detail", A, previous)
            .is_err());
        assert!(s.rig.cancels().contains(&late.ticket));
        s.finish(&late, "[]");
        assert!(s.rig.take_runs().is_empty());
        assert_eq!(s.rig.bus.head(&space), head);
        assert_eq!(s.rig.sched.next_deadline(), None);
    }
}

#[test]
fn s2_clear_fences_even_if_the_same_turn_restores_the_same_input() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(123)))]);
    let stale = s.only_run();
    s.rig.sched.invalidate_selection(&space);
    s.finish(&stale, "[ ]");
    s.turn(
        &space,
        vec![
            (A, "picked_pr", gesture(Value::Null)),
            (A, "picked_pr", restore(picked_pr(123))),
        ],
    );
    let fresh = s.only_run();
    assert_eq!(run_state(&fresh), run_state(&stale));
    assert!(fresh.generation > stale.generation);
    assert_eq!(s.rig.bus.head(&space), None);
    assert_eq!(s.result_id(&space, "detail", A), None);
    s.finish(&fresh, "[]");
    assert_eq!(s.rig.bus.ring_len(&space), 1);
}

#[test]
fn s2_shared_budget_charges_definitions_and_keeps_oldest_out_order() {
    let mut settings = spec();
    settings.limits.results_max_bytes = 2 + 64 + SET_PR.len() + shared_base_input_len(101, true);
    let mut s = SelectionRig::new(settings, DependentCacheLimits::default());
    let space = s.load("/work/a", &[("a", "prs"), ("b", "prs")]);
    let runs = s.rig.take_runs();
    assert_eq!(runs.len(), 2);
    s.finish(&runs[0], "[]");
    let first = s.rig.sched.last_good(&space, &runs[0].panel).unwrap();
    assert_eq!(first.bytes, 2);
    assert_eq!(
        first.effective_input.as_ref().unwrap().len(),
        shared_base_input_len(101, true)
    );
    assert_eq!(first.kind.as_ref().unwrap().definition.as_str(), SET_PR);
    s.finish(&runs[1], "[ ]");
    assert!(s.rig.sched.last_good(&space, &runs[1].panel).is_none());
    assert!(s.rig.sched.last_good(&space, &runs[0].panel).is_some());
    s.rig
        .sched
        .refresh(&space, &runs[1].panel, Millis(s.rig.now))
        .unwrap();
    s.rig.step();
    let replacement = s.only_run();
    s.finish(&replacement, "[]");
    assert!(s.rig.sched.last_good(&space, &runs[0].panel).is_none());
    assert_eq!(
        s.rig
            .sched
            .last_good(&space, &replacement.panel)
            .unwrap()
            .result_id,
        2
    );
}

fn install_changed_fills(s: &mut SelectionRig, prs: &str, detail: &str) {
    s.rig.trust.install(
        Scope::Host,
        &[
            (
                "plugin.json",
                r#"{"version":1,"name":"draw","release":"1.0.0","kinds":["set-pr","detail"]}"#,
            ),
            ("kinds/set-pr.json", prs),
            ("kinds/detail.json", detail),
        ],
    );
    s.rig.sync_trust();
}

fn external_fill_rig(cache: DependentCacheLimits) -> SelectionRig {
    let mut s = SelectionRig::new(spec(), cache);
    // Keep the filling plugin (and its approval) fixed while the declaring plugin changes.
    let manifest = SELECTION_PLUGIN
        .replace("focus@1/set-pr", "draw@1/set-pr")
        .replace("focus@1/detail", "draw@1/detail");
    install_focus_manifest(&s.rig.trust, &manifest, LOADER, DETAIL);
    install_changed_fills(&mut s, SET_PR, DETAIL);
    s
}

#[test]
fn s2_shared_completion_cannot_publish_an_overtaken_definition() {
    let mut s = external_fill_rig(DependentCacheLimits::default());
    let space = s.load("/work/a", &[("prs", "prs")]);
    let first = s.only_run();
    s.finish(&first, "[]");
    let kept = s.rig.sched.last_good(&space, "prs").unwrap().clone();

    let intermediate = SET_PR.replace("PRs", "Intermediate PRs");
    install_changed_fills(&mut s, &intermediate, DETAIL);
    let late = s.only_run();
    let newest = SET_PR.replace("PRs", "Newest PRs");
    install_changed_fills(&mut s, &newest, DETAIL);
    let fresh = s.only_run();
    let late_hash = late.kind.as_ref().unwrap().kind_hash();
    let fresh_hash = fresh.kind.as_ref().unwrap().kind_hash();
    assert_ne!(late_hash, fresh_hash);
    s.finish(&late, "[ ]");
    assert_eq!(s.rig.sched.last_good(&space, "prs"), Some(&kept));
    assert!(s.rig.sched.kind_definition(&space, late_hash).is_none());

    s.finish(&fresh, "[]");
    let good = s.rig.sched.last_good(&space, "prs").unwrap();
    assert_eq!(good.result_id, kept.result_id + 1);
    let kind = good.kind.as_ref().unwrap();
    assert_eq!(kind.hash, fresh_hash);
    assert_eq!(kind.definition.as_str(), newest);
    assert_eq!(
        s.rig.sched.kind_definition(&space, fresh_hash),
        Some(&kind.definition)
    );
}

#[test]
fn s2_dependent_completion_cannot_replace_a_result_from_a_newer_definition() {
    let mut s = external_fill_rig(DependentCacheLimits {
        max_entries: 1,
        ..DependentCacheLimits::default()
    });
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(123)))]);
    let first = s.only_run();
    s.finish(&first, "[]");
    let id = s.result_id(&space, "detail", A).unwrap();
    let late = s.refresh_client(&space, "detail", A);

    let newest = DETAIL.replace("Detail", "Newest detail");
    install_changed_fills(&mut s, SET_PR, &newest);
    s.turn(&space, vec![]);
    let fresh = s.only_run();
    assert_ne!(
        late.kind.as_ref().unwrap().kind_hash(),
        fresh.kind.as_ref().unwrap().kind_hash()
    );
    assert_eq!(s.result_id(&space, "detail", A), Some(id));
    s.finish(&fresh, "[]");
    let new_id = s.result_id(&space, "detail", A).unwrap();
    assert!(new_id > id);
    let kept = s
        .rig
        .sched
        .current_client_result(&space, "detail", A, new_id)
        .unwrap()
        .clone();
    let kind = kept.kind.as_ref().unwrap();
    assert_eq!(kind.hash, fresh.kind.as_ref().unwrap().kind_hash());
    assert_eq!(kind.definition.as_str(), newest);

    s.finish(&late, "[ ]");
    assert_eq!(s.result_id(&space, "detail", A), Some(new_id));
    assert_eq!(
        s.rig
            .sched
            .retained_client_result(&space, "detail", A, new_id),
        Ok(&kept)
    );
}

#[test]
fn s2_own_schema_and_definition_are_sealed_with_the_dependent_run() {
    const BUDGET: usize = 3_000;
    let mut s = SelectionRig::new(
        spec(),
        DependentCacheLimits {
            max_bytes: BUDGET,
            max_entries: 256,
        },
    );
    let detail = DETAIL
        .replace("Detail", "Détail")
        .replace(
            r#""combine/pull_request@1""#,
            r#"{"type":"object","required":["x"],"properties":{"x":{"type":"integer"}}}"#,
        )
        .replace(
            r#""view":{}"#,
            &format!(r#""view":{{{}}}"#, " ".repeat(1_500)),
        );
    install_focus_with_detail(&s.rig.trust, LOADER, &format!("\n{detail}\n"));
    s.rig.sync_trust();
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(123)))]);
    let first = s.only_run();
    assert!(
        matches!(first.record_schema(), Some(combined::ports::RecordSchema::Kind { record_type, .. })
        if record_type == "focus/detail@1")
    );
    s.finish(
        &first,
        r#"{"type":"focus/detail@1","records":[{"x":"no"}],"as_of":"1970-01-01T02:00:00Z"}"#,
    );
    let view = s
        .rig
        .sched
        .client_view(&space, "detail", A, Millis(s.rig.now));
    let last = view.status().unwrap().last.as_ref().unwrap();
    assert_eq!(last.code.as_deref(), Some("invalid_output"));
    assert_eq!(
        last.message.as_deref(),
        Some("record 0: the value at the pointer must be an integer")
    );
    assert_eq!(s.result_id(&space, "detail", A), None);

    let good = s.refresh_client(&space, "detail", A);
    let producing = good.kind.as_ref().unwrap();
    let hash = producing.kind_hash().to_owned();
    assert_eq!(hash.len(), 64);
    let selection = good.s2.selection.as_ref().unwrap();
    let canonical = combined::core::canonical_json(&json!({
        "revision": s.rig.status(&space, "detail").revision,
        "manifest": good.manifest_hash,
        "kind": hash,
        "params": {},
        "state": selection.state,
        "last": selection.last,
        "page": null,
    }));
    // The entry pays for the input key and bookkeeping, then the result, raw object and hash.
    let output_bytes = BUDGET
        - (256 + space.0.len() + good.panel.len() + canonical.len() + detail.len() + hash.len());
    let payload = |n| format!(r#"[{{"x":1{}}}]"#, " ".repeat(n - r#"[{"x":1}]"#.len()));
    s.finish(&good, &payload(output_bytes));
    let id = s.result_id(&space, "detail", A).unwrap();
    let kept = s
        .rig
        .sched
        .current_client_result(&space, "detail", A, id)
        .unwrap();
    assert_eq!(kept.kind.as_ref().unwrap().definition.as_str(), detail);
    assert_eq!(kept.kind.as_ref().unwrap().hash, hash);
    assert_eq!(kept.bytes, output_bytes);
    assert_eq!(kept.descriptor.name(), "focus/detail@1");

    let oversized = s.refresh_client(&space, "detail", A);
    s.finish(&oversized, &payload(output_bytes + 1));
    assert_eq!(
        s.result_id(&space, "detail", A),
        Some(id),
        "one byte beyond the inclusive entry charge cannot replace the draw"
    );
    assert!(s
        .rig
        .sched
        .retained_client_result(&space, "detail", A, id)
        .is_ok());

    assert!(s.rig.sched.connect_selection(B));
    s.turn(&space, vec![(B, "picked_pr", restore(picked_pr(123)))]);
    assert_eq!(s.result_id(&space, "detail", B), Some(id));
    let reused = s
        .rig
        .sched
        .current_client_result(&space, "detail", B, id)
        .unwrap();
    assert_eq!(reused.kind.as_ref().unwrap().hash, hash);
    assert_eq!(reused.kind.as_ref().unwrap().definition.as_str(), detail);
}

#[test]
fn s2_dependent_cache_evicts_deterministically() {
    let mut s = SelectionRig::new(
        spec(),
        DependentCacheLimits {
            max_bytes: 2_000,
            max_entries: 2,
        },
    );
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(123)))]);
    let first = s.only_run();
    s.finish(&first, "[]");
    let first_id = s.result_id(&space, "detail", A).unwrap();
    let second = s.refresh_explicit(&space, 123, None);
    s.finish(&second, "[ ]");
    let second_id = first_id + 1;
    for connection in [B, C] {
        assert!(s.rig.sched.connect_selection(connection));
    }
    s.turn(
        &space,
        vec![
            (B, "picked_pr", restore(picked_pr(123))),
            (C, "picked_pr", restore(picked_pr(123))),
        ],
    );
    let hits = s.rig.take_runs();
    assert_eq!(hits.len(), 2);
    assert_eq!(s.result_id(&space, "detail", A), Some(first_id));
    assert_eq!(s.result_id(&space, "detail", B), Some(second_id));
    assert_eq!(s.result_id(&space, "detail", C), Some(second_id));
    assert_eq!(s.rig.bus.ring_len(&space), 2);
    let oversized = s.refresh_client(&space, "detail", A);
    s.finish(&oversized, &format!("[{}]", " ".repeat(2_000)));
    assert_eq!(s.result_id(&space, "detail", A), Some(first_id));
    assert_eq!(s.result_id(&space, "detail", B), Some(second_id));
    assert_eq!(s.rig.bus.ring_len(&space), 2);
    let third = s.refresh_client(&space, "detail", A);
    s.finish(&third, "[]");
    let third_id = s.result_id(&space, "detail", A).unwrap();
    assert_eq!(
        third_id,
        second_id + 1,
        "refused work did not reserve an ID"
    );
    assert!(
        s.rig
            .sched
            .retained_client_result(&space, "detail", B, first_id)
            .is_err(),
        "completion tie evicts the lowest ID first"
    );
    assert_eq!(s.result_id(&space, "detail", B), Some(second_id));
    assert_eq!(s.result_id(&space, "detail", C), Some(second_id));
    let fourth = s.refresh_client(&space, "detail", A);
    s.finish(&fourth, "[]");
    assert_eq!(s.result_id(&space, "detail", B), None);
    assert_eq!(s.result_id(&space, "detail", C), None);
    assert_eq!(s.result_id(&space, "detail", A), Some(third_id + 1));
    assert_eq!(s.rig.bus.ring_len(&space), 4);
    s.finish(&hits[0], "[]");
    assert_eq!(s.result_id(&space, "detail", B), Some(third_id + 2));
    assert_eq!(s.result_id(&space, "detail", C), None);
    assert_eq!(s.rig.bus.ring_len(&space), 5);

    let mut zero = SelectionRig::new(
        spec(),
        DependentCacheLimits {
            max_entries: 0,
            ..DependentCacheLimits::default()
        },
    );
    let space = zero.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    zero.finish_setters();
    zero.turn(&space, vec![]);
    let run = zero.refresh_explicit(&space, 123, None);
    zero.finish_with_epoch(&run, LoaderOutput::Returned("[]".to_owned()), &mut || {
        panic!("unretainable work asked for an epoch")
    });
    let attempt = zero
        .rig
        .sched
        .explicit_status(&space, "detail", pr_state(123), None)
        .unwrap();
    assert_eq!(
        attempt.attempt().unwrap().1.unwrap().code.as_deref(),
        Some("result_unavailable")
    );
    assert_eq!(zero.rig.bus.head(&space), None);
}

#[test]
fn s2_turn_freshness_and_terminal_ownership() {
    let mut s = SelectionRig::new(limits(3, 3, 1), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    for id in [A, B, C] {
        assert!(s.rig.sched.connect_selection(id));
    }
    s.turn(
        &space,
        vec![
            (A, "picked_pr", restore(picked_pr(123))),
            (B, "picked_pr", restore(picked_pr(456))),
            (C, "picked_pr", restore(picked_pr(789))),
        ],
    );
    let replies = s.rig.take_runs();
    assert_eq!(replies.len(), 3);
    let stale = s
        .selections
        .scheduling_turn(&space, &s.panels, &mut s.rig.sched)
        .unwrap()
        .seal();
    s.rig.sched.invalidate_selection(&space);
    s.finish(&replies[0], "[]");
    s.rig.skip(&replies[1]);
    s.rig.busy(&replies[2]);
    s.rig.skip(&replies[0]); // the first reply wins
    s.rig.busy(&replies[1]);
    s.finish(&replies[2], "[]");
    assert_eq!(s.rig.bus.head(&space), None);
    assert!(
        s.rig.cancels().is_empty(),
        "workers that already replied are not cancelled"
    );
    let independent = s.load("/work/b", &[("independent", "list")]);
    assert!(
        s.rig.take_runs().is_empty(),
        "stored terminal replies still hold admission"
    );
    assert_eq!(
        s.rig.sched.next_deadline(),
        None,
        "dirty replies have not armed backoff or interval"
    );
    let next = s
        .selections
        .scheduling_turn(&space, &s.panels, &mut s.rig.sched)
        .unwrap()
        .seal();
    let replied_at = s.rig.now;
    s.rig.now += 400;
    let clock = Millis(s.rig.now);
    let try_turn = |scheduler: &mut Scheduler, batch, bus: &mut EventBus| {
        scheduler.apply_selection_turn(
            batch,
            clock,
            Scheduler::publication_context(bus, 5_000_000, &mut || Some(91)),
        )
    };
    let mut wrong = Scheduler::new_selection_aware(spec(), DependentCacheLimits::default());
    wrong.add_space(&space);
    wrong.seed_selection_counters(&space, next.turn_number(), 0);
    assert!(try_turn(&mut wrong, next.clone(), &mut s.rig.bus).is_none());
    assert!(try_turn(&mut s.rig.sched, stale, &mut s.rig.bus).is_none());
    assert_eq!(
        try_turn(&mut s.rig.sched, next.clone(), &mut s.rig.bus).unwrap(),
        []
    );
    assert!(try_turn(&mut s.rig.sched, next, &mut s.rig.bus).is_none());
    s.rig.step();
    assert_eq!(s.rig.bus.ring_len(&space), 1);
    assert_eq!(
        s.rig.sched.next_deadline(),
        Some(Millis(replied_at + 1_000))
    );
    assert!(s.rig.take_runs().is_empty());
    s.rig.tick(replied_at + 1_000);
    let runs = s.rig.take_runs();
    assert_eq!(runs.len(), 3);
    assert!(runs.iter().any(|run| run.space == independent));
    assert!(runs
        .iter()
        .any(|run| run.generation == replies[1].generation));
    assert!(runs
        .iter()
        .any(|run| run.generation == replies[2].generation));
    for run in &runs {
        s.finish(run, "[]");
    }
    let original = s.result_id(&space, "detail", A).unwrap();
    let old = s.refresh_client(&space, "detail", A);
    let revision = s.rig.status(&space, "detail").revision;
    s.listing(&space, &[("selector", EntryKind::Directory)]);
    s.turn(&space, vec![]);
    assert_eq!(s.result_id(&space, "detail", A), None);
    s.listing(
        &space,
        &[
            ("selector", EntryKind::Directory),
            ("detail", EntryKind::Directory),
        ],
    );
    s.read(&space, "detail", "primary");
    s.turn(&space, vec![]);
    assert_eq!(s.rig.status(&space, "detail").revision, revision);
    let fresh = s.rig.take_runs();
    assert_eq!(
        fresh.len(),
        2,
        "the old admission still holds one space permit"
    );
    assert!(fresh.iter().all(|run| run.generation > old.generation));
    assert_eq!(
        s.result_id(&space, "detail", A),
        Some(original),
        "same input can redraw after a new membership episode"
    );
    let before = s.rig.bus.head(&space);
    s.finish(&old, "[]");
    assert_eq!(s.rig.bus.head(&space), before);
    assert_eq!(s.rig.take_runs().len(), 1);
}

#[test]
fn s2_selection_holds_revision_and_binding_drift() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load(
        "/work/a",
        &[("prs", "prs"), ("issues", "issues"), ("detail", "primary")],
    );
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(123)))]);
    let old = s.only_run();
    let authentic = s.panels.plugin_panels(&space);
    let mut revision_drift = authentic.clone();
    revision_drift
        .iter_mut()
        .find(|panel| panel.id == "detail")
        .unwrap()
        .revision += 1;
    s.rig
        .sched
        .set_panels(&space, revision_drift, Millis(s.rig.now), s.rig.wall);
    s.finish(&old, "[]");
    s.turn(&space, vec![]);
    assert!(s.rig.take_runs().is_empty());
    assert_eq!(s.rig.bus.head(&space), None);
    let mut binding_drift = authentic.clone();
    binding_drift
        .iter_mut()
        .find(|panel| panel.id == "detail")
        .unwrap()
        .file
        .reference = PluginRef::parse("focus@1/both").unwrap();
    s.rig
        .sched
        .set_panels(&space, binding_drift, Millis(s.rig.now), s.rig.wall);
    s.rig.approve_all();
    s.turn(&space, vec![]);
    assert!(s.rig.take_runs().is_empty());
    assert!(s
        .rig
        .sched
        .refresh_explicit(&space, "detail", pr_state(123), None, Millis(s.rig.now))
        .is_err());
    s.rig
        .sched
        .set_panels(&space, authentic, Millis(s.rig.now), s.rig.wall);
    s.turn(&space, vec![]);
    let fresh = s.only_run();
    assert!(fresh.generation > old.generation);
    assert_eq!(run_state(&fresh), run_state(&old));
}

#[test]
fn s2_reader_to_shared_waits_for_agreement() {
    for next_type in ["plain", "listen"] {
        let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
        let space = s.load(
            "/work/a",
            &[
                ("selector", "prs"),
                ("detail", "primary"),
                ("stable", next_type),
            ],
        );
        for run in s.rig.take_runs() {
            s.finish(&run, "[]");
        }
        assert!(s.rig.sched.connect_selection(A));
        s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(123)))]);
        let dependent = s.only_run();
        s.finish(&dependent, "[]");

        let mut candidate = s.panels.plugin_panels(&space);
        candidate
            .iter_mut()
            .find(|panel| panel.id == "detail")
            .unwrap()
            .file
            .reference = PluginRef::parse(&format!("focus@1/{next_type}")).unwrap();
        s.rig
            .sched
            .set_panels(&space, candidate, Millis(s.rig.now), s.rig.wall);
        s.rig.step();
        assert!(
            s.rig.take_runs().is_empty(),
            "the K2 no-reads observation must not dispatch shared work before S1"
        );
        s.turn(&space, vec![]);
        assert!(
            s.rig.take_runs().is_empty(),
            "the current S1 member still follows picked_pr"
        );

        s.rig.sched.invalidate_selection(&space);
        if next_type == "listen" {
            s.rig.finished(&space);
            s.rig.pull();
        } else {
            s.rig.refresh(&space, "stable").unwrap();
        }
        let stable = s.only_run();
        assert_eq!(stable.panel, "stable");
        if next_type == "listen" {
            assert_eq!(stable.trigger.as_ref().unwrap().topic, "terminal.finished");
        }
        s.finish(&stable, "[]");
        assert!(s.rig.take_runs().is_empty());

        let now = Millis(s.rig.now);
        s.panels
            .apply_change(&space, "panels/detail/panel.json", now);
        s.rig.now += PanelTiming::default().debounce_ms;
        s.panels.tick(Millis(s.rig.now), s.rig.wall);
        s.read(&space, "detail", next_type);
        s.rig.sched.set_panels(
            &space,
            s.panels.plugin_panels(&space),
            Millis(s.rig.now),
            s.rig.wall,
        );
        s.rig.step();
        assert!(
            s.rig.take_runs().is_empty(),
            "even an agreeing source needs a sealed turn"
        );
        s.turn(&space, vec![]);
        let shared = s.only_run();
        assert_eq!(shared.panel, "detail");
        assert!(shared.generation > dependent.generation);
        assert!(shared.s2.selection.is_none());
    }
}

fn external_reader() -> (SelectionRig, SpaceId) {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    s.rig.trust.install(
        Scope::Host,
        &[
            ("plugin.json", CATALOG),
            ("l.js", LOADER),
            ("kinds/tag.json", TAG),
        ],
    );
    s.rig.sync_trust();
    let space = s.load(
        "/work/a",
        &[("selector", "prs"), ("detail", "external-detail")],
    );
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    (s, space)
}

fn missing_kind_reader() -> (SelectionRig, SpaceId, HostTrustSnapshot, RunOrder, u64) {
    let (mut s, space) = external_reader();
    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(123)))]);
    let run = s.only_run();
    assert_eq!(run_state(&run), (&pr_state(123), None));
    s.finish(&run, "[]");
    let id = s.result_id(&space, "detail", A).unwrap();
    assert!(s
        .rig
        .sched
        .retained_client_result(&space, "detail", A, id)
        .is_ok());
    let late = s.refresh_client(&space, "detail", A);
    let repair = s.rig.trust.current();
    s.rig.trust.uninstall(&Scope::Host, "catalog");
    s.rig.sync_trust();
    assert!(
        s.turn(&space, vec![]).is_empty(),
        "the still-present PR setter did not lose agreement"
    );
    assert_eq!(
        s.rig.status(&space, "detail").problem.unwrap().code,
        ProblemCode::KindMissing
    );
    let view = s
        .rig
        .sched
        .client_view(&space, "detail", A, Millis(s.rig.now));
    assert_eq!(view.result_id(), Some(id));
    assert_eq!(
        view.status().unwrap().last_good.as_ref().unwrap().mark,
        LastGoodMark::Failed
    );
    assert!(s
        .rig
        .sched
        .current_client_result(&space, "detail", A, id)
        .is_ok());
    (s, space, repair, late, id)
}

#[test]
fn v2_overlay_eviction_withdraws_the_shared_draw_while_its_kind_stays_missing() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let focus = install_focus_manifest(
        &s.rig.trust,
        &SELECTION_PLUGIN.replace(
            r#""plain":{"#,
            r#""fill":{"title":"Fill","kind":"catalog@1/tag","loader":"l.js"},"plain":{"#,
        ),
        LOADER,
        DETAIL,
    );
    s.rig.trust.install(
        Scope::Host,
        &[
            ("plugin.json", CATALOG),
            ("l.js", LOADER),
            ("kinds/tag.json", TAG),
        ],
    );
    let churn = s.rig.trust.install(Scope::Host, &[
        ("plugin.json", r#"{"version":1,"name":"churn","release":"1.0.0","panels":{"log":{
            "title":"Log","produces":"combine/log@1","loader":"l.js","params":{
            "type":"object","additionalProperties":false,"required":["n"],"properties":{"n":{"type":"integer"}}}}}}"#),
        ("l.js", LOADER),
    ]);
    s.rig.sync_trust();
    let space = s.load(
        "/work/missing",
        &[("selector", "prs"), ("detail", "external-detail")],
    );
    let elsewhere = s.rig.open("/work/churn");
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    s.listing(
        &space,
        &[
            ("selector", EntryKind::Directory),
            ("detail", EntryKind::Directory),
            ("fill", EntryKind::Directory),
        ],
    );
    s.read(&space, "fill", "fill");
    s.rig.sched.set_panels(
        &space,
        s.panels.plugin_panels(&space),
        Millis(s.rig.now),
        s.rig.wall,
    );
    let revision = s.rig.status(&space, "fill").revision;
    s.rig.sched.mark_agent_created(
        &space,
        "fill",
        revision,
        &focus,
        Millis(s.rig.now),
        s.rig.wall,
    );
    s.rig.step();
    let shared = s.only_run();
    assert_eq!(shared.panel, "fill");
    assert!(s
        .rig
        .trust
        .current()
        .file
        .approval(&shared.manifest_hash)
        .is_none());
    s.finish(&shared, "[]");
    let id = s.rig.sched.last_good_id(&space, "fill").unwrap();
    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(123)))]);
    let detail = s.only_run();
    s.finish(&detail, "[]");
    let follower = s.result_id(&space, "detail", A).unwrap();
    s.rig.trust.uninstall(&Scope::Host, "catalog");
    s.rig.sync_trust();
    assert!(s.turn(&space, vec![]).is_empty());
    let grey = &s.rig.sched.announcements(&space)["fill"];
    let reason = grey.error.clone().unwrap();
    assert_eq!(reason.0, "kind_missing");
    assert_eq!(grey.result.as_ref().unwrap().result_id, id);
    assert!(s.rig.sched.current_result(&space, "fill", id).is_ok());
    s.rig.sched.take_wire_changes();

    // Each create earns a different, newer, unpersisted approval in another space. Nothing
    // replays the missing panel's inputs between the keep decision and the eviction.
    for n in 1..=APPROVAL_OVERLAY_MAX {
        s.rig.wall += 1;
        s.rig
            .panels(&elsewhere, &[("log", "churn@1/log", &[("n", json!(n))])]);
        let revision = s.rig.status(&elsewhere, "log").revision;
        s.rig.sched.mark_agent_created(
            &elsewhere,
            "log",
            revision,
            &churn,
            Millis(s.rig.now),
            s.rig.wall,
        );
        s.rig.step();
        let run = s.only_run();
        assert_eq!(run.space, elsewhere);
        s.finish(&run, "[]");
        s.rig.other.clear();
        if n == APPROVAL_OVERLAY_MAX - 1 {
            assert!(s.rig.sched.current_result(&space, "fill", id).is_ok());
        }
    }
    let refused = &s.rig.sched.announcements(&space)["fill"];
    assert_eq!(refused.error.as_ref(), Some(&reason));
    assert!(
        refused.result.is_none(),
        "overlay eviction must withdraw the shared announcement"
    );
    assert_eq!(
        s.rig.sched.current_result(&space, "fill", id),
        Err(ResultRefusal::Gone)
    );
    assert!(s.rig.sched.take_wire_changes().contains(&space));
    assert!(matches!(
        s.rig.refresh(&space, "fill"),
        Err(RefreshRefusal::PluginUnavailable(_))
    ));
    assert_eq!(s.result_id(&space, "detail", A), Some(follower));
    assert!(s.turn(&space, vec![]).is_empty());
    let turn = s
        .selections
        .scheduling_turn(&space, &s.panels, &mut s.rig.sched)
        .unwrap();
    assert_eq!(
        turn.held_value(A, "picked_pr").unwrap().json(),
        &picked_pr(123)
    );
    assert!(s.rig.runs.is_empty());
}

fn trust_without_values(file: &TrustFile, keep: impl Fn(&str) -> bool) -> TrustFile {
    let installs = file
        .plugins()
        .iter()
        .fold(TrustFile::empty(), |file, install| {
            file.with_install(install.clone()).unwrap()
        });
    file.manifests()
        .iter()
        .filter(|approval| keep(&approval.hash))
        .fold(installs, |file, approval| {
            file.with_approval(approval.clone())
        })
}

#[test]
fn s2_kind_missing_keeps_a_fallback_only_while_authorized() {
    for removal in [None, Some("owner"), Some("approval")] {
        let (mut s, space, repair, late, id) = missing_kind_reader();
        match removal {
            Some("owner") => {
                let old = s.rig.trust.current();
                let next = install_focus(
                    &s.rig.trust,
                    "export default function load() { return []; }",
                );
                assert!(old.plugins.iter().all(|plugin| plugin.install.hash != next));
            }
            Some("approval") => {
                let snapshot = s.rig.trust.current();
                let old_hash = s
                    .rig
                    .sched
                    .current_client_result(&space, "detail", A, id)
                    .unwrap()
                    .manifest_hash
                    .clone();
                let file = trust_without_values(&snapshot.file, |hash| hash != old_hash);
                assert!(snapshot.file.approval(&old_hash).is_some());
                assert!(file.approval(&old_hash).is_none());
                s.rig.trust.set(file, (*snapshot.plugins).clone());
            }
            _ => {}
        }
        if removal.is_some() {
            s.rig.sync_trust();
            assert!(
                s.turn(&space, vec![]).is_empty(),
                "picked_pr still has its setter and agreed schema"
            );
            assert_eq!(
                s.rig.status(&space, "detail").problem.unwrap().code,
                ProblemCode::KindMissing
            );
            assert_eq!(
                s.result_id(&space, "detail", A),
                None,
                "{removal:?} invalidates the old gray draw"
            );
            assert!(s
                .rig
                .sched
                .current_client_result(&space, "detail", A, id)
                .is_err());
        }
        s.rig
            .trust
            .set((*repair.file).clone(), (*repair.plugins).clone());
        s.rig.sync_trust();
        s.turn(&space, vec![]);
        let detail_runs: Vec<_> = s
            .rig
            .take_runs()
            .into_iter()
            .filter(|run| run.panel == "detail")
            .collect();
        let [fresh]: [RunOrder; 1] = detail_runs.try_into().expect("one repaired detail run");
        assert_eq!(
            run_state(&fresh),
            run_state(&late),
            "repair kept the exact PR input"
        );
        assert_eq!(
            s.result_id(&space, "detail", A),
            removal.is_none().then_some(id)
        );
        assert_eq!(
            s.rig
                .sched
                .retained_client_result(&space, "detail", A, id)
                .is_ok(),
            removal.is_none(),
            "restoring the same identity and approval distinguishes cache purge from a hidden view"
        );
    }
}

#[test]
fn s2_kind_missing_rechecks_value_derived_approval() {
    let (mut s, space) = external_reader();
    s.rig
        .settings_file(&space, Some(&settings_text(json!({"focus.view":"before"}))));
    s.rig.approve_all();
    let before = s.rig.trust.current();
    let file = before.file.with_value(ValueApproval {
        space: space.0.clone(),
        key: "focus.view".to_owned(),
        value: json!("after"),
        at_ms: s.rig.wall,
    });
    s.rig.trust.set(file, (*before.plugins).clone());
    s.rig.sync_trust();
    s.rig
        .settings_file(&space, Some(&settings_text(json!({"focus.view":"after"}))));
    let approved = s.rig.status(&space, "detail").trust.unwrap();
    assert!(approved.approved);
    assert!(
        s.rig
            .trust
            .current()
            .file
            .approval(&approved.manifest_hash)
            .is_none(),
        "the current manifest is approved only through its setting value"
    );
    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(123)))]);
    let run = s.only_run();
    s.finish(&run, "[]");
    let id = s.result_id(&space, "detail", A).unwrap();
    s.rig.trust.uninstall(&Scope::Host, "catalog");
    s.rig.sync_trust();
    s.turn(&space, vec![]);
    assert!(
        s.rig
            .sched
            .current_client_result(&space, "detail", A, id)
            .is_ok(),
        "a valid derived approval is enough to keep the gray fallback"
    );
    let missing = s.rig.trust.current();
    s.rig.trust.set(
        trust_without_values(&missing.file, |_| true),
        (*missing.plugins).clone(),
    );
    s.rig.sync_trust();
    s.turn(&space, vec![]);
    assert_eq!(
        s.rig.status(&space, "detail").problem.unwrap().code,
        ProblemCode::KindMissing
    );
    assert!(s
        .rig
        .sched
        .current_client_result(&space, "detail", A, id)
        .is_err());
}

#[test]
fn s2_last_clear_of_an_authorized_gray_view_is_empty() {
    let (mut s, space, _, late, id) = missing_kind_reader();
    let head = s.rig.bus.head(&space);
    s.turn(&space, vec![(A, "picked_pr", gesture(Value::Null))]);
    let view = s
        .rig
        .sched
        .client_view(&space, "detail", A, Millis(s.rig.now));
    assert!(
        view.is_empty(),
        "a clear ends the authorized gray view even though there is no runnable kind"
    );
    assert!(view.generation().unwrap() > late.generation);
    assert!(s
        .rig
        .sched
        .current_client_result(&space, "detail", A, id)
        .is_err());
    assert!(s.rig.cancels().contains(&late.ticket));
    s.finish(&late, "[]");
    assert!(s.rig.take_runs().is_empty());
    assert_eq!(s.rig.bus.head(&space), head);
}

#[test]
fn s2_mixed_targets_keep_turns_and_deadlines() {
    let mut s = SelectionRig::new(limits(1, 1, 1), DependentCacheLimits::default());
    let a = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    let b = s.load("/work/b", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    assert!(s.rig.sched.connect_selection(B));
    s.turn(
        &a,
        vec![
            (A, "picked_pr", restore(picked_pr(1))),
            (B, "picked_pr", restore(picked_pr(2))),
        ],
    );
    let stale = s.only_run();
    s.turn(
        &b,
        vec![
            (A, "picked_pr", restore(picked_pr(3))),
            (B, "picked_pr", restore(picked_pr(4))),
        ],
    );
    assert!(s.rig.take_runs().is_empty());
    s.rig.sched.invalidate_selection(&a);
    s.rig.busy(&stale);
    assert!(
        s.rig.take_runs().is_empty(),
        "dirty replies retain their permit"
    );
    s.turn(&a, vec![(A, "picked_pr", gesture(Value::Null))]);
    let turn_b = s.only_run();
    assert_eq!(turn_b.space, b, "stale Busy cannot pause the ready space");
    assert_eq!(run_state(&turn_b).0, &pr_state(3));
    s.rig.sched.invalidate_selection(&a);
    s.finish(&turn_b, "[]");
    let second_b = s.only_run();
    assert_eq!(
        second_b.space, b,
        "older held targets cannot mask ready deferred work"
    );
    assert_eq!(run_state(&second_b).0, &pr_state(4));
    s.finish(&second_b, "[]");
    s.turn(&a, vec![]);
    let sibling = s.only_run();
    assert_eq!(sibling.space, a);
    assert_eq!(run_state(&sibling).0, &pr_state(2));
    s.rig.now += 1_000;
    s.finish(&sibling, "[]");
    s.rig.sched.invalidate_selection(&b);
    assert_eq!(
        s.rig.sched.next_deadline(),
        Some(Millis(s.rig.now + 10_000))
    );
    s.rig.tick(s.rig.now + 10_000);
    let run = s.only_run();
    assert_eq!(run.space, a);
    s.finish(&run, "[]");
    s.turn(&b, vec![]);
    let due = s.only_run();
    assert_eq!(due.space, b, "an accepted turn admits overdue work");
    assert_eq!(run_state(&due).0, &pr_state(3));
    s.finish(&due, "[]");
    assert_eq!(run_state(&s.only_run()).0, &pr_state(4));
}

#[test]
fn s2_counter_exhaustion_fences_and_returns_permits() {
    let mut s = SelectionRig::new(one_permit(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(123)))]);
    let first = s.only_run();
    s.finish(&first, "[]");
    let result = s.result_id(&space, "detail", A).unwrap();
    let late = s.refresh_client(&space, "detail", A);
    s.rig.sched.invalidate_selection(&space);
    s.finish(&late, "[]");
    s.rig.sched.seed_selection_counters(&space, 0, u64::MAX);
    s.turn(&space, vec![(A, "picked_pr", gesture(Value::Null))]);
    let cleared = s
        .rig
        .sched
        .client_view(&space, "detail", A, Millis(s.rig.now));
    assert_eq!(cleared.generation(), Some(late.generation));
    assert!(cleared.status().is_none());
    assert!(s
        .rig
        .sched
        .current_client_result(&space, "detail", A, result)
        .is_err());
    assert_eq!(s.rig.bus.ring_len(&space), 1);
    s.rig.skip(&late);
    assert!(s.rig.cancels().is_empty());
    s.rig.sched.seed_selection_counters(&space, u64::MAX, 0);
    assert!(s
        .selections
        .scheduling_turn(&space, &s.panels, &mut s.rig.sched)
        .is_none());
    s.rig.sched.queue_consistency().unwrap();

    let mut s = SelectionRig::new(one_permit(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    s.turn(&space, vec![(A, "picked_pr", restore(picked_pr(1)))]);
    let run = s.only_run();
    s.rig.now = u64::MAX - 500;
    s.finish(&run, "[]");
    assert_eq!(s.rig.sched.next_deadline(), None);
    let manual = s.refresh_client(&space, "detail", A);
    s.rig.busy(&manual);
    assert_eq!(
        s.rig.sched.next_deadline(),
        None,
        "an impossible backoff must not spin"
    );
    assert!(s.rig.take_runs().is_empty());
    let manual = s.refresh_client(&space, "detail", A);
    let before = s.result_id(&space, "detail", A);
    s.rig.sched.seed_run_counters(0, 0, 0, u64::MAX);
    s.finish(&manual, "[]");
    assert_eq!(s.result_id(&space, "detail", A), before);
    assert_eq!(s.rig.bus.ring_len(&space), 1);
    s.rig.sched.seed_run_counters(u64::MAX, 0, 0, 0);
    let _ = s
        .rig
        .sched
        .refresh_for_connection(&space, "detail", A, Millis(s.rig.now));
    s.rig.step();
    assert!(s.rig.take_runs().is_empty());
    s.rig.sched.seed_run_counters(0, u64::MAX, 0, 0);
    assert!(s
        .rig
        .sched
        .refresh_for_connection(&space, "detail", A, Millis(s.rig.now))
        .is_err());
}

#[test]
fn s2_refused_input_switch_at_generation_exhaustion_withdraws_draw() {
    assert_refused_input_switch("generation", |scheduler, space| {
        scheduler.seed_selection_counters(space, 0, u64::MAX);
    });
}

#[test]
fn s2_refused_input_switch_at_queue_stamp_exhaustion_withdraws_draw() {
    assert_refused_input_switch("queue stamp", |scheduler, _| {
        scheduler.seed_run_counters(0, u64::MAX, 0, 0);
    });
}

fn assert_refused_input_switch(counter: &str, seed: impl FnOnce(&mut Scheduler, &SpaceId)) {
    let mut s = SelectionRig::new(one_permit(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    let now = Millis(s.rig.now);
    let [prior, matching] = [(A, 123), (B, 456)].map(|(client, pr)| {
        assert!(s.rig.sched.connect_selection(client));
        s.turn(&space, vec![(client, "picked_pr", gesture(picked_pr(pr)))]);
        let run = s.only_run();
        s.finish(
            &run,
            &json!([pull_request_record(&pr.to_string())]).to_string(),
        );
        let view = s.rig.sched.client_view(&space, "detail", client, now);
        assert_eq!(
            view.status().unwrap().last_good.as_ref().unwrap().mark,
            LastGoodMark::Current
        );
        s.rig
            .sched
            .current_client_result(&space, "detail", client, view.result_id().unwrap())
            .unwrap()
            .clone()
    });
    assert_eq!(s.rig.bus.ring_len(&space), 2);
    let head = s.rig.bus.head(&space);

    seed(&mut s.rig.sched, &space);
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(456)))]);

    let diagnostic = format!("scheduler {counter} exhausted");
    assert!(s.rig.other.iter().any(|effect| {
        matches!(effect, SchedulerEffect::Log(message) if message == &diagnostic)
    }));
    let view = s.rig.sched.client_view(&space, "detail", A, now);
    let status = view
        .status()
        .expect("the new input is nonempty and eligible");
    assert_eq!(
        view.result_id(),
        None,
        "refused input switch left a draw marked {:?}",
        status.last_good.as_ref().map(|good| good.mark)
    );
    assert!(status.last_good.is_none());
    assert!(status.last.is_none());
    assert!(!status.queued && !status.deferred && !status.running);
    assert!(s
        .rig
        .sched
        .current_client_result(&space, "detail", A, prior.result_id)
        .is_err());
    assert!(s.rig.take_runs().is_empty());
    assert_eq!(s.rig.bus.head(&space), head);

    assert_eq!(s.result_id(&space, "detail", B), Some(matching.result_id));
    for (pr, retained) in [(123, prior), (456, matching)] {
        assert_eq!(
            s.rig
                .sched
                .explicit_result(
                    &space,
                    "detail",
                    pr_state(pr),
                    pr_last(),
                    retained.result_id
                )
                .unwrap(),
            &retained
        );
    }
}

#[test]
fn scheduled_preflight_seals_exact_partial_output_and_refresh_metadata() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("issues", "list")]);
    let order = s.only_run();
    let refs = [record_ref("9"), record_ref("2")];
    let records = refs.clone().map(issue_record);
    let text = format!(
        " {{ \"type\": \"combine/issue@1\", \"records\": {}, \"errors\": {} }}\n",
        serde_json::to_string(&records)
            .unwrap()
            .replace("\"Issue\"", r#""\u0049ssue""#),
        json!([{"source":"example","code":"source_failed","message":"unavailable"}]),
    );
    let mut trace = Trace::new();
    trace.note_fetch(2_200);
    trace.note_fetch(1_100);
    let run = LoaderRun {
        output: LoaderOutput::Returned(text.clone()),
        trace,
        finished_ms: 4_200,
        stream: None,
    };
    let ScheduledPreparation::Admitted(prepared) = order.s2.validation.prepare(s.registry, &run)
    else {
        panic!("the partial result should pass Rust admission");
    };
    assert_eq!(prepared.shape(), ResultShape::EnvelopeRecords);
    drop(run);

    s.rig.apply_completion(&order, prepared.seal());
    let last = s.rig.status(&space, "issues").run.unwrap().last.unwrap();
    assert_eq!(last.outcome, RunOutcome::Partial);
    assert_eq!(last.finished_unix_ms, 4_200);
    assert_eq!((last.records, last.errors), (Some(2), Some(1)));
    let kept = s.rig.sched.last_good(&space, "issues").unwrap();
    assert_eq!(kept.text.as_ref(), text);
    assert_eq!(kept.as_of_unix_ms, 1_100);
    let head = s.rig.bus.head(&space).unwrap();
    let event = s.rig.bus.event(&space, head.seq).unwrap();
    assert_eq!(event.topic, "issue.refreshed");
    assert_eq!(
        serde_json::from_str::<Value>(&event.payload).unwrap(),
        json!({"panel":"issues","count":2,"refs":refs,"as_of":"1970-01-01T00:00:01.100Z","truncated":false})
    );
}

#[test]
fn scheduled_preflight_distinguishes_empty_results_from_refusals() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("issues", "list")]);
    let order = s.only_run();
    let text = " \n[\t]\n";
    let finished_ms = 6_100;
    let mut trace = Trace::new();
    trace.note_fetch(9_000);
    let run = LoaderRun {
        output: LoaderOutput::Returned(text.to_owned()),
        trace,
        finished_ms,
        stream: None,
    };
    let ScheduledPreparation::Admitted(prepared) = order.s2.validation.prepare(s.registry, &run)
    else {
        panic!("an empty bare array should pass Rust admission");
    };
    assert_eq!(prepared.shape(), ResultShape::BareArray);
    s.rig.apply_completion(&order, prepared.seal());
    let last = s.rig.status(&space, "issues").run.unwrap().last.unwrap();
    assert_eq!(last.outcome, RunOutcome::Ok);
    assert_eq!((last.records, last.errors), (Some(0), Some(0)));
    let kept = s.rig.sched.last_good(&space, "issues").unwrap().clone();
    assert_eq!(kept.text.as_ref(), text);
    assert_eq!(kept.as_of_unix_ms, finished_ms);
    let head = s.rig.bus.head(&space).unwrap();

    let mut envelope = json!({
        "type": "combine/issue@1",
        "records": [],
        "errors": [{"source":"example","code":"source_failed","message":"loader-chosen text"}],
    });
    let empty_with_errors = envelope.to_string();
    envelope["as_of"] = json!("1970-01-01T00:00:06.100001Z");
    for (text, code, message) in [
        (
            empty_with_errors,
            "empty_with_errors",
            format!("the loader returned no records and 1 error; the first is source_failed: {NOT_APPROVED}"),
        ),
        (
            envelope.to_string(),
            "invalid_output",
            "the value at the pointer is later than the run finished".to_owned(),
        ),
    ] {
        s.rig.refresh(&space, "issues").unwrap();
        let order = s.only_run();
        let mut trace = Trace::new();
        trace.note_refused_not_approved();
        let run = LoaderRun {
            output: LoaderOutput::Returned(text),
            trace,
            finished_ms,
            stream: None,
        };
        let ScheduledPreparation::Refused(completion) =
            order.s2.validation.prepare(s.registry, &run)
        else {
            panic!("{code} must not reach the next check");
        };
        s.rig.apply_completion(&order, completion);
        let status = s.rig.status(&space, "issues").run.unwrap();
        let last = status.last.unwrap();
        assert_eq!(last.outcome, RunOutcome::Failed);
        assert_eq!(last.finished_unix_ms, finished_ms);
        assert_eq!(last.code.as_deref(), Some(code));
        assert_eq!(last.message.as_deref(), Some(message.as_str()));
        assert_eq!((last.records, last.errors), (None, None));
        assert_eq!(status.last_good.unwrap().mark, LastGoodMark::Failed);
        assert_eq!(s.rig.sched.last_good(&space, "issues"), Some(&kept));
        assert_eq!(s.rig.bus.head(&space), Some(head));
    }
}

#[test]
fn s2_refreshed_publication_appends_to_bus() {
    let mut s = SelectionRig::new(
        spec(),
        DependentCacheLimits {
            max_entries: 2,
            ..Default::default()
        },
    );
    let max_panel = "\\".repeat(255);
    let space = s.load(
        "/work/a",
        &[
            (&max_panel, "list"),
            ("selector", "prs"),
            ("detail", "primary"),
        ],
    );
    let runs = s.rig.take_runs();
    for run in &runs {
        if run.panel != max_panel {
            s.finish(run, "[]");
        }
    }
    let run = runs.iter().find(|run| run.panel == max_panel).unwrap();
    s.finish_with_epoch(run, LoaderOutput::Returned("[ ]".to_owned()), &mut || None);
    assert_eq!(s.rig.bus.head(&space), None);
    assert_eq!(s.rig.sched.last_good_id(&space, &max_panel), None);
    assert_eq!(
        s.rig
            .status(&space, &max_panel)
            .run
            .unwrap()
            .last
            .unwrap()
            .code
            .as_deref(),
        Some("result_unavailable")
    );

    let refs: Vec<Value> = (0..21)
        .map(|n| {
            json!({
                "backend":"b".repeat(32),
                "site":"s".repeat(253),
                "scope":"\\".repeat(128),
                "id":format!("{n:02}{}", "\"".repeat(63)),
            })
        })
        .collect();
    let time = format!("1970-01-01T00:00:01.{}+00:00", "9".repeat(4_070));
    assert_eq!(time.len(), 4_096);
    for count in [0, 20, 21] {
        s.rig.refresh(&space, &max_panel).unwrap();
        let run = s.only_run();
        let records: Vec<_> = refs[..count].iter().cloned().map(issue_record).collect();
        let text = if count == 0 {
            "[ ]".to_owned()
        } else {
            json!({"type":"combine/issue@1", "records":records, "as_of":time}).to_string()
        };
        let before = s.rig.bus.head(&space).map_or(0, |cursor| cursor.seq);
        s.finish(&run, &text);
        let cursor = s.rig.bus.head(&space).unwrap();
        assert_eq!(cursor.seq, before + 1);
        let event = s.rig.bus.event(&space, cursor.seq).unwrap();
        assert_eq!(event.topic, "issue.refreshed");
        assert_eq!(event.v, 1);
        assert_eq!(event.source, EventSource::Daemon);
        assert_eq!(event.provenance, Provenance::Automatic);
        assert_eq!(event.cause, None);
        assert!(event.payload.len() <= 14_863);
        let payload: Value = serde_json::from_str(&event.payload).unwrap();
        assert_eq!(
            payload,
            json!({
                "panel": max_panel, "count": count,
                "refs": refs[..count.min(20)], "truncated": count > 20,
                "as_of": if count == 0 { "1970-01-01T01:23:20.000Z" } else { "1970-01-01T00:00:01.999+00:00" }
            })
        );
        assert_eq!(
            s.rig
                .sched
                .last_good(&space, &max_panel)
                .unwrap()
                .text
                .as_ref(),
            text
        );
    }
    let before = s.rig.bus.head(&space);
    let prior = s.rig.sched.last_good_id(&space, &max_panel);
    for output in [
        LoaderOutput::NoValue,
        LoaderOutput::Returned("{".to_owned()),
        LoaderOutput::Returned(format!("[{}]", " ".repeat(983_040))),
        LoaderOutput::Returned(
            json!({"type":"combine/issue@1","records":[],
            "errors":[{"source":"example","code":"source_failed","message":"unavailable"}]})
            .to_string(),
        ),
    ] {
        s.rig.refresh(&space, &max_panel).unwrap();
        let run = s.only_run();
        s.finish_with_epoch(&run, output, &mut || {
            panic!("a failed run requested a reservation")
        });
        assert_eq!(s.rig.sched.last_good_id(&space, &max_panel), prior);
        assert_eq!(s.rig.bus.head(&space), before);
    }
    assert!(s.rig.sched.connect_selection(A));
    assert!(s.rig.sched.connect_selection(B));
    s.turn(
        &space,
        vec![
            (A, "picked_pr", restore(picked_pr(123))),
            (B, "picked_pr", restore(picked_pr(123))),
        ],
    );
    let runs = s.rig.take_runs();
    let pr_records = [pull_request_record("901"), pull_request_record("902")];
    let text = serde_json::to_string(&pr_records).unwrap();
    for run in &runs {
        s.finish(run, &text);
    }
    let before = before.unwrap().seq;
    let events: Vec<_> = s.rig.bus.events_after(&space, before).collect();
    assert_eq!(
        events.len(),
        2,
        "each qualifying client publication appends, even if inputs match"
    );
    let expected = json!({
        "panel": "detail", "count": 2, "as_of": "1970-01-01T01:23:20.000Z",
        "refs": [pr_records[0]["ref"], pr_records[1]["ref"]], "truncated": false
    });
    for event in &events {
        assert_eq!(event.topic, "pull_request.refreshed");
        assert_eq!(
            serde_json::from_str::<Value>(&event.payload).unwrap(),
            expected
        );
    }
    let head = events[1].seq;
    let other_result = s.result_id(&space, "detail", A).unwrap();
    let result = s.result_id(&space, "detail", B);
    s.rig.bus.seed_append_counters(&space, u64::MAX, u64::MAX);
    let run = s.refresh_client(&space, "detail", B);
    s.finish(&run, "[]");
    assert_eq!(s.rig.bus.head(&space).unwrap().seq, head);
    assert_eq!(s.result_id(&space, "detail", B), result);
    assert!(
        s.rig
            .sched
            .current_client_result(&space, "detail", A, other_result)
            .is_ok(),
        "append refusal leaves planned evictions uncommitted"
    );
}

#[test]
fn s2_refreshed_baseline_activity_and_self_gate() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("exact", "exact"), ("prefix", "listen")]);
    let runs = s.rig.take_runs();
    assert_eq!(runs.len(), 2);
    // Finish the sibling with a failure so that the first successful publication creates a ring
    // and can be observed by an idle listener.
    let exact = runs.iter().find(|run| run.panel == "exact").unwrap();
    let prefix = runs.iter().find(|run| run.panel == "prefix").unwrap();
    s.finish(prefix, "invalid");
    s.finish(exact, "[]");
    let heard = s.only_run();
    assert_eq!(heard.panel, "prefix");
    assert_eq!(heard.trigger.as_ref().unwrap().topic, "issue.refreshed");
    assert_eq!(s.rig.status(&space, "exact").run.unwrap().dropped, 0);
    s.rig.now += EVENT_RUN_GAP_MS;
    s.finish(&heard, "[]");
    let another = s.only_run();
    assert_eq!(another.panel, "exact");
    assert_eq!(s.rig.status(&space, "prefix").run.unwrap().dropped, 0);
    s.finish(&another, "invalid");

    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let baseline = SpaceId("/work/b".to_owned());
    s.rig.finished(&baseline);
    let loaded = s.load("/work/b", &[("prefix", "listen"), ("exact", "exact")]);
    assert_eq!(baseline, loaded);
    let runs = s.rig.take_runs();
    for run in &runs {
        s.finish(run, "invalid");
    }
    assert!(
        s.rig.take_runs().is_empty(),
        "preexisting backlog is only a baseline"
    );
    s.rig.sched.set_active(&Default::default());
    s.rig.refresh(&baseline, "exact").unwrap();
    let producer = s.only_run();
    s.finish(&producer, "[]");
    assert!(s.rig.take_runs().is_empty());
    s.rig.sched.set_active(&[baseline.clone()].into());
    s.rig.pull();
    assert_eq!(s.only_run().panel, "prefix");
}

#[test]
fn s2_refreshed_cause_survives_merge_retry_and_eviction() {
    let mut s = SelectionRig::new(one_permit(), DependentCacheLimits::default());
    s.rig.bus = EventBus::new(
        HostId("host".to_owned()),
        EventLimits {
            ring_events: 1,
            ..EventLimits::default()
        },
    );
    let space = s.load("/work/a", &[("listener", "listen")]);
    let initial = s.only_run();
    s.finish(&initial, "[]"); // a root, not its own trigger
    let head = s.rig.bus.head(&space).unwrap();
    assert!(s.rig.bus.event(&space, head.seq).unwrap().cause.is_none());
    let mut parent = TriggerEvent::of(head.epoch, s.rig.bus.event(&space, head.seq).unwrap());
    for _ in 1..=3 {
        let next = s
            .rig
            .bus
            .prepare_refreshed(
                &space,
                RefreshedEvent {
                    topic: RefreshedTopic::Issue,
                    panel: "upstream",
                    count: 0,
                    as_of: "1970-01-01T00:00:00Z",
                    refs: &[],
                    titles: &[],
                },
                at(s.rig.now),
                Some(&parent),
                || panic!("existing ring"),
            )
            .unwrap()
            .commit();
        parent = TriggerEvent::of(next.epoch, s.rig.bus.event(&space, next.seq).unwrap());
    }
    s.rig.pull();
    let admitted = s.only_run();
    assert_eq!(admitted.trigger.as_deref().unwrap().cursor, parent.cursor);
    s.rig.busy(&admitted);
    s.rig.refresh(&space, "listener").unwrap(); // merges into the waiting run
    s.rig.emit(&space, "agent/other", "{}");
    assert!(s.rig.bus.event(&space, parent.cursor.seq).is_none());
    s.rig.tick(s.rig.now + 1_000);
    let retried = s.only_run();
    assert_eq!(retried.trigger.as_deref().unwrap().cause, parent.cause);
    s.rig.skip(&retried);
    let retried = s.only_run();
    assert_eq!(retried.trigger.as_deref().unwrap().cursor, parent.cursor);
    s.finish(&retried, "[]");
    let published = s.rig.bus.head(&space).unwrap();
    let derived = s.rig.bus.event(&space, published.seq).unwrap();
    let cause = derived.cause.as_ref().unwrap();
    assert_eq!(cause.chain().len(), 4);
    assert_eq!(&cause.chain()[..3], parent.cause.as_ref().unwrap().chain());
    assert_eq!(cause.chain()[3].seq, parent.cursor.seq);
    let four_hop = TriggerEvent::of(published.epoch, derived);
    assert!(
        s.rig.take_runs().is_empty(),
        "the producing panel does not hear itself"
    );

    // A different panel sees a four-hop event, then keeps its result without appending hop 5.
    let mut consumer = SelectionRig::new(spec(), DependentCacheLimits::default());
    let other = consumer.load("/work/a", &[("second", "exact")]);
    let run = consumer.only_run();
    consumer.finish(&run, "invalid");
    assert_eq!(consumer.rig.bus.head(&other), None);
    std::mem::swap(&mut consumer.rig.bus, &mut s.rig.bus);
    consumer.rig.pull();
    let five = consumer.only_run();
    assert_eq!(five.trigger.as_deref().unwrap().cause, four_hop.cause);
    consumer.finish(&five, "[]");
    assert!(consumer.rig.sched.last_good_id(&other, "second").is_some());
    assert_eq!(consumer.rig.bus.head(&other), Some(published));
    let loop_logs = consumer
        .rig
        .other
        .iter()
        .filter(|effect| {
            matches!(
                effect, SchedulerEffect::Log(line) if line.contains("event loop dropped")
            )
        })
        .count();
    assert_eq!(loop_logs, 1);
}

#[test]
fn s2_result_reads_are_scoped() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let space = s.load("/work/a", &[("selector", "prs"), ("detail", "primary")]);
    s.finish_setters();
    assert!(s.rig.sched.connect_selection(A));
    assert!(s.rig.sched.connect_selection(B));
    s.turn(
        &space,
        vec![
            (A, "picked_pr", gesture(picked_pr(123))),
            (B, "picked_pr", gesture(picked_pr(123))),
        ],
    );
    let runs = s.rig.take_runs();
    assert_eq!(runs.len(), 2, "equal inputs do not coalesce across views");
    s.finish(&runs[0], "[ ]");
    let first = s.result_id(&space, "detail", A).unwrap();
    assert_eq!(s.result_id(&space, "detail", B), None);
    s.finish(&runs[1], "[]");
    let second = s.result_id(&space, "detail", B).unwrap();
    assert_ne!(first, second);
    let sched = &s.rig.sched;
    assert!(
        sched
            .current_client_result(&space, "detail", A, second)
            .is_err(),
        "a live pull must match the ID drawn by this view"
    );
    assert_eq!(
        &*sched
            .retained_client_result(&space, "detail", A, second)
            .unwrap()
            .text,
        "[]"
    );
    assert_eq!(
        &*sched
            .retained_client_result(&space, "detail", B, first)
            .unwrap()
            .text,
        "[ ]"
    );
    assert!(sched.current_result(&space, "detail", first).is_err());
    let last = Some("picked_pr".to_owned());
    assert!(sched
        .explicit_result(&space, "detail", pr_state(123), last.clone(), first)
        .is_ok());
    assert!(sched
        .explicit_result(&space, "detail", pr_state(123), None, first)
        .is_err());
    assert!(sched
        .explicit_result(&space, "detail", pr_state(123), last.clone(), second)
        .is_ok());
    assert!(sched
        .explicit_result(&space, "selector", pr_state(123), last.clone(), first)
        .is_err());
    assert!(sched
        .explicit_result(
            &SpaceId("/work/b".to_owned()),
            "detail",
            pr_state(123),
            last,
            first
        )
        .is_err());
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(456)))]);
    assert_eq!(s.rig.take_runs().len(), 1);
    assert!(s
        .rig
        .sched
        .current_client_result(&space, "detail", A, first)
        .is_ok());
    assert!(s
        .rig
        .sched
        .retained_client_result(&space, "detail", A, first)
        .is_err());
    assert_eq!(s.result_id(&space, "detail", B), Some(second));
    assert_eq!(s.rig.bus.events_after(&space, 0).count(), 2);
}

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
        retry_secs: None,
    }
}

fn shared_base_input_len(revision: u64, has_kind: bool) -> usize {
    json!({
        "kind": has_kind.then(|| "0".repeat(64)),
        "last": null,
        "manifest": "0".repeat(64),
        "page": null,
        "params": {},
        "revision": revision,
        "state": null,
    })
    .to_string()
    .len()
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
        retry_secs: None,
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
    inventory: BTreeMap<(SpaceId, String), PluginPanelEntry>,
    spaces: Vec<SpaceId>,
    runs: Vec<RunOrder>,
    reads: Vec<ChangesOrder>,
    projects: Vec<ProjectOrder>,
    other: Vec<SchedulerEffect>,
}

impl Rig {
    fn new(settings: SchedulerSettings) -> Rig {
        let trust = FixedHostTrust::new();
        let plugin_hash = trust.install(Scope::Host, &[("plugin.json", PLUGIN), ("l.js", LOADER)]);
        let mut rig = Rig {
            sched: Scheduler::new_selection_aware(settings, Default::default()),
            bus: EventBus::new(HostId("host".to_owned()), EventLimits::default()),
            ids: Ids(100),
            trust,
            plugin_hash,
            now: 1_000,
            wall: 5_000_000,
            revision: 0,
            inventory: BTreeMap::new(),
            spaces: Vec::new(),
            runs: Vec::new(),
            reads: Vec::new(),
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
                SchedulerEffect::ReadChanges(order) => self.reads.push(*order),
                SchedulerEffect::Project(order) => self.projects.push(order),
                other => self.other.push(other),
            }
        }
        self.sched.queue_consistency().unwrap();
        for space in &self.spaces {
            for status in self.sched.statuses(space, Millis(self.now)) {
                let Some(run) = &status.run else { continue };
                if self.sched.is_dependent(space, &status.panel) {
                    assert_eq!(run.generation, 0);
                    assert!(!run.queued && !run.deferred && !run.running);
                    assert!(run.last.is_none() && run.last_good.is_none());
                    continue;
                }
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
        let mut entries = Vec::new();
        for (id, reference, params) in list {
            let key = (space.clone(), (*id).to_owned());
            let mut entry = self.entry(id, reference, params);
            if let Some(previous) = self
                .inventory
                .get(&key)
                .filter(|previous| previous.file == entry.file)
            {
                entry.revision = previous.revision;
            }
            self.inventory.insert(key, entry.clone());
            entries.push(entry);
        }
        self.inventory
            .retain(|(at, id), _| at != space || list.iter().any(|(keep, _, _)| id == keep));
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

    fn only_read(&mut self) -> ChangesOrder {
        let [read]: [ChangesOrder; 1] = std::mem::take(&mut self.reads)
            .try_into()
            .expect("one read");
        read
    }

    /// A read lands as the server makes it, with one changed file.
    fn finish_read(&mut self, order: &ChangesOrder) {
        let completion = order
            .validation
            .validate(
                RecordTypeRegistry::shipped().unwrap(),
                &LoaderRun {
                    output: LoaderOutput::Returned(ONE_CHANGE.to_owned()),
                    trace: Trace::default(),
                    finished_ms: self.wall,
                    stream: None,
                },
            )
            .with_changes(ChangesSummary {
                head: ChangesHead {
                    prefix: String::new(),
                    branch: None,
                    commit: None,
                    base_name: "HEAD".to_owned(),
                    base_commit: None,
                    doing: None,
                    conflicts: 0,
                    worktree: None,
                    checkout: None,
                },
                new_files_left_out: 0,
            });
        self.sched.apply_run_with_events(
            order.ticket,
            completion,
            Millis(self.now),
            Scheduler::publication_context(&mut self.bus, self.wall, &mut || {
                Some(self.ids.take_id())
            }),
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
        self.finish_with(order, ok_result(EMPTY_ISSUES, self.wall));
    }

    fn finish_with(&mut self, order: &RunOrder, result: ScheduledResult) {
        let output = if result.outcome == RunOutcome::Failed {
            LoaderOutput::Failed(combined::ports::LoaderFailure {
                code: combined::ports::RunErrorCode::LoaderError,
                summary: result
                    .message
                    .unwrap_or_else(|| "the test loader failed".to_owned()),
                loader_message: None,
            })
        } else {
            LoaderOutput::Returned(result.text.as_deref().unwrap_or("[]").to_owned())
        };
        let completion = order.s2.validation.validate(
            RecordTypeRegistry::shipped().unwrap(),
            &LoaderRun {
                output,
                trace: Trace::default(),
                finished_ms: result.finished_unix_ms,
                stream: None,
            },
        );
        self.apply_completion(order, completion);
    }

    fn apply_completion(&mut self, order: &RunOrder, completion: ValidatedScheduledCompletion) {
        self.sched.apply_run_with_events(
            order.ticket,
            completion,
            Millis(self.now),
            Scheduler::publication_context(&mut self.bus, self.wall, &mut || {
                Some(self.ids.take_id())
            }),
        );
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

const CHANGES: &str = "combine@1/changes";
const ONE_CHANGE: &str = r#"{"type":"combine/diff@1","records":[{"path":"a.rs",
"status":"Modified","binary":false,"additions":1,"deletions":0,"patch":"@@ -0,0 +1 @@\n+a\n",
"truncated":false}],"page":{"next_cursor":null,"truncated":false}}"#;

fn base_settings(base: &str) -> String {
    json!({"version": 1, "settings": {"git.base": base}}).to_string()
}

#[test]
fn changes_reads_take_no_loader_permit() {
    let mut rig = Rig::new(spec());
    let space = rig.open("/work/a");
    let loaders: Vec<String> = (0..=SPEC_SPACE_RUNS).map(|n| format!("l{n}")).collect();
    let mut list: Vec<(&str, &str, Params<'_>)> = vec![
        ("c0", CHANGES, NONE),
        ("c1", CHANGES, NONE),
        ("c2", CHANGES, NONE),
    ];
    list.extend(loaders.iter().map(|id| (id.as_str(), "jira@1/list", NONE)));
    rig.panels(&space, &list);
    rig.approve_all();

    let first = rig.only_read();
    let mut runs = rig.take_runs();
    assert_eq!(runs.len(), SPEC_SPACE_RUNS);
    rig.finish_read(&first);
    let second = rig.only_read();
    assert_ne!(second.panel, first.panel);
    assert!(rig.take_runs().is_empty());
    // A loader's permit frees while a read is going.
    rig.finish(&runs.remove(0));
    assert_eq!(rig.take_runs().len(), 1);
    assert!(rig.reads.is_empty());
    rig.finish_read(&second);
    let third = rig.only_read();
    rig.finish_read(&third);
    assert!(rig.reads.is_empty());
}

#[test]
fn the_changes_panel_follows_no_selection() {
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    assert!(s.rig.sched.connect_selection(A));
    let space = s.load("/work/a", &[("selector", "prs"), ("local", "changes")]);
    let read = s.rig.only_read();
    s.rig.finish_read(&read);
    s.finish_setters();
    s.turn(&space, vec![]);
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(123)))]);
    assert!(!s.rig.sched.is_dependent(&space, "local"));
    assert!(s.rig.reads.is_empty());
    assert!(s.rig.sched.last_good_id(&space, "local").is_some());
}

#[test]
fn the_base_is_the_spaces_setting() {
    let mut rig = Rig::new(spec());
    let space = rig.open("/work/a");
    let list = [("c0", CHANGES, NONE), ("c1", CHANGES, NONE)];
    let base_of = |order: &ChangesOrder| {
        order
            .target
            .base
            .as_ref()
            .map(|base| base.as_str().to_owned())
    };
    let read_both = |rig: &mut Rig| {
        let mut bases = Vec::new();
        for _ in 0..2 {
            let read = rig.only_read();
            bases.push(base_of(&read));
            rig.finish_read(&read);
        }
        assert!(rig.reads.is_empty());
        bases
    };
    rig.panels(&space, &list);
    assert_eq!(read_both(&mut rig), [None, None]);
    assert!(rig.status(&space, "c0").trust.is_none());
    rig.settings_file(&space, Some(&base_settings("")));
    assert!(rig.reads.is_empty());

    rig.settings_file(&space, Some(&base_settings("main")));
    let drawn = rig.sched.last_good_id(&space, "c0");
    assert_eq!(drawn, None, "another base's result isn't shown");
    let main = Some("main".to_owned());
    assert_eq!(read_both(&mut rig), [main.clone(), main]);

    rig.settings_file(&space, Some(&base_settings("-x")));
    let problem = rig.status(&space, "c0").problem.unwrap();
    assert_eq!(problem.code, ProblemCode::InvalidParams);
    assert_eq!(problem.setting.as_deref(), Some("git.base"));
    assert_eq!(problem.message, r#""-x" isn't a branch or commit."#);
    assert!(rig.reads.is_empty());
    let long = format!("-{}", "x".repeat(200));
    let cut = format!(r#""-{}…" isn't a branch or commit."#, "x".repeat(79));
    for (value, message) in [
        (json!(long), cut.as_str()),
        (json!(5), "5 isn't a branch or commit."),
    ] {
        let settings = json!({"version": 1, "settings": {"git.base": value}});
        rig.settings_file(&space, Some(&settings.to_string()));
        assert_eq!(rig.status(&space, "c0").problem.unwrap().message, message);
    }
    // It can still be placed, to be put right on the panel.
    let file = rig.entry("c2", CHANGES, NONE).file;
    assert!(rig.sched.check_place(&space, &file).is_ok());

    rig.settings_file(&space, Some("{"));
    let problem = rig.status(&space, "c0").problem.unwrap();
    assert_eq!(problem.code, ProblemCode::SettingsUnusable);

    let unread = SpaceId("/work/b".to_owned());
    rig.sched.add_space(&unread);
    assert!(rig.sched.check_place(&unread, &file).is_err());
    rig.panels(&unread, &[("c0", CHANGES, NONE)]);
    assert!(rig.reads.is_empty());
    assert!(rig.status(&unread, "c0").problem.is_none());
}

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
    let RunDescriptor::Registry(descriptor) = &order.descriptor else {
        panic!("expected a registry descriptor");
    };
    assert_eq!(descriptor.plugin.as_deref(), Some("jira"));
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

/// An empty issue result that asks to run again in `secs`.
fn again_in(secs: u64) -> ScheduledResult {
    let mut envelope: Value = serde_json::from_str(EMPTY_ISSUES).unwrap();
    envelope["retry_secs"] = json!(secs);
    ok_result(&envelope.to_string(), 1)
}

#[test]
fn a_loader_names_its_next_run() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/tick", NONE)]);
    rig.approve_all();
    let mut run = rig.take_runs().remove(0);
    // Never sooner than 10 s, never later than the panel's 30 s.
    for (asked, waits) in [
        (1, 10),
        (9, 10),
        (10, 10),
        (12, 12),
        (30, 30),
        (31, 30),
        (86_400, 30),
    ] {
        rig.now += 4_000;
        rig.finish_with(&run, again_in(asked));
        let status = rig.status(&a, "p").run.unwrap();
        assert_eq!(status.last.unwrap().outcome, RunOutcome::Ok, "{asked}");
        let due = rig.now + waits * 1_000;
        assert_eq!(rig.sched.next_deadline(), Some(Millis(due)), "{asked}");
        rig.tick(due - 1);
        assert!(rig.runs.is_empty(), "{asked}");
        rig.tick(due);
        run = rig.take_runs().remove(0);
    }

    // It holds for one run: the next one that doesn't ask waits the interval.
    rig.finish(&run);
    assert_eq!(rig.sched.next_deadline(), Some(Millis(rig.now + 30_000)));
}

#[test]
fn a_newer_run_drops_the_time_a_loader_asked_for() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/tick", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    rig.finish_with(&first, again_in(12));
    let asked = rig.now + 12_000;
    assert_eq!(rig.sched.next_deadline(), Some(Millis(asked)));

    rig.now += 5_000;
    rig.refresh(&a, "p").unwrap();
    let newer = rig.take_runs().remove(0);
    assert_eq!(rig.sched.next_deadline(), None);
    rig.tick(asked);
    assert!(rig.runs.is_empty());
    // A run that fails asks for nothing either.
    rig.finish_with(&newer, failed_result(1));
    assert_eq!(rig.sched.next_deadline(), Some(Millis(asked + 30_000)));

    // A wrong time fails the run, which then waits the interval too.
    rig.tick(asked + 30_000);
    let wrong = rig.take_runs().remove(0);
    rig.finish_with(&wrong, again_in(0));
    let last = rig.status(&a, "p").run.unwrap().last.unwrap();
    assert_eq!(last.code.as_deref(), Some("invalid_output"));
    assert_eq!(rig.sched.next_deadline(), Some(Millis(rig.now + 30_000)));
}

#[test]
fn a_loader_names_no_next_run_without_an_interval() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("m", "jira@1/list", NONE), ("e", "jira@1/ev", NONE)]);
    rig.approve_all();
    let runs = rig.take_runs();
    assert_eq!(runs.len(), 2);
    for run in &runs {
        rig.finish_with(run, again_in(12));
        let last = rig.status(&a, &run.panel).run.unwrap().last.unwrap();
        assert_eq!(last.outcome, RunOutcome::Ok);
    }
    assert_eq!(rig.sched.next_deadline(), None);
    rig.tick(10_000_000);
    assert!(rig.runs.is_empty());
}

#[test]
fn an_inactive_space_holds_the_run_a_loader_asked_for() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("p", "jira@1/tick", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    rig.finish_with(&first, again_in(12));
    let due = rig.now + 12_000;

    rig.use_only(&[]);
    assert_eq!(rig.sched.next_deadline(), None);
    rig.tick(due + 1_000);
    assert!(rig.runs.is_empty());

    rig.use_only(&[&a]);
    assert_eq!(rig.sched.next_deadline(), Some(Millis(due)));
    rig.tick(due + 1_000);
    assert_eq!(rig.take_runs().len(), 1);
}

#[test]
fn another_selection_drops_the_time_a_loader_asked_for() {
    const AGAIN: &str = r#"{"type":"combine/pull_request@1","records":[],"retry_secs":15}"#;
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    for connection in [A, B] {
        assert!(s.rig.sched.connect_selection(connection));
    }
    let space = s.load("/work/again", &[("prs", "prs"), ("detail", "minutely")]);
    s.finish_setters();
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(1)))]);
    let first = s.only_run();
    s.finish(&first, AGAIN);
    let asked = s.rig.now + 15_000;
    assert_eq!(s.rig.sched.next_deadline(), Some(Millis(asked)));

    // Another window's target has its own time.
    s.rig.now += 1_000;
    s.turn(&space, vec![(B, "picked_pr", gesture(picked_pr(2)))]);
    let other = s.only_run();
    s.finish(&other, "[]");
    let other_due = s.rig.now + 60_000;
    assert_eq!(s.rig.sched.next_deadline(), Some(Millis(asked)));

    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(3)))]);
    let second = s.only_run();
    assert_eq!(s.rig.sched.next_deadline(), Some(Millis(other_due)));
    s.rig.now += 1_000;
    s.finish(&second, "[]");
    s.rig.tick(asked);
    assert!(s.rig.take_runs().is_empty());
    assert_eq!(s.rig.sched.next_deadline(), Some(Millis(other_due)));

    // Nor does it come back with the first selection, whose result is still in the cache.
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(1)))]);
    let back = s.only_run();
    s.finish(&back, "[]");
    assert_eq!(s.rig.sched.next_deadline(), Some(Millis(other_due)));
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
                ok_result(EMPTY_ISSUES, 1)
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

const DEEP: &str = r#"{"version":1,"name":"deep","release":"1.0.0","panels":{
 "slow":{"title":"Slow","produces":"combine/issue@1","loader":"l.js","time_limit_secs":30},
 "slow-tick":{"title":"Slow tick","produces":"combine/issue@1","loader":"l.js","time_limit_secs":30,
  "refresh":{"interval_secs":30}}}}"#;

/// A rig that also has `deep@1/slow`, whose runs are long ones.
fn deep_rig(settings: SchedulerSettings) -> Rig {
    let mut rig = Rig::new(settings);
    rig.trust
        .install(Scope::Host, &[("plugin.json", DEEP), ("l.js", LOADER)]);
    rig.sync_trust();
    rig
}

/// The one long run among `runs`, taken out of them.
fn take_long(runs: &mut Vec<RunOrder>) -> RunOrder {
    let at = runs
        .iter()
        .position(|run| run.time_limit_secs == 30)
        .expect("a long run");
    let long = runs.remove(at);
    assert!(runs.iter().all(|run| run.time_limit_secs == 10));
    long
}

#[test]
fn one_long_run_goes_beside_the_hosts_permits_and_counts_in_its_space() {
    let mut rig = deep_rig(limits(2, 2, 64));
    let (a, b, c) = (
        rig.open("/work/a"),
        rig.open("/work/b"),
        rig.open("/work/c"),
    );
    rig.panels(&a, &[("x", "deep@1/slow", NONE)]);
    rig.panels(&b, &[("y", "deep@1/slow", NONE)]);
    rig.panels(
        &c,
        &[
            ("1", "jira@1/list", NONE),
            ("2", "jira@1/list", NONE),
            ("3", "jira@1/list", NONE),
        ],
    );
    rig.approve_all();
    let mut runs = rig.take_runs();
    let long = take_long(&mut runs);
    assert_eq!(runs.len(), 2, "the long run takes none of the two permits");
    // A normal permit that frees takes a normal run, and the long one's the next long run.
    rig.finish(&runs.remove(0));
    assert_eq!(ids(&rig.take_runs()), ["3"]);
    rig.finish(&long);
    let next = rig.take_runs();
    assert_eq!(next.len(), 1);
    assert_ne!(next[0].panel, long.panel);
    assert_eq!(next[0].time_limit_secs, 30);

    let mut rig = deep_rig(limits(4, 1, 64));
    let a = rig.open("/work/a");
    rig.panels(
        &a,
        &[("x", "deep@1/slow", NONE), ("1", "jira@1/list", NONE)],
    );
    rig.approve_all();
    let first = rig.take_runs();
    assert_eq!(first.len(), 1, "its space has one permit for both");
    rig.finish(&first[0]);
    assert_eq!(rig.take_runs().len(), 1);
}

/// How many normal runs go before the panel `w` does, while two others are refreshed all the
/// time, one normal run ends a second, and a long run is refused each second. `w` waits for its
/// first load, or with `interval` for its refresh, as the long run does.
fn normal_runs_before_a_waiting_one(interval: bool) -> usize {
    let mut rig = deep_rig(limits(1, 2, 64));
    let (a, l) = (rig.open("/work/a"), rig.open("/work/l"));
    let (waiting, slow) = if interval {
        ("jira@1/tick", "deep@1/slow-tick")
    } else {
        ("jira@1/list", "deep@1/slow")
    };
    let refreshed = [("j", "jira@1/list", NONE), ("k", "jira@1/list", NONE)];
    let all = [refreshed[0], refreshed[1], ("w", waiting, NONE)];
    if interval {
        rig.panels(&a, &all);
        rig.panels(&l, &[("x", slow, NONE)]);
    } else {
        rig.panels(&a, &refreshed);
    }
    rig.approve_all();
    rig.drain_runs();
    rig.refresh(&a, "j").unwrap();
    if interval {
        rig.tick(rig.now + 31_000);
    } else {
        rig.panels(&a, &all);
        rig.panels(&l, &[("x", slow, NONE)]);
        rig.approve_all();
    }
    let mut refused = 0;
    let mut running = None;
    for round in 0..12 {
        for run in rig.take_runs() {
            if run.time_limit_secs == 30 {
                rig.busy(&run);
                refused += 1;
            } else {
                assert!(running.replace(run).is_none(), "one permit");
            }
        }
        let run = running.take().expect("a normal run");
        if run.panel == "w" {
            assert_eq!(refused, round + 1, "a long run was refused each second");
            return round;
        }
        rig.refresh(&a, "j").unwrap();
        rig.refresh(&a, "k").unwrap();
        rig.finish(&run);
        rig.tick(rig.now + 1_000);
    }
    panic!("the waiting run got no turn");
}

#[test]
fn a_refused_long_run_takes_no_turn_of_a_first_load() {
    assert!(normal_runs_before_a_waiting_one(false) <= JUMP_STREAK_MAX as usize + 1);
}

#[test]
fn a_refused_long_run_takes_no_turn_of_an_interval_refresh() {
    assert!(normal_runs_before_a_waiting_one(true) <= JUMP_STREAK_MAX as usize + 1);
}

#[test]
fn long_runs_take_turns_among_themselves() {
    let mut rig = deep_rig(limits(1, 2, 64));
    let (a, l) = (rig.open("/work/a"), rig.open("/work/l"));
    let refreshed = [("j", "deep@1/slow", NONE), ("k", "deep@1/slow", NONE)];
    rig.panels(&l, &refreshed);
    rig.approve_all();
    rig.drain_runs();
    rig.refresh(&l, "j").unwrap();
    // A normal first load goes between any two long runs, and gives the long one no turn.
    let names: Vec<String> = (0..12).map(|n| format!("n{n:02}")).collect();
    let normal: Vec<(&str, &str, Params<'_>)> = names
        .iter()
        .map(|name| (name.as_str(), "jira@1/list", NONE))
        .collect();
    rig.panels(&a, &normal);
    rig.panels(
        &l,
        &[refreshed[0], refreshed[1], ("w", "deep@1/slow", NONE)],
    );
    rig.approve_all();
    let mut order = Vec::new();
    for _ in 0..6 {
        let mut runs = rig.take_runs();
        let long = take_long(&mut runs);
        order.push(long.panel.clone());
        for run in &runs {
            rig.finish(run);
        }
        rig.refresh(&l, "j").unwrap();
        rig.refresh(&l, "k").unwrap();
        rig.finish(&long);
    }
    let at = order.iter().position(|panel| panel == "w");
    assert!(at.is_some_and(|at| at <= 4), "{order:?}");
}

#[test]
fn a_normal_run_moves_no_space_ahead_of_another_for_the_long_place() {
    let mut rig = deep_rig(spec());
    let (a, b) = (rig.open("/work/a"), rig.open("/work/b"));
    rig.panels(&a, &[("x", "deep@1/slow", NONE)]);
    rig.panels(
        &b,
        &[("y", "deep@1/slow", NONE), ("n", "jira@1/list", NONE)],
    );
    rig.approve_all();
    rig.drain_runs();
    rig.refresh(&a, "x").unwrap();
    let mut long = rig.take_runs().remove(0);
    let mut order = Vec::new();
    for _ in 0..4 {
        order.push(long.panel.clone());
        let (own, other, other_panel) = if long.panel == "x" {
            (&a, &b, "y")
        } else {
            (&b, &a, "x")
        };
        rig.refresh(other, other_panel).unwrap();
        rig.refresh(own, &long.panel).unwrap();
        rig.refresh(&b, "n").unwrap();
        let normal = rig.take_runs();
        assert_eq!(ids(&normal), ["n"]);
        rig.finish(&normal[0]);
        rig.finish(&long);
        long = rig.take_runs().remove(0);
    }
    assert_eq!(order, ["x", "y", "x", "y"]);
}

#[test]
fn a_busy_answer_pauses_only_runs_of_its_kind() {
    let world = || {
        let mut rig = deep_rig(limits(2, 2, 64));
        let (a, b, c) = (
            rig.open("/work/a"),
            rig.open("/work/b"),
            rig.open("/work/c"),
        );
        rig.panels(&a, &[("x", "deep@1/slow", NONE)]);
        rig.panels(&b, &[("y", "deep@1/slow", NONE)]);
        rig.panels(
            &c,
            &[
                ("1", "jira@1/list", NONE),
                ("2", "jira@1/list", NONE),
                ("3", "jira@1/list", NONE),
            ],
        );
        rig.approve_all();
        let mut runs = rig.take_runs();
        let long = take_long(&mut runs);
        (rig, long, runs)
    };
    let (mut rig, long, normal) = world();
    rig.busy(&long);
    assert!(rig.runs.is_empty(), "both long runs wait");
    rig.finish(&normal[0]);
    assert_eq!(ids(&rig.take_runs()), ["3"]);
    let until = rig.now + 1_000;
    assert_eq!(rig.sched.next_deadline(), Some(Millis(until)));
    rig.tick(until);
    let again = rig.take_runs();
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].time_limit_secs, 30);

    let (mut rig, long, normal) = world();
    rig.busy(&normal[0]);
    assert!(rig.runs.is_empty(), "the normal runs wait");
    rig.finish(&long);
    let next = rig.take_runs();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].time_limit_secs, 30);
}

#[test]
fn a_long_pause_wakes_by_itself() {
    let mut rig = deep_rig(spec());
    let a = rig.open("/work/a");
    rig.panels(&a, &[("x", "deep@1/slow", NONE)]);
    rig.approve_all();
    let first = rig.take_runs().remove(0);
    rig.now = 5_000;
    // Refused, and refused again after a newer request replaced it.
    let mut run = first;
    for superseded in [false, true] {
        let mut generation = run.generation;
        if superseded {
            generation = rig.refresh(&a, "x").unwrap();
            assert!(rig.runs.is_empty(), "its place isn't free yet");
        }
        rig.busy(&run);
        assert!(rig.runs.is_empty());
        let until = rig.now + 1_000;
        assert_eq!(rig.sched.next_deadline(), Some(Millis(until)));
        rig.tick(until - 1);
        assert!(rig.runs.is_empty());
        rig.tick(until);
        run = rig.take_runs().remove(0);
        assert_eq!(run.generation, generation);
    }

    // The same for a window's own run, replaced by its next selection.
    let mut s = SelectionRig::new(spec(), DependentCacheLimits::default());
    let manifest = SELECTION_PLUGIN.replace(
        r#""primary":{"title":"Detail","#,
        r#""primary":{"title":"Detail","time_limit_secs":30,"#,
    );
    install_focus_manifest(&s.rig.trust, &manifest, LOADER, DETAIL);
    s.rig.sync_trust();
    s.rig.sched.connect_selection(A);
    let space = s.load("/work/a", &[("prs", "prs"), ("detail", "primary")]);
    s.finish_setters();
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(1)))]);
    let old = s.only_run();
    assert_eq!(old.time_limit_secs, 30);
    s.turn(&space, vec![(A, "picked_pr", gesture(picked_pr(2)))]);
    assert!(s.rig.runs.is_empty());
    s.rig.busy(&old);
    assert!(s.rig.runs.is_empty(), "the place is still taken");
    let until = s.rig.now + 1_000;
    assert_eq!(s.rig.sched.next_deadline(), Some(Millis(until)));
    s.rig.tick(until);
    assert_eq!(run_state(&s.only_run()).0, &pr_state(2));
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
    settings.limits.results_max_bytes =
        (EMPTY_ISSUES.len() + 40 + shared_base_input_len(1, false)) * 2;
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
    let text = format!("{EMPTY_ISSUES}{}", " ".repeat(40));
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
    rig.finish_with(&runs[0], ok_result(EMPTY_ISSUES, 70));
    let mut unreadable = ok_result(EMPTY_ISSUES, 80);
    unreadable.as_of_unix_ms = None;
    rig.finish_with(&runs[1], unreadable);

    let first = rig.sched.last_good(&a, &runs[0].panel).unwrap();
    let second = rig.sched.last_good(&a, &runs[1].panel).unwrap();
    assert_eq!((first.result_id, second.result_id), (1, 2));
    assert_eq!((first.as_of_unix_ms, second.as_of_unix_ms), (70, 80));
    assert_eq!(first.descriptor_hash, first.descriptor.hash());
    assert_eq!(first.descriptor_hash.len(), 64);
    assert_eq!(first.descriptor.name(), "combine/issue@1");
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
    rig.finish_with(&run, ok_result(EMPTY_ISSUES, 77));
    assert_eq!(rig.sched.take_wire_changes(), std::slice::from_ref(&a));
    let done = &rig.sched.announcements(&a)["p"];
    assert_eq!(done.state, PanelState::Validated);
    let result = done.result.as_ref().unwrap();
    assert_eq!(
        (result.result_id, result.bytes),
        (1, EMPTY_ISSUES.len() as u64)
    );
    assert_eq!((result.records, result.errors), (0, 0));
    assert_eq!(result.record_type, "combine/issue@1");
    assert_eq!((result.as_of_unix_ms, result.finished_unix_ms), (77, 77));
    assert!(!result.records_capped && !result.failed);

    // A newer target withdraws freshness while keeping the old draw. Ticks add no push.
    rig.tick(2_000);
    rig.refresh(&a, "p").unwrap();
    assert_eq!(rig.sched.take_wire_changes(), std::slice::from_ref(&a));
    assert!(
        !rig.sched.announcements(&a)["p"]
            .result
            .as_ref()
            .unwrap()
            .fresh_publication
    );
    rig.tick(3_000);
    assert!(rig.sched.take_wire_changes().is_empty());
    rig.finish_with(&rig.runs[0].clone(), ok_result(EMPTY_ISSUES, 90));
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
    settings.limits.results_max_bytes = EMPTY_ISSUES.len() + 60 + shared_base_input_len(1, false);
    let mut rig = Rig::new(settings);
    let b = rig.open("/work/b");
    let c = rig.open("/work/c");
    rig.panels(&b, &[("p", "jira@1/list", NONE)]);
    rig.panels(&c, &[("q", "jira@1/list", NONE)]);
    rig.approve_all();
    let runs = rig.take_runs();
    let text = format!("{EMPTY_ISSUES}{}", " ".repeat(60));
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
    let trigger = order
        .trigger
        .as_ref()
        .expect("an event run carries its event");
    let event = rig.bus.event(&a, trigger.cursor.seq).unwrap();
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
    let event = rig.head(&a).unwrap();
    rig.pull();
    assert!(rig.status(&a, "e").run.unwrap().queued);
    rig.refresh(&a, "e").unwrap();
    rig.finish(&held);
    let order = rig.take_runs().remove(0);
    assert_eq!(order.panel, "e");
    assert_eq!(order.trigger.unwrap().cursor, event);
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
    let through = rig.head(&a);
    rig.finish(&third);
    let last = rig.status(&a, "e").run.unwrap().last.unwrap();
    assert_eq!(last.event, None);
    assert_eq!(last.recent_through, through);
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
                // A cancellation can precede a terminal reply in this same input batch.
                // Its ticket must have been in flight, and may be withdrawn only once.
                SchedulerEffect::Cancel(ticket) => {
                    if !tickets_before.contains(&ticket)
                        && !rig.runs.iter().any(|order| order.ticket == ticket)
                    {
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
    assert!(order.generation > first.generation);
    assert_eq!(generation(&rig, &a, "e"), order.generation);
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
fn events_while_a_projection_is_in_flight_are_shown_by_one_more_after_it() {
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
    // However long it takes, the one in flight isn't overtaken.
    rig.now = 60_000;
    assert_eq!(rig.sched.next_deadline(), None);
    rig.tick(rig.now);
    assert!(rig.projects.is_empty());
    rig.project(&first);
    assert!(rig.sched.last_good(&a, "e").is_some(), "its result is kept");
    rig.tick(rig.now);
    let more = rig.take_projects();
    assert_eq!(more.len(), 1, "one for both");
    assert_eq!(dropped(&rig, &a, "e"), 0);
    rig.project(&more[0]);
    assert_eq!(rig.sched.last_good(&a, "e").unwrap().records, Some(2));
    assert_eq!(rig.sched.next_deadline(), None, "nothing is left out");
    rig.now += 1;
    rig.finished(&a);
    rig.pull();
    assert_eq!(rig.take_projects().len(), 1);
}

#[test]
fn a_flood_of_events_orders_one_follow_up_a_gap() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    events_panel(&mut rig, &a, "agent/build", NONE);
    let first = rig.take_projects().remove(0);
    rig.project(&first);
    let start = 10_000;
    let mut orders = 0;
    for at in (start..start + 5 * EVENT_RUN_GAP_MS).step_by(100) {
        rig.now = at;
        rig.emit(&a, "agent/build", r#"{"n":1}"#);
        rig.pull();
        rig.tick(rig.now);
        for order in rig.take_projects() {
            orders += 1;
            rig.project(&order);
        }
    }
    assert_eq!(orders, 5);
    rig.now = start + 5 * EVENT_RUN_GAP_MS;
    rig.tick(rig.now);
    assert_eq!(rig.take_projects().len(), 1, "and one for the last");
    assert_eq!(rig.sched.next_deadline(), None);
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
    assert!(
        replacement.generation > old.generation,
        "a replacement never reuses the previous target generation"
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
fn agent_events_in_the_gap_after_a_projection_wait_for_its_end() {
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
    assert_eq!(dropped(&rig, &a, "e"), 0, "it shows the agent's too");
}

#[test]
fn a_projection_asked_for_shows_the_dropped_events_and_none_follows() {
    let mut rig = Rig::new(spec());
    let a = rig.open("/work/a");
    events_panel(&mut rig, &a, "agent/build", NONE);
    let first = rig.take_projects().remove(0);
    rig.project(&first);
    for at in [10_000, 10_500] {
        rig.now = at;
        rig.emit(&a, "agent/build", r#"{"n":1}"#);
        rig.pull();
        for order in rig.take_projects() {
            rig.project(&order);
        }
    }
    assert_eq!(
        rig.sched.next_deadline(),
        Some(Millis(10_000 + EVENT_RUN_GAP_MS))
    );
    rig.refresh(&a, "e").unwrap();
    let order = rig.take_projects().remove(0);
    rig.project(&order);
    assert_eq!(rig.sched.last_good(&a, "e").unwrap().records, Some(2));
    assert_eq!(rig.sched.next_deadline(), None);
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

fn changes_key(panel: &str) -> ChangesKey {
    ChangesKey {
        space: SpaceId("/s".to_owned()),
        panel: panel.to_owned(),
    }
}

fn print_of(text: &str) -> Result<Fingerprint, ChangesError> {
    Ok(Fingerprint(text.to_owned()))
}

/// What a check ends with when it did not fail.
fn checked(panels: &[&str]) -> Ended {
    Ended::Checked {
        stale: panels.iter().map(|panel| changes_key(panel)).collect(),
        news: false,
    }
}

fn watch(jobs: &mut ChangeJobs, panels: &[(&str, bool)], at: u64) {
    let panels = panels
        .iter()
        .map(|(panel, watched)| (changes_key(panel), ChangesTarget::default(), *watched));
    jobs.panels(panels, Millis(at));
}

fn check_at(jobs: &mut ChangeJobs, at: u64) -> JobTicket {
    match jobs.next(Millis(at)) {
        Some(ChangeJob::Check { ticket, .. }) => ticket,
        other => panic!("a check, not {other:?}"),
    }
}

/// Orders a read for `panel` and ends it; true if it failed in a new way.
fn read(
    jobs: &mut ChangeJobs,
    panel: &str,
    result: Result<Fingerprint, ChangesError>,
    at: u64,
) -> bool {
    let run = RunTicket(at);
    jobs.order_read(run, changes_key(panel), ChangesTarget::default(), true);
    let Some(ChangeJob::Read { ticket, .. }) = jobs.next(Millis(at)) else {
        panic!("a read");
    };
    let Ended::Read {
        fate: ReadFate::Publish,
        news,
        ..
    } = jobs.finished(ticket, result, Millis(at))
    else {
        panic!("a published read");
    };
    news
}

/// Runs the next check at its time; true if it asks for `a` to be read.
fn stale(jobs: &mut ChangeJobs, result: Result<Fingerprint, ChangesError>, at: &mut u64) -> bool {
    *at = jobs.next_deadline().unwrap().0;
    let check = check_at(jobs, *at);
    matches!(
        jobs.finished(check, result, Millis(*at)),
        Ended::Checked { stale, .. } if stale == [changes_key("a")]
    )
}

#[test]
fn checks_run_only_while_watched() {
    let mut jobs = ChangeJobs::default();
    assert_eq!(jobs.next(Millis(0)), None);
    watch(&mut jobs, &[("a", true), ("b", true)], 0);
    let first = check_at(&mut jobs, 0);
    // One job at a time, and one check for both panels of the folder.
    assert_eq!(jobs.next(Millis(0)), None);
    assert_eq!(jobs.next_deadline(), None);
    assert_eq!(
        jobs.finished(first, print_of("1"), Millis(10)),
        checked(&["a", "b"])
    );
    assert_eq!(jobs.next(Millis(10)), None);

    let second = check_at(&mut jobs, 3_000);
    watch(&mut jobs, &[("a", false), ("b", false)], 3_000);
    assert_eq!(jobs.cancelled(), Some(second));
    // The place is taken until the git has ended.
    watch(&mut jobs, &[("a", true), ("b", false)], 3_005);
    assert_eq!(jobs.next(Millis(3_005)), None);
    assert_eq!(
        jobs.finished(second, print_of("2"), Millis(3_010)),
        checked(&[])
    );
    assert_eq!(
        jobs.finished(first, print_of("2"), Millis(3_010)),
        Ended::Stale
    );
    // Watched again: due at once.
    assert_eq!(jobs.next_deadline(), Some(Millis(3_005)));
}

#[test]
fn checks_space_themselves_by_cost() {
    for (took, wait) in [(10, 2_000), (500, 15_000), (30_000, 300_000)] {
        let mut jobs = ChangeJobs::default();
        watch(&mut jobs, &[("a", true)], 0);
        let check = check_at(&mut jobs, 0);
        jobs.finished(check, print_of("1"), Millis(took));
        assert_eq!(jobs.next_deadline(), Some(Millis(took + wait)), "{took}");
    }
}

#[test]
fn a_failed_read_is_tried_again() {
    let mut jobs = ChangeJobs::default();
    watch(&mut jobs, &[("a", true)], 0);
    let mut at = 0;
    // A change is unseen until a read ends, however often it is found.
    assert!(stale(&mut jobs, print_of("1"), &mut at));
    assert!(stale(&mut jobs, print_of("1"), &mut at));
    read(&mut jobs, "a", print_of("1"), at);
    assert!(!stale(&mut jobs, print_of("1"), &mut at));
    // The same failure of a check is shown once.
    assert!(stale(&mut jobs, Err(ChangesError::NoRepository), &mut at));
    read(&mut jobs, "a", Err(ChangesError::NoRepository), at);
    assert!(!stale(&mut jobs, Err(ChangesError::NoRepository), &mut at));
    assert!(stale(&mut jobs, print_of("1"), &mut at));
}

#[test]
fn a_read_that_keeps_failing_is_asked_for_less_often() {
    let mut jobs = ChangeJobs::default();
    watch(&mut jobs, &[("a", true)], 0);
    let mut at = 0;
    assert!(stale(&mut jobs, print_of("1"), &mut at));
    let mut waits = Vec::new();
    for attempt in 0..4 {
        let failed = at;
        let news = read(&mut jobs, "a", Err(ChangesError::TookTooLong), at);
        assert_eq!(news, attempt == 0);
        while !stale(&mut jobs, print_of("1"), &mut at) {}
        waits.push(at - failed);
    }
    assert_eq!(waits, [2_000, 4_000, 8_000, 16_000]);

    // A change to the folder is read at once, and so is a panel someone comes back to.
    read(&mut jobs, "a", Err(ChangesError::TookTooLong), at);
    assert!(stale(&mut jobs, print_of("2"), &mut at));
    // The old wait is over with it, also when that read couldn't be ordered.
    assert!(stale(&mut jobs, print_of("2"), &mut at));
    read(&mut jobs, "a", Err(ChangesError::TookTooLong), at);
    watch(&mut jobs, &[("a", false)], at);
    watch(&mut jobs, &[("a", true)], at + 1);
    assert!(stale(&mut jobs, print_of("2"), &mut at));
}

#[test]
fn a_read_cancelled_by_leaving_is_not_published_to_who_came_back() {
    let mut jobs = ChangeJobs::default();
    watch(&mut jobs, &[("a", true)], 0);
    jobs.order_read(
        RunTicket(1),
        changes_key("a"),
        ChangesTarget::default(),
        false,
    );
    let Some(ChangeJob::Read { ticket, .. }) = jobs.next(Millis(0)) else {
        panic!("a read");
    };
    watch(&mut jobs, &[("a", false)], 10);
    assert_eq!(jobs.cancelled(), Some(ticket));
    watch(&mut jobs, &[("a", true)], 20);
    assert_eq!(
        jobs.finished(ticket, Err(ChangesError::Cancelled), Millis(30)),
        Ended::Read {
            run: RunTicket(1),
            fate: ReadFate::Skip,
            news: false,
        }
    );
}

#[test]
fn another_spaces_check_goes_between_two_reads() {
    let mut jobs = ChangeJobs::default();
    let other = ChangesKey {
        space: SpaceId("/t".to_owned()),
        panel: "b".to_owned(),
    };
    jobs.panels(
        [
            (changes_key("a"), ChangesTarget::default(), true),
            (other.clone(), ChangesTarget::default(), true),
        ],
        Millis(0),
    );
    jobs.order_read(
        RunTicket(1),
        changes_key("a"),
        ChangesTarget::default(),
        false,
    );
    let Some(ChangeJob::Read { ticket, .. }) = jobs.next(Millis(0)) else {
        panic!("a read");
    };
    jobs.finished(ticket, print_of("1"), Millis(10));
    jobs.order_read(
        RunTicket(2),
        changes_key("a"),
        ChangesTarget::default(),
        false,
    );
    let Some(ChangeJob::Check { ticket, space, .. }) = jobs.next(Millis(10_000)) else {
        panic!("the other space's check");
    };
    assert_eq!(space, other.space);
    // It has its turn: a read a check asked for doesn't stop it.
    jobs.order_read(
        RunTicket(3),
        changes_key("a"),
        ChangesTarget::default(),
        false,
    );
    assert_eq!(jobs.cancelled(), None);
    jobs.finished(ticket, print_of("1"), Millis(10_010));
    assert!(matches!(
        jobs.next(Millis(20_000)),
        Some(ChangeJob::Read {
            run: RunTicket(2),
            ..
        })
    ));
}

#[test]
fn an_asked_read_goes_first_but_cannot_put_a_check_off_for_ever() {
    let mut jobs = ChangeJobs::default();
    let other = ChangesKey {
        space: SpaceId("/t".to_owned()),
        panel: "b".to_owned(),
    };
    jobs.panels(
        [
            (changes_key("a"), ChangesTarget::default(), true),
            (other.clone(), ChangesTarget::default(), true),
        ],
        Millis(0),
    );
    let mut run = 0;
    let mut ask = |jobs: &mut ChangeJobs| {
        run += 1;
        jobs.order_read(
            RunTicket(run),
            changes_key("a"),
            ChangesTarget::default(),
            true,
        );
    };
    let read = |jobs: &mut ChangeJobs, at| {
        let Some(ChangeJob::Read { ticket, .. }) = jobs.next(Millis(at)) else {
            panic!("a read at {at}");
        };
        jobs.finished(ticket, print_of("1"), Millis(at));
    };
    // Each time the other space's check has begun, a read is asked for and goes first.
    for at in [10_000, 20_000, 30_000] {
        let check = loop {
            match jobs.next(Millis(at)).unwrap() {
                ChangeJob::Check { ticket, space, .. } if space == other.space => break ticket,
                ChangeJob::Check { ticket, .. } => {
                    jobs.finished(ticket, print_of("1"), Millis(at));
                }
                job => panic!("{job:?}"),
            }
        };
        ask(&mut jobs);
        assert_eq!(jobs.cancelled(), Some(check));
        jobs.finished(check, Err(ChangesError::Cancelled), Millis(at));
        read(&mut jobs, at);
    }
    // Put off three times: it goes ahead of the next read, and is left to finish.
    ask(&mut jobs);
    let Some(ChangeJob::Check { space, .. }) = jobs.next(Millis(30_000)) else {
        panic!("the check put off");
    };
    assert_eq!(space, other.space);
    ask(&mut jobs);
    assert_eq!(jobs.cancelled(), None);
}

#[test]
fn a_check_does_not_hold_up_a_read_queued_behind_the_ordered_one() {
    let mut jobs = ChangeJobs::default();
    let other = ChangesKey {
        space: SpaceId("/t".to_owned()),
        panel: "b".to_owned(),
    };
    jobs.panels(
        [
            (changes_key("a"), ChangesTarget::default(), true),
            (other, ChangesTarget::default(), true),
        ],
        Millis(0),
    );
    jobs.order_read(
        RunTicket(1),
        changes_key("a"),
        ChangesTarget::default(),
        false,
    );
    let Some(ChangeJob::Read { ticket, .. }) = jobs.next(Millis(0)) else {
        panic!("a read");
    };
    jobs.finished(ticket, print_of("1"), Millis(10));
    jobs.order_read(
        RunTicket(2),
        changes_key("a"),
        ChangesTarget::default(),
        false,
    );
    let Some(ChangeJob::Check { ticket, .. }) = jobs.next(Millis(10_000)) else {
        panic!("the other space's check");
    };
    jobs.asked_behind(true);
    assert_eq!(jobs.cancelled(), Some(ticket));
    jobs.finished(ticket, Err(ChangesError::Cancelled), Millis(10_000));
    assert!(matches!(
        jobs.next(Millis(10_000)),
        Some(ChangeJob::Read {
            run: RunTicket(2),
            ..
        })
    ));
}

#[test]
fn a_check_put_off_three_times_is_not_passed_again() {
    let key = |space: &str, panel: &str| ChangesKey {
        space: SpaceId(space.to_owned()),
        panel: panel.to_owned(),
    };
    let mut jobs = ChangeJobs::default();
    let panels = |jobs: &mut ChangeJobs, list: &[(&str, &str)], at| {
        let list = list
            .iter()
            .map(|(space, panel)| (key(space, panel), ChangesTarget::default(), true));
        jobs.panels(list, Millis(at));
    };
    let check = |jobs: &mut ChangeJobs, at| {
        let Some(ChangeJob::Check { ticket, space, .. }) = jobs.next(Millis(at)) else {
            panic!("a check at {at}");
        };
        jobs.finished(ticket, print_of("1"), Millis(at));
        space.0
    };
    let mut run = 0;
    let mut read = |jobs: &mut ChangeJobs, at| {
        run += 1;
        jobs.order_read(
            RunTicket(run),
            key("/s", "a"),
            ChangesTarget::default(),
            true,
        );
        let Some(ChangeJob::Read { ticket, .. }) = jobs.next(Millis(at)) else {
            panic!("a read at {at}");
        };
        jobs.finished(ticket, print_of("1"), Millis(at));
    };
    panels(&mut jobs, &[("/s", "a"), ("/t", "b"), ("/u", "c")], 0);
    for _ in 0..3 {
        check(&mut jobs, 0);
    }
    for _ in 0..3 {
        read(&mut jobs, 10_000);
    }
    // A folder newly watched doesn't go ahead of those put off, idle as the lane is.
    let all = [("/s", "a"), ("/t", "b"), ("/u", "c"), ("/v", "d")];
    panels(&mut jobs, &all, 10_000);
    assert_eq!(check(&mut jobs, 10_000), "/t");
    // Both of two put off go before the next read, also with no read just ended.
    jobs.order_read(RunTicket(9), key("/s", "a"), ChangesTarget::default(), true);
    assert_eq!(check(&mut jobs, 10_000), "/u");
    assert!(matches!(
        jobs.next(Millis(10_000)),
        Some(ChangeJob::Read {
            run: RunTicket(9),
            ..
        })
    ));
}

/// A xorshift generator: the same seed gives the same order of events.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides) as usize
    }
}

#[test]
fn a_look_at_a_file_takes_turns_with_checks_and_reads() {
    fn look_at(jobs: &mut ChangeJobs, at: u64) -> (JobTicket, BaseTicket) {
        match jobs.next(Millis(at)) {
            Some(ChangeJob::Base { ticket, base }) => (ticket, base),
            other => panic!("no look at a file: {other:?}"),
        }
    }
    let mut jobs = ChangeJobs::default();
    watch(&mut jobs, &[("a", true)], 0);
    let check = check_at(&mut jobs, 0);
    for file in 1..=5 {
        jobs.order_base(BaseTicket(file));
    }
    // The running check goes on, and nothing starts beside it.
    assert_eq!((jobs.cancelled(), jobs.next_deadline()), (None, None));
    assert_eq!(jobs.next(Millis(0)), None);
    jobs.finished(check, Ok(Fingerprint("1".into())), Millis(0));

    assert_eq!(jobs.next_deadline(), Some(Millis(0)));
    let (first, base) = look_at(&mut jobs, 0);
    assert_eq!(base, BaseTicket(1));
    assert_eq!(jobs.next(Millis(0)), None);
    assert_eq!(jobs.base_finished(first), Some(BaseTicket(1)));
    assert_eq!(jobs.base_finished(first), None);
    // Nothing else is due, so another look follows at once; then a due check has its turn.
    let (second, _) = look_at(&mut jobs, 0);
    assert_eq!(jobs.base_finished(second), Some(BaseTicket(2)));
    let check = check_at(&mut jobs, 10_000);
    jobs.finished(check, Ok(Fingerprint("1".into())), Millis(10_000));

    // One nobody waits for doesn't start, and a running one is stopped and gives nothing.
    jobs.withdraw_base(BaseTicket(3));
    let (fourth, base) = look_at(&mut jobs, 10_000);
    assert_eq!((base, jobs.cancelled()), (BaseTicket(4), None));
    jobs.withdraw_base(BaseTicket(4));
    assert_eq!(jobs.cancelled(), Some(fourth));
    assert_eq!(jobs.next(Millis(10_000)), None);
    assert_eq!(jobs.base_finished(fourth), None);
    let (fifth, base) = look_at(&mut jobs, 10_000);
    assert_eq!(base, BaseTicket(5));
    assert_eq!(jobs.base_finished(fifth), Some(BaseTicket(5)));
}

#[test]
fn a_count_makes_way_for_everything_else() {
    fn count_at(jobs: &mut ChangeJobs, at: u64) -> (JobTicket, CountTicket) {
        match jobs.next(Millis(at)) {
            Some(ChangeJob::Count { ticket, count }) => (ticket, count),
            other => panic!("no count: {other:?}"),
        }
    }
    let target = ChangesTarget::default;
    let mut jobs = ChangeJobs::default();
    jobs.order_count(CountTicket(1));
    jobs.order_count(CountTicket(2));
    jobs.order_count(CountTicket(3));
    watch(&mut jobs, &[("a", true)], 0);
    // What is due goes first, and one job runs at a time.
    let check = check_at(&mut jobs, 0);
    assert_eq!(jobs.next(Millis(0)), None);
    jobs.finished(check, Ok(Fingerprint("1".into())), Millis(0));
    assert_eq!(jobs.next_deadline(), Some(Millis(0)));
    let (running, count) = count_at(&mut jobs, 0);
    assert_eq!((count, jobs.cancelled()), (CountTicket(1), None));

    // A read stops it, runs once its git has ended, and the count waits behind the others.
    jobs.order_read(RunTicket(1), changes_key("a"), target(), false);
    assert_eq!(jobs.cancelled(), Some(running));
    assert_eq!(jobs.next(Millis(0)), None);
    assert_eq!(jobs.count_finished(running), CountFate::Again);
    assert_eq!(jobs.count_finished(running), CountFate::Drop);
    let Some(ChangeJob::Read { ticket, .. }) = jobs.next(Millis(0)) else {
        panic!("a read");
    };
    jobs.finished(ticket, print_of("1"), Millis(10));
    let (running, count) = count_at(&mut jobs, 10);
    assert_eq!(count, CountTicket(2));

    // So does a look someone waits for.
    jobs.order_base(BaseTicket(1));
    assert_eq!(jobs.count_finished(running), CountFate::Again);
    let Some(ChangeJob::Base { ticket, .. }) = jobs.next(Millis(10)) else {
        panic!("a look");
    };
    assert_eq!(jobs.base_finished(ticket), Some(BaseTicket(1)));

    // One nobody waits for any more is stopped, or never starts.
    let (running, count) = count_at(&mut jobs, 10);
    assert_eq!(count, CountTicket(3));
    jobs.withdraw_count(CountTicket(3));
    jobs.withdraw_count(CountTicket(1));
    assert_eq!(jobs.cancelled(), Some(running));
    jobs.order_base(BaseTicket(2));
    assert_eq!(jobs.count_finished(running), CountFate::Drop);
    let Some(ChangeJob::Base { ticket, .. }) = jobs.next(Millis(10)) else {
        panic!("a look");
    };
    assert_eq!(jobs.base_finished(ticket), Some(BaseTicket(2)));
    let (running, count) = count_at(&mut jobs, 10);
    assert_eq!(count, CountTicket(2));
    assert_eq!(
        jobs.count_finished(running),
        CountFate::Answer(CountTicket(2))
    );
    // The folder's checks went on as they were.
    assert_eq!(jobs.next(Millis(10)), None);
    check_at(&mut jobs, 10_000);
}

#[test]
fn a_slow_count_holds_up_no_other_menu_and_ends() {
    // Two menus ask for their lists in turn, one every 2.5 s. The first one's count takes 4.5 s,
    // each of the other's 0.1 s.
    const SLOW: CountTicket = CountTicket(0);
    let mut jobs = ChangeJobs::default();
    jobs.order_count(SLOW);
    jobs.order_count(CountTicket(1));
    let mut running: Option<(ChangeJob, u64)> = None;
    let (mut slow, mut quick) = (None, 0);
    for now in (0..60_000).step_by(100) {
        if now % 2_500 == 0 {
            jobs.order_base(BaseTicket(now));
        }
        let stopped = jobs.cancelled().is_some();
        if let Some((job, _)) = running.take_if(|(_, ends)| *ends <= now || stopped) {
            match job {
                ChangeJob::Base { ticket, .. } => {
                    jobs.base_finished(ticket);
                }
                ChangeJob::Count { ticket, .. } => match jobs.count_finished(ticket) {
                    CountFate::Answer(SLOW) => slow = Some(now),
                    CountFate::Answer(CountTicket(last)) => {
                        quick += 1;
                        jobs.order_count(CountTicket(last + 1));
                    }
                    _ => {}
                },
                other => panic!("{other:?}"),
            }
        }
        if running.is_none() {
            running = jobs.next(Millis(now)).map(|job| {
                let slow = matches!(job, ChangeJob::Count { count: SLOW, .. });
                (job, now + if slow { 4_500 } else { 100 })
            });
        }
    }
    assert!(slow.is_some_and(|at| at < 30_000), "{slow:?}");
    assert!(quick > 100, "{quick}");
}

#[test]
fn a_read_stops_a_count_however_often_it_was_put_off() {
    let mut jobs = ChangeJobs::default();
    jobs.order_count(CountTicket(1));
    watch(&mut jobs, &[("a", true)], 0);
    let check = check_at(&mut jobs, 0);
    jobs.finished(check, Ok(Fingerprint("1".into())), Millis(0));
    for run in 0..10 {
        let Some(ChangeJob::Count { ticket, .. }) = jobs.next(Millis(0)) else {
            panic!("a count");
        };
        jobs.order_read(
            RunTicket(run),
            changes_key("a"),
            ChangesTarget::default(),
            true,
        );
        assert_eq!(jobs.cancelled(), Some(ticket), "{run}");
        assert_eq!(jobs.count_finished(ticket), CountFate::Again);
        let Some(ChangeJob::Read { ticket, .. }) = jobs.next(Millis(0)) else {
            panic!("a read");
        };
        jobs.finished(ticket, print_of("1"), Millis(0));
    }
}

#[test]
fn worktrees_of_one_space_have_their_own_checks() {
    let at = |worktree: &str| ChangesTarget {
        worktree: Some(worktree.to_owned()),
        base: None,
    };
    let mut jobs = ChangeJobs::default();
    let panels = |jobs: &mut ChangeJobs, b: ChangesTarget, now| {
        jobs.panels(
            [
                (changes_key("a"), at("/w/1"), true),
                (changes_key("b"), b, true),
                (changes_key("c"), ChangesTarget::default(), false),
            ],
            Millis(now),
        );
    };
    let check = |jobs: &mut ChangeJobs, now| match jobs.next(Millis(now)) {
        Some(ChangeJob::Check { ticket, target, .. }) => {
            jobs.finished(ticket, print_of("1"), Millis(now));
            target.worktree
        }
        other => panic!("no check: {other:?}"),
    };
    panels(&mut jobs, at("/w/2"), 0);
    let mut seen = [check(&mut jobs, 0), check(&mut jobs, 0)];
    seen.sort();
    assert_eq!(seen, [Some("/w/1".to_owned()), Some("/w/2".to_owned())]);
    // Nothing shows the space's folder, so it isn't looked at.
    assert_eq!(jobs.next(Millis(0)), None);
    // The other panel shows the same one now: one check, and none of the one it showed.
    panels(&mut jobs, at("/w/1"), 10_000);
    assert_eq!(check(&mut jobs, 10_000).as_deref(), Some("/w/1"));
    assert_eq!(jobs.next(Millis(10_000)), None);
}

/// What the server and the scheduler do around [`ChangeJobs`], over a made-up disk.
struct ModelPanel {
    space: usize,
    base: usize,
    watched: bool,
    /// The scheduler holds a read of it that it hasn't dispatched.
    queued: bool,
    /// Someone waits for that read.
    asked: bool,
    /// Pages of it are being fetched.
    paging: bool,
    /// The base and the state of the folder its result came from.
    shown: Option<(usize, Result<u64, ()>)>,
}

/// The scheduler's one place for a local read.
struct Ordered {
    run: RunTicket,
    panel: usize,
    base: usize,
    withdrawn: bool,
    watched: bool,
    asked: bool,
    started: bool,
}

struct Git {
    ticket: JobTicket,
    read: bool,
    space: usize,
    base: usize,
    saw: u64,
}

struct Model {
    jobs: ChangeJobs,
    dice: Dice,
    now: u64,
    panels: Vec<ModelPanel>,
    /// The state of each space's folder against each base.
    disk: [[u64; 2]; 2],
    /// Spaces whose files are being read again.
    rereading: [bool; 2],
    ordered: Option<Ordered>,
    git: Option<Git>,
    failing: bool,
    runs: u64,
    /// The reads started since each folder was last checked or read.
    put_off: [[u32; 2]; 2],
    /// A check was cancelled for an asked read, which the next job is to be.
    read_next: bool,
}

const MODEL_BASES: [Option<&str>; 2] = [None, Some("main")];

impl Model {
    fn new(seed: u64) -> Model {
        let panels = (0..5)
            .map(|at| ModelPanel {
                space: at % 2,
                base: at / 4,
                watched: false,
                queued: true,
                asked: true,
                paging: false,
                shown: None,
            })
            .collect();
        Model {
            jobs: ChangeJobs::default(),
            dice: Dice(seed * 0x9E37_79B9 + 1),
            now: 0,
            panels,
            disk: [[1; 2]; 2],
            rereading: [false; 2],
            ordered: None,
            git: None,
            failing: false,
            runs: 0,
            put_off: [[0; 2]; 2],
            read_next: false,
        }
    }

    fn key(&self, panel: usize) -> ChangesKey {
        ChangesKey {
            space: SpaceId(format!("/{}", self.panels[panel].space)),
            panel: panel.to_string(),
        }
    }

    fn index(key: &ChangesKey) -> usize {
        key.panel.parse().unwrap()
    }

    /// As the server does it: the scheduler dispatches, the jobs are synced, and again while a
    /// read was given back.
    fn settle(&mut self) {
        loop {
            self.dispatch();
            if !self.sync() {
                break;
            }
        }
    }

    fn sync(&mut self) -> bool {
        let now = Millis(self.now);
        let list: Vec<_> = (0..self.panels.len())
            .filter(|at| !self.rereading[self.panels[*at].space])
            .map(|at| {
                let panel = &self.panels[at];
                let base = BaseName::parse(MODEL_BASES[panel.base].unwrap_or("")).unwrap();
                (
                    self.key(at),
                    ChangesTarget {
                        worktree: None,
                        base,
                    },
                    panel.watched,
                )
            })
            .collect();
        self.jobs.panels(list, now);
        let behind = self.asked_behind();
        self.jobs.asked_behind(behind);
        if let Some(ordered) = &mut self.ordered {
            ordered.watched |= self.panels[ordered.panel].watched;
            if ordered.withdrawn {
                self.jobs.withdraw(ordered.run);
            }
        }
        let mut gave_back = false;
        while let Some(job) = self.jobs.next(now) {
            match job {
                ChangeJob::Check {
                    ticket,
                    space,
                    target,
                } => {
                    assert!(self.git.is_none(), "two git jobs");
                    let space: usize = space.0[1..].parse().unwrap();
                    let base = usize::from(target.base.is_some());
                    assert!(self.folder_watched(space, base), "an unwatched check");
                    assert!(
                        !self.read_next || self.put_off[space][base] >= 3,
                        "a check ahead of an asked read"
                    );
                    assert!(
                        self.ordered.is_some()
                            || self
                                .panels
                                .iter()
                                .all(|panel| !panel.queued || self.rereading[panel.space]),
                        "a check ahead of a read the scheduler can dispatch"
                    );
                    self.start(ticket, false, space, base);
                }
                ChangeJob::Read { ticket, run } => {
                    assert!(self.git.is_none(), "two git jobs");
                    let ordered = self.ordered.as_ref().unwrap();
                    assert_eq!(ordered.run, run);
                    assert!(!ordered.withdrawn, "a withdrawn read starts");
                    self.ordered.as_mut().unwrap().started = true;
                    self.read_next = false;
                    for count in self.put_off.iter_mut().flatten() {
                        *count += 1;
                    }
                    let ordered = self.ordered.as_ref().unwrap();
                    let space = self.panels[ordered.panel].space;
                    self.start(ticket, true, space, ordered.base);
                }
                ChangeJob::Base { .. } | ChangeJob::Count { .. } => {
                    unreachable!("no look at a file or count was ordered")
                }
                ChangeJob::Abandon { run, fate } => {
                    self.give_back(run, fate);
                    gave_back = true;
                    break;
                }
            }
        }
        self.check_cancellation();
        gave_back
    }

    fn start(&mut self, ticket: JobTicket, read: bool, space: usize, base: usize) {
        self.git = Some(Git {
            ticket,
            read,
            space,
            base,
            saw: self.disk[space][base],
        });
    }

    fn folder_watched(&self, space: usize, base: usize) -> bool {
        !self.rereading[space]
            && self
                .panels
                .iter()
                .any(|panel| panel.watched && panel.space == space && panel.base == base)
    }

    fn asked_behind(&self) -> bool {
        self.panels
            .iter()
            .any(|panel| panel.queued && panel.asked && !self.rereading[panel.space])
    }

    /// Git nobody waits for is being stopped.
    fn check_cancellation(&self) {
        let Some(git) = &self.git else {
            return;
        };
        let wanted = if git.read {
            let ordered = self.ordered.as_ref().unwrap();
            !ordered.withdrawn && (!ordered.watched || self.panels[ordered.panel].watched)
        } else {
            self.folder_watched(git.space, git.base)
        };
        if !wanted {
            assert_eq!(self.jobs.cancelled(), Some(git.ticket), "not cancelled");
        }
        // Only a check put off too often holds up a read someone waits for.
        let held_up = self
            .ordered
            .as_ref()
            .is_some_and(|read| !read.started && (read.asked || self.asked_behind()));
        if !git.read && held_up && self.jobs.cancelled() != Some(git.ticket) {
            assert!(
                self.put_off[git.space][git.base] >= 3,
                "a check holds up an asked read"
            );
        }
    }

    /// The scheduler dispatches a queued read while its local place is free.
    fn dispatch(&mut self) {
        if self.ordered.is_some() {
            return;
        }
        let ready: Vec<usize> = (0..self.panels.len())
            .filter(|at| {
                let panel = &self.panels[*at];
                panel.queued && !self.rereading[panel.space]
            })
            .collect();
        if ready.is_empty() {
            return;
        }
        let panel = ready[self.dice.roll(ready.len() as u64)];
        self.panels[panel].queued = false;
        self.runs += 1;
        let run = RunTicket(self.runs);
        let base = self.panels[panel].base;
        self.ordered = Some(Ordered {
            run,
            panel,
            base,
            withdrawn: false,
            watched: self.panels[panel].watched,
            asked: self.panels[panel].asked,
            started: false,
        });
        let name = BaseName::parse(MODEL_BASES[base].unwrap_or("")).unwrap();
        let asked = self.panels[panel].asked;
        let running = self.git.as_ref().filter(|git| !git.read);
        let check = running.map(|git| (git.ticket, git.space, git.base));
        let target = ChangesTarget {
            worktree: None,
            base: name,
        };
        self.jobs.order_read(run, self.key(panel), target, asked);
        if let Some((ticket, space, base)) = check.filter(|_| asked) {
            if self.jobs.cancelled() != Some(ticket) {
                assert!(self.put_off[space][base] >= 3, "an asked read waits");
            }
        }
    }

    fn give_back(&mut self, run: RunTicket, fate: ReadFate) {
        self.read_next = false;
        let ordered = self.ordered.take().unwrap();
        assert_eq!(ordered.run, run);
        if fate == ReadFate::Skip {
            self.panels[ordered.panel].queued = true;
        }
    }

    fn end_git(&mut self) {
        let Some(git) = self.git.take() else {
            return;
        };
        // A cancelled git may still have finished.
        let stopped = self.jobs.cancelled() == Some(git.ticket) && self.dice.roll(2) == 0;
        let result = if stopped {
            Err(ChangesError::Cancelled)
        } else if self.failing {
            Err(ChangesError::TookTooLong)
        } else {
            print_of(&git.saw.to_string())
        };
        let ok = result.is_ok();
        let cancelled = self.jobs.cancelled() == Some(git.ticket);
        if !git.read {
            let behind = self.asked_behind();
            self.read_next = cancelled
                && self
                    .ordered
                    .as_ref()
                    .is_some_and(|read| !read.started && (read.asked || behind));
        }
        if !cancelled {
            self.put_off[git.space][git.base] = 0;
        }
        match self.jobs.finished(git.ticket, result, Millis(self.now)) {
            Ended::Stale => panic!("the running job's ticket is stale"),
            Ended::Checked { stale, .. } => {
                assert!(!git.read);
                for key in stale {
                    self.refresh_changed(Model::index(&key));
                }
            }
            Ended::Read { run, fate, .. } => {
                assert!(git.read);
                if fate != ReadFate::Publish {
                    self.give_back(run, fate);
                    return;
                }
                let ordered = self.ordered.take().unwrap();
                assert_eq!((ordered.run, ordered.withdrawn), (run, false));
                let saw = if ok { Ok(git.saw) } else { Err(()) };
                self.panels[ordered.panel].shown = Some((git.base, saw));
            }
        }
        assert_eq!(
            self.jobs
                .finished(git.ticket, Err(ChangesError::Cancelled), Millis(self.now)),
            Ended::Stale
        );
    }

    fn refresh_changed(&mut self, at: usize) {
        let reading = self.ordered.as_ref().is_some_and(|read| read.panel == at);
        let panel = &mut self.panels[at];
        if !reading && !panel.paging && !self.rereading[panel.space] && !panel.queued {
            panel.queued = true;
            panel.asked = false;
        }
    }

    fn withdraw(&mut self, panel: usize) {
        if let Some(ordered) = &mut self.ordered {
            if ordered.panel == panel && !ordered.withdrawn {
                ordered.withdrawn = true;
                self.panels[panel].queued = true;
                self.panels[panel].asked = true;
            }
        }
    }

    fn event(&mut self) {
        let panel = self.dice.roll(self.panels.len() as u64);
        let space = self.dice.roll(2);
        match self.dice.roll(11) {
            0 => self.disk[space][self.dice.roll(2)] += 1,
            1 => {
                let paging = !self.panels[panel].paging;
                self.panels[panel].paging = paging;
                // The pages have been let go.
                if !paging && self.dice.roll(2) == 0 {
                    let key = self.key(panel);
                    self.jobs.forget(&key, Millis(self.now));
                }
            }
            2 => {
                self.rereading[space] = !self.rereading[space];
                for at in 0..self.panels.len() {
                    if self.panels[at].space == space {
                        self.withdraw(at);
                    }
                }
            }
            3 => {
                self.panels[panel].base ^= 1;
                self.withdraw(panel);
                // The scheduler queues a read for some changes of the setting.
                if self.dice.roll(2) == 0 {
                    self.panels[panel].queued = true;
                    self.panels[panel].asked = true;
                }
            }
            4 | 5 => self.panels[panel].watched ^= true,
            6 => {
                self.panels[panel].queued = true;
                self.panels[panel].asked = true;
            }
            7 => self.failing = self.dice.roll(3) == 0,
            8 => self.now += [1, 100, 2_000, 60_000][self.dice.roll(4)],
            _ => self.end_git(),
        }
    }

    /// No more events, and git works.
    fn quiet(&mut self) {
        self.failing = false;
        self.rereading = [false; 2];
        for panel in &mut self.panels {
            panel.paging = false;
        }
        for _ in 0..1_500 {
            self.settle();
            self.now += 1;
            if self.git.is_some() {
                self.end_git();
            } else if let Some(due) = self.jobs.next_deadline() {
                self.now = self.now.max(due.0);
            }
        }
    }
}

#[test]
fn every_order_of_events_ends_up_showing_the_disk() {
    for seed in 0..600 {
        let mut model = Model::new(seed);
        for _ in 0..400 {
            model.event();
            model.settle();
        }
        model.quiet();
        for (at, panel) in model.panels.iter().enumerate() {
            if panel.watched {
                let disk = model.disk[panel.space][panel.base];
                assert_eq!(
                    panel.shown,
                    Some((panel.base, Ok(disk))),
                    "seed {seed} panel {at}"
                );
            }
        }
        for panel in &mut model.panels {
            panel.watched = false;
        }
        model.quiet();
        assert!(model.git.is_none(), "seed {seed}");
        assert_eq!(model.jobs.next_deadline(), None, "seed {seed}");
    }
}
