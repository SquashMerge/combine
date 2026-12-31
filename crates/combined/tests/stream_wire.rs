#![cfg(feature = "test-support")]
//! Streaming loaders over the running server: a watched panel's stream starts and stops with its
//! watchers, approval and trust, lines reach a watching client as `panel_result_append` pushes,
//! and nothing a line holds is written to a file. The processes are a `FakeStreamRunner`'s, the
//! `onLines` lane a `ScriptedLinesEngine`, and every scheduled loader run is held.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;
mod plugin_support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, DaemonMessage, ErrorCode, ErrorMessage, GetExecutionManifest, GetKind,
    GetPanelResult, PanelResult, PanelResultAppend, PanelResultReplace, PanelStreamState,
    RequestId, TermId, UnwatchLayout,
};
use combined::adapters::loader::{EngineShape, QuickJsLoaderEngine};
use combined::adapters::sources::McpBroker;
use combined::core::{SchedulerSettings, StreamLimits};
use combined::model::{parse_host_settings, Scope, SpaceId};
use combined::ports::{
    ApprovedMcp, LoaderEngine, LoaderEngineError, LoaderOutput, LoaderRequest, LoaderRun,
    McpAccess, McpExecution, McpFailure, McpResult, McpRunner, SettingsWatch, StreamEnd,
    StreamLine, StreamMode, StreamRequest, StreamSpec, Trace, TraceEntry, TraceKind, WallClock,
    UPDATE_RECORDS_MAX_BYTES,
};
use combined::testing::{
    approve_all, wait_until, FakeStreamRunner, FixedHostTrust, FixedSettings, HeldLoaderEngine,
    ScriptedLinesEngine, WireClient,
};
use mcp_era::Era;
use mcp_support::{cwd_caller, wire_options, McpWire};
use panel_support::{attach, watch_panels, PanelRig, PanelServerConfig, PausedClient, ANSWER_WAIT};
use plugin_support::{layout_names, log_result, LOADER, PLUGIN};
use serde_json::{json, Value};

const ENTRY: &str =
    r#"{"version":1,"cli":[{"label":"tail","program":"/usr/bin/tail","mode":"stream"}]}"#;
const QUIET: Duration = Duration::from_millis(500);
const READER_PLUGIN: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
 "capabilities":{"cli":["tail"]},"kinds":["detail","choice"],
 "panels":{"log":{"title":"Log","kind":"jira@1/detail","loader":"l.js"},
 "choices":{"title":"Choices","kind":"jira@1/choice","loader":"choices.js"}}}"#;
const READER_KIND: &str = r#"{"version":1,"title":"Log detail","record":"combine/log@1",
 "selection":{"reads":"picked"},"view":{}}"#;
const KIND_LOG_PLUGIN: &str = r#"{"version":1,"name":"jira","release":"1.0.0","capabilities":{"cli":["tail"]},
 "panels":{"log":{"title":"Log","kind":"logs@1/messages","loader":"l.js"}}}"#;
const LOG_KINDS: &str = r#"{"version":1,"name":"logs","release":"1.0.0","kinds":["messages"]}"#;
const LOG_KIND: &str = r#"{"version":1,"title":"Messages","record":"combine/log@1","view": {}}"#;

/// A server with a plugin panel `p` whose loader run is held, a stream entry and the fakes.
struct Rig {
    rig: PanelRig,
    trust: Arc<FixedHostTrust>,
    engine: HeldLoaderEngine,
    settings: Arc<FixedSettings>,
    runner: Arc<FakeStreamRunner>,
    lane: ScriptedLinesEngine,
    plugin_hash: String,
    client: WireClient,
    space: SpaceId,
    term: TermId,
    mcp: McpWire,
    panel: String,
    next_request: u64,
}

fn short_grace() -> StreamLimits {
    StreamLimits {
        watch_grace_ms: 150,
        ..StreamLimits::production()
    }
}

impl Rig {
    fn start(entries: &str, limits: StreamLimits) -> Rig {
        Self::start_with_plugin(
            entries,
            limits,
            &[("plugin.json", PLUGIN), ("l.js", LOADER)],
        )
    }

    fn start_with_plugin(entries: &str, limits: StreamLimits, files: &[(&str, &str)]) -> Rig {
        Self::start_with_scheduler(entries, limits, files, SchedulerSettings::production())
    }

    fn start_with_scheduler(
        entries: &str,
        limits: StreamLimits,
        files: &[(&str, &str)],
        scheduler: SchedulerSettings,
    ) -> Rig {
        let trust = Arc::new(FixedHostTrust::new());
        let plugin_hash = trust.install(Scope::Host, files);
        let engine = HeldLoaderEngine::new();
        let settings = Arc::new(FixedSettings::loaded(entries));
        let runner = Arc::new(FakeStreamRunner::new());
        let lane = ScriptedLinesEngine::new();
        let rig = PanelRig::with_config(PanelServerConfig {
            options: wire_options(),
            host_trust: Some(trust.clone()),
            loader_engine: Some(Arc::new(engine.clone())),
            settings: Some(settings.clone()),
            stream_runner: Some(runner.clone()),
            stream_lane: Some(Arc::new(lane.clone())),
            stream_limits: Some(limits),
            scheduler: Some(scheduler),
            ..PanelServerConfig::default()
        });
        let term = rig.spawn_terminal();
        let mut mcp = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
        mcp.wait_loaded();
        let space = rig.space.clone();
        let client = rig.client();
        Rig {
            rig,
            trust,
            engine,
            settings,
            runner,
            lane,
            plugin_hash,
            client,
            space,
            term,
            mcp,
            panel: String::new(),
            next_request: 100,
        }
    }

    fn approved() -> Rig {
        Rig::start(&approve_all(ENTRY), short_grace())
    }

    fn request(&mut self) -> RequestId {
        self.next_request += 1;
        RequestId(self.next_request)
    }

    fn spec(&self) -> StreamSpec {
        let snapshot = SettingsWatch::current(&*self.settings);
        let entry = snapshot.settings.entry("tail").expect("the tail entry");
        StreamSpec {
            label: "tail".to_owned(),
            definition_hash: entry.definition_hash.clone(),
            program: entry.program.clone(),
            args: Vec::new(),
            env: BTreeMap::new(),
        }
    }

    /// Writes panel `p`, watches the space until the layout holds it, and approves its manifest.
    fn place_and_approve(&mut self) {
        let made = self.mcp.tool(
            "create_panel",
            json!({"plugin": "jira@1/log", "title": "Log"}),
        );
        assert!(!made.is_error, "{:?}", made.body);
        self.panel = made.body["panel"].as_str().unwrap().to_owned();
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            while self.client.recv_within(Duration::from_millis(60)).is_some() {}
            let (layout, _) = watch_panels(&mut self.client, &self.space, 2);
            if layout_names(&layout).contains(&self.panel) {
                break;
            }
            assert!(Instant::now() < deadline, "the panel was never placed");
            std::thread::sleep(Duration::from_millis(20));
        }
        let hash = loop {
            let request = self.request();
            self.client
                .send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
                    request,
                    space: self.space.0.clone(),
                    panel: self.panel.clone(),
                }));
            match self.answer(request) {
                DaemonMessage::ExecutionManifest(manifest) => break manifest.manifest_hash,
                DaemonMessage::Error(_) => std::thread::sleep(Duration::from_millis(10)),
                other => panic!("unexpected {other:?}"),
            }
        };
        self.trust
            .approve(&hash, &self.space.0, &self.panel, BTreeMap::new());
    }

    /// Rewrites `layout.json` with the panel in a second layout tab, and waits for the client
    /// to see the first tab without it.
    fn move_to_a_hidden_tab(&mut self) {
        let layout = json!({
            "version": 2,
            "tabs": [
                { "id": "main", "root": {
                    "type": "tile", "id": "main",
                    "panels": [".active-terminal"], "active": ".active-terminal" } },
                { "id": "two", "root": {
                    "type": "tile", "id": "other",
                    "panels": [&self.panel], "active": &self.panel } },
            ],
        });
        self.rig.store.write_outside(
            &self.space,
            "layout.json",
            serde_json::to_vec(&layout).unwrap(),
        );
        self.pick(ANSWER_WAIT, |message| match message {
            DaemonMessage::Layout(pushed) if !layout_names(pushed).contains(&self.panel) => {
                Some(())
            }
            _ => None,
        })
        .expect("the outside edit was not pushed");
    }

    /// Finishes the panel's first run with a result whose `load` asked to stream the entry.
    fn finish_with_stream(&self, run: usize, on_lines: bool) {
        self.finish_in(run, on_lines, StreamMode::Log, log_result(0));
    }

    fn finish_in(&self, run: usize, on_lines: bool, mode: StreamMode, base: String) {
        assert!(self.engine.wait_for_runs(run + 1));
        self.engine.finish(
            run,
            Ok(LoaderRun {
                output: LoaderOutput::Returned(base),
                trace: Trace::new(),
                finished_ms: plugin_support::finished_ms(),
                stream: Some(StreamRequest {
                    spec: self.spec(),
                    on_lines,
                    mode,
                    window_secs: None,
                }),
            }),
        );
    }

    /// Approves panel `p` and lands a result that streams `tail`: the result's ID is 1.
    fn land(&mut self, on_lines: bool) {
        self.place_and_approve();
        self.finish_with_stream(0, on_lines);
        self.offered();
    }

    /// Waits until the client was offered the panel's result.
    fn offered(&self) {
        self.pick(ANSWER_WAIT, |message| match message {
            DaemonMessage::Panels(panels)
                if panels.panels.iter().any(|panel| {
                    panel.id == self.panel
                        && panel
                            .plugin
                            .as_ref()
                            .is_some_and(|plugin| plugin.announcement.is_some())
                }) =>
            {
                Some(())
            }
            _ => None,
        })
        .expect("the stream base was not offered");
    }

    fn answer(&self, request: RequestId) -> DaemonMessage {
        self.pick(ANSWER_WAIT, |message| {
            let answers = match message {
                DaemonMessage::PanelResult(result) => result.request == request,
                DaemonMessage::Kind(kind) => kind.request == request,
                DaemonMessage::ExecutionManifest(manifest) => manifest.request == request,
                DaemonMessage::Error(error) => error.request == Some(request),
                _ => false,
            };
            answers.then(|| message.clone())
        })
        .unwrap_or_else(|| panic!("no answer to request {}", request.0))
    }

    fn pick<T>(
        &self,
        within: Duration,
        mut pick: impl FnMut(&DaemonMessage) -> Option<T>,
    ) -> Option<T> {
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self.client.recv_within(left)?;
            if let Some(found) = pick(&message) {
                return Some(found);
            }
        }
    }

    fn next_append(&self, within: Duration) -> Option<PanelResultAppend> {
        self.pick(within, |message| match message {
            DaemonMessage::PanelResultAppend(append) => Some(append.clone()),
            _ => None,
        })
    }

    /// Appends until `records` records have arrived, as a client applies them: each must
    /// continue the one before.
    fn appends(&self, records: usize) -> Vec<PanelResultAppend> {
        let mut got = Vec::new();
        let mut next_seq = 0;
        while next_seq < records as u64 {
            let append = self
                .next_append(ANSWER_WAIT)
                .unwrap_or_else(|| panic!("only {next_seq} of {records} records arrived"));
            assert_eq!(append.from_seq, next_seq, "a gap before {append:?}");
            next_seq += count(&append);
            got.push(append);
        }
        assert_eq!(next_seq, records as u64);
        got
    }

    fn result(&mut self, result_id: u64) -> Result<PanelResult, ErrorMessage> {
        let watch = self.request();
        panel_support::rewatch_panels(&mut self.client, &self.space, watch.0);
        let request = self.request();
        self.client
            .send(&ClientMessage::GetPanelResult(GetPanelResult {
                request,
                space: self.space.0.clone(),
                panel: self.panel.clone(),
                result_id,
            }));
        match self.answer(request) {
            DaemonMessage::PanelResult(result) => Ok(result),
            DaemonMessage::Error(error) => Err(error),
            other => panic!("unexpected {other:?}"),
        }
    }

    fn feed(&self, text: &str) {
        self.runner.feed(
            0,
            StreamLine {
                bytes: text.as_bytes().to_vec(),
                cut: false,
            },
        );
    }

    fn feed_lines(&self, n: usize) {
        for i in 0..n {
            self.feed(&format!("line {i:03}"));
        }
    }

    fn cancelled(&self, n: usize) -> bool {
        wait_until(ANSWER_WAIT, || self.runner.cancels() >= n)
    }

    /// Unwatches the layout and waits for the stream's process to be cancelled once more, past
    /// the watch grace.
    fn unwatch_until_stopped(&mut self, cancels: usize) {
        self.client
            .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
        assert!(self.cancelled(cancels), "the stream outlived its watchers");
    }

    /// Watches the space's layout again.
    fn rewatch(&mut self) {
        while self.client.recv_within(Duration::from_millis(60)).is_some() {}
        let request = self.request();
        panel_support::rewatch_panels(&mut self.client, &self.space, request.0);
    }
}

const TABLE_PLUGIN: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
 "capabilities":{"cli":["tail"]},
 "panels":{"log":{"title":"Rows","produces":"combine/row@1","loader":"l.js",
  "columns":[{"id":"a","label":"A","type":"text"}]}}}"#;
const CHART_PLUGIN: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
 "capabilities":{"cli":["tail"]},
 "panels":{"log":{"title":"Load","produces":"combine/series@1","x_axis":"time",
  "loader":"l.js"}}}"#;

/// A started chart or table: a line fed is what its `onLines` returns.
impl Rig {
    fn data(plugin: &str, mode: StreamMode) -> Rig {
        Rig::data_with(plugin, mode, short_grace(), "[]".to_owned())
    }

    fn data_with(plugin: &str, mode: StreamMode, limits: StreamLimits, base: String) -> Rig {
        let mut rig = Rig::start_with_plugin(
            &approve_all(ENTRY),
            limits,
            &[("plugin.json", plugin), ("l.js", LOADER)],
        );
        rig.lane.echo();
        rig.place_and_approve();
        assert!(rig.engine.wait_for_runs(1));
        assert_eq!(rig.engine.run(0).request.stream_mode, mode);
        rig.finish_in(0, true, mode, base);
        rig.offered();
        assert!(rig.runner.wait_for_starts(1));
        rig
    }

    fn table() -> Rig {
        Rig::data(TABLE_PLUGIN, StreamMode::Replace)
    }

    fn next_replace(&self) -> PanelResultReplace {
        self.pick(ANSWER_WAIT, |message| match message {
            DaemonMessage::PanelResultReplace(replace) => Some(replace.clone()),
            _ => None,
        })
        .expect("a table's update")
    }

    /// Gives the `i`th started process a line.
    fn feed_to(&self, i: usize, text: &str) {
        let bytes = text.as_bytes().to_vec();
        self.runner.feed(i, StreamLine { bytes, cut: false });
    }

    fn next_state(&self) -> PanelStreamState {
        self.pick(ANSWER_WAIT, |message| match message {
            DaemonMessage::PanelStreamState(state) => Some(state.clone()),
            _ => None,
        })
        .expect("a stream's state")
    }
}

fn rows(text: &str) -> String {
    json!([{"key": "k", "cells": {"a": text}}]).to_string()
}

#[test]
fn a_tables_update_reaches_every_client_and_the_pulled_result() {
    let mut rig = Rig::table();
    let mut second = rig.rig.client();
    watch_panels(&mut second, &rig.space, 1);
    rig.feed(&rows("one"));
    let update = rig.next_replace();
    assert_eq!((update.result_id, update.seq), (1, 1));
    assert_eq!(update.records.as_str(), rows("one"));
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match second
            .recv_within(left)
            .expect("the second client's update")
        {
            DaemonMessage::PanelResultReplace(replace) => {
                assert_eq!(replace, update);
                break;
            }
            _ => continue,
        }
    }

    let pulled = rig.result(1).unwrap();
    let result: Value = serde_json::from_str(pulled.result.as_str()).unwrap();
    assert_eq!(result["records"].to_string(), rows("one"));
    assert_eq!((pulled.appended, pulled.lines_dropped), (1, 0));
    let stream = pulled.stream.expect("where the stream stands");
    assert!(stream.live);
    assert_eq!(stream.updated_ms, Some(update.updated_ms));

    rig.feed("[]");
    let emptied = rig.next_replace();
    assert_eq!((emptied.seq, emptied.records.as_str()), (2, "[]"));
}

#[test]
fn a_charts_points_reach_the_client_with_how_many_are_kept() {
    let mut rig = Rig::data(CHART_PLUGIN, StreamMode::Points);
    let point = |second: u32| {
        json!([{"series": "cpu", "x": format!("2026-12-30T10:00:{second:02}Z"), "y": 1}])
            .to_string()
    };
    rig.feed(&point(1));
    let first = rig.next_append(ANSWER_WAIT).expect("the first point");
    assert_eq!((first.from_seq, first.kept), (0, Some(1)));
    assert!(first.updated_ms.is_some());
    rig.feed(&point(2));
    let second = rig.next_append(ANSWER_WAIT).expect("the second point");
    assert_eq!((second.from_seq, second.kept), (1, Some(2)));
    // An older point is left out, which an agent sees too.
    rig.feed(&point(1).replace("cpu", "gpu"));
    let status = stream_status(&mut rig, |stream| stream["points_skipped"] == 1);
    assert_eq!(status["lines_dropped"], 0);
}

#[test]
fn a_byte_that_is_no_utf_8_is_given_as_the_replacement_character() {
    let rig = Rig::table();
    let mut bytes = rows("?").into_bytes();
    let at = bytes.iter().position(|byte| *byte == b'?').unwrap();
    bytes[at] = 0xff;
    rig.runner.feed(0, StreamLine { bytes, cut: false });
    assert_eq!(rig.next_replace().records.as_str(), rows("\u{fffd}"));
}

#[test]
fn a_refused_answer_is_told_as_a_dropped_line() {
    let mut rig = Rig::table();
    rig.feed(r#"[{"key":"","cells":{"a":"x"}}]"#);
    let state = rig.next_state();
    assert_eq!(
        (state.result_id, state.live, state.lines_dropped),
        (1, true, 1)
    );
    let pulled = rig.result(1).unwrap();
    assert_eq!((pulled.appended, pulled.lines_dropped), (0, 1));
}

#[test]
fn a_revoked_table_is_told_as_not_live_and_sends_nothing_after() {
    let mut rig = Rig::table();
    rig.feed(&rows("one"));
    rig.next_replace();
    rig.lane.hold();
    rig.feed(&rows("two"));
    assert!(wait_until(ANSWER_WAIT, || rig.lane.batches().len() == 2));
    rig.settings.set_text(ENTRY).unwrap();
    let state = rig.next_state();
    assert_eq!((state.result_id, state.live), (1, false));
    rig.lane.release();
    let after = rig.pick(QUIET, |message| {
        matches!(
            message,
            DaemonMessage::PanelResultReplace(_) | DaemonMessage::PanelStreamState(_)
        )
        .then_some(())
    });
    assert!(after.is_none(), "an update after the stop");
    let pulled = rig.result(1).unwrap();
    assert!(!pulled.stream.expect("where the stream stands").live);
    assert_eq!(pulled.appended, 0, "the base again");
}

/// The largest answer of `onLines` a table may give.
fn largest_table() -> String {
    let text = wide_rows(16);
    let over = text.len() - UPDATE_RECORDS_MAX_BYTES;
    let text = text.replacen(&"w".repeat(4_000), &"w".repeat(4_000 - over), 1);
    assert_eq!(text.len(), UPDATE_RECORDS_MAX_BYTES);
    text
}

/// Rows with a cell of 4,000 characters each: 210 are about 850 KB, more than a socket takes.
fn wide_rows(count: usize) -> String {
    let rows: Vec<Value> = (0..count)
        .map(|n| json!({"key": format!("k{n:03}"), "cells": {"a": "w".repeat(4_000)}}))
        .collect();
    json!(rows).to_string()
}

/// One message of a client as a test compares it.
fn told(message: &DaemonMessage) -> Option<(&'static str, u64)> {
    match message {
        DaemonMessage::PanelResult(result) => Some(("result", result.request.0)),
        DaemonMessage::PanelResultReplace(replace) => Some(("table", replace.seq)),
        DaemonMessage::PanelResultAppend(append) => Some(("points", append.from_seq)),
        DaemonMessage::Error(error) => Some(("error", error.request.map_or(0, |id| id.0))),
        _ => None,
    }
}

/// Promise: 16 tables of the largest size share 512 KiB a second per client. What a terminal
/// prints and what a client pulls meanwhile don't wait for them: output goes before the next
/// update, a result in the next turn.
#[test]
fn sixteen_of_the_largest_tables_leave_room_for_output_and_pulls() {
    let mut rig = Rig::start_with_plugin(
        &approve_all(ENTRY),
        StreamLimits::production(),
        &[("plugin.json", TABLE_PLUGIN), ("l.js", LOADER)],
    );
    rig.lane.echo();
    for run in 0..16 {
        rig.place_and_approve();
        rig.finish_in(run, true, StreamMode::Replace, "[]".to_owned());
        assert!(rig.runner.wait_for_starts(run + 1));
    }
    let term = rig.term.clone();
    let mut clients = [rig.rig.client(), rig.rig.client()];
    let mut results = Vec::new();
    for client in &mut clients {
        let (_, panels) = watch_panels(client, &rig.space, 1);
        results.push(
            panels
                .panels
                .iter()
                .filter_map(|panel| {
                    let offer = panel.plugin.as_ref()?.announcement.as_ref()?;
                    Some((panel.id.clone(), offer.result_id))
                })
                .collect::<Vec<_>>(),
        );
        assert_eq!(results[results.len() - 1].len(), 16);
        attach(client, &term);
    }

    let table = largest_table();
    for process in 0..16 {
        rig.feed_to(process, &table);
    }
    // The clients read on threads of their own, so what each got has its own time.
    let mut seen = [Vec::new(), Vec::new()];
    let mut printed = 0;
    let deadline = Instant::now() + ANSWER_WAIT;
    let updates =
        |seen: &[(&str, Instant)]| seen.iter().filter(|(what, _)| *what == "table").count();
    while seen
        .iter()
        .any(|seen| updates(seen) < 16 || !seen.iter().any(|(what, _)| *what == "result"))
    {
        assert!(Instant::now() < deadline, "updates or results are missing");
        for (n, client) in clients.iter_mut().enumerate() {
            let Some((at, message)) = client.recv_timed(Duration::from_millis(5)) else {
                continue;
            };
            let what = match &message {
                DaemonMessage::PanelResultReplace(replace) => {
                    assert_eq!(replace.records.as_str(), table);
                    "table"
                }
                DaemonMessage::PanelResult(result) => {
                    assert_eq!(result.request, RequestId(50));
                    "result"
                }
                DaemonMessage::Data(data) if data.bytes.ends_with(b"!") => "output",
                DaemonMessage::Error(error) => panic!("{error:?}"),
                _ => continue,
            };
            seen[n].push((what, at));
            if what == "table" && updates(&seen[n]) == 4 {
                let (panel, result_id) = results[n][0].clone();
                client.send(&ClientMessage::GetPanelResult(GetPanelResult {
                    request: RequestId(50),
                    space: rig.space.0.clone(),
                    panel,
                    result_id,
                }));
                rig.rig.control.emit(&term, b"printed!");
                printed += 1;
            }
        }
    }
    assert_eq!(printed, 2);
    for seen in &seen {
        let tables: Vec<Instant> = seen
            .iter()
            .filter(|(what, _)| *what == "table")
            .map(|(_, at)| *at)
            .collect();
        assert_eq!(tables.len(), 16, "each table's update once");
        // 15 updates of over 64,512 bytes take over 1.8 s at this rate; less for a first one
        // that was read late.
        let took = tables[15].duration_since(tables[0]);
        assert!(took >= Duration::from_millis(1_500), "they took {took:?}");
        // One update may already have been on its way when the pull and the output came.
        for (wanted, most) in [("output", 2), ("result", 3)] {
            let place = seen.iter().position(|(what, _)| *what == wanted);
            let before = updates(&seen[..place.expect(wanted)]);
            assert!(before <= 4 + most, "{wanted} after {before} updates");
        }
    }
}

/// Promise: an update that waits goes between two results, not after all of them, and one being
/// written takes none of the four places a client's pulls have.
#[test]
fn an_update_goes_between_results_and_takes_no_place_from_the_pulls() {
    let rig = Rig::data_with(
        TABLE_PLUGIN,
        StreamMode::Replace,
        short_grace(),
        wide_rows(210),
    );
    let mut paused = PausedClient::watching(&rig.rig, &rig.space);
    let attachment = paused.attach(&rig.term);
    let pull = |paused: &PausedClient, request| paused.pull(&rig.panel, request, 1);

    // The base is far larger than a socket takes, so the writer stays with it.
    let first = pull(&paused, 10);
    paused.send(&[first]);
    paused.wait_for_bytes();
    let more = [11, 12, 13].map(|request| pull(&paused, request));
    paused.send_and_see_taken(&rig.rig, &rig.term, attachment, &more);
    let update = largest_table();
    rig.feed(&update);
    assert_eq!(rig.next_replace().seq, 1, "the other client has it");
    // The terminal echoes the key: read too, so that the next bytes are the next update's.
    let (mut seen, mut echoed) = (Vec::new(), false);
    while seen.len() < 5 || !echoed {
        let message = paused.recv();
        echoed |= matches!(&message, DaemonMessage::Data(data) if data.bytes.contains(&b'k'));
        seen.extend(told(&message));
    }
    assert_eq!(
        seen,
        [
            ("result", 10),
            ("table", 1),
            ("result", 11),
            ("result", 12),
            ("result", 13)
        ]
    );

    // Now the writer stays with an update.
    rig.feed(&update);
    assert_eq!(rig.next_replace().seq, 2);
    paused.wait_for_bytes();
    let four = [20, 21, 22, 23].map(|request| pull(&paused, request));
    paused.send_and_see_taken(&rig.rig, &rig.term, attachment, &four);
    let mut seen = Vec::new();
    while seen.len() < 5 {
        seen.extend(told(&paused.recv()));
    }
    assert_eq!(
        seen,
        [
            ("table", 2),
            ("result", 20),
            ("result", 21),
            ("result", 22),
            ("result", 23)
        ]
    );
}

/// Promise: a client that reads slowly isn't sent a table's old states: once it reads on it gets
/// the newest alone. Nothing piles up for it, and the other client misses nothing.
#[test]
fn a_slow_client_gets_only_a_tables_newest_records() {
    let rig = Rig::data_with(
        TABLE_PLUGIN,
        StreamMode::Replace,
        StreamLimits {
            data_gap_ms: 20,
            ..short_grace()
        },
        wide_rows(210),
    );
    let mut paused = PausedClient::watching(&rig.rig, &rig.space);
    // With everything its watch brings read, so that the next bytes are the result's.
    paused.attach(&rig.term);
    let pull = paused.pull(&rig.panel, 10, 1);
    paused.send(&[pull]);
    paused.wait_for_bytes();
    for n in 1..=5 {
        rig.feed(&rows(&format!("state {n}")));
        assert_eq!(rig.next_replace().seq, n);
    }
    let mut seen = Vec::new();
    while seen.len() < 2 {
        let message = paused.recv();
        if let DaemonMessage::PanelResultReplace(replace) = &message {
            assert_eq!(replace.records.as_str(), rows("state 5"));
        }
        seen.extend(told(&message));
    }
    assert_eq!(seen, [("result", 10), ("table", 5)]);
}

/// Promise: a chart's points that a slow client missed are never skipped in silence: past one
/// frame the client gets the newest with a `from_seq` that shows the gap, and the result it then
/// pulls holds every point.
#[test]
fn a_slow_client_finds_the_gap_in_a_chart_and_a_pull_closes_it() {
    let point = |second: usize| {
        let series = "s".repeat(4_000);
        json!({"series": series, "x": format!("2026-12-30T10:00:{second:02}Z"), "y": 1})
    };
    // Points an hour older, so that the streamed ones come after them.
    let base: Vec<Value> = (0..210)
        .map(|n| {
            json!({"series": "s".repeat(4_000), "y": 1,
                "x": format!("2026-12-30T09:{:02}:{:02}Z", n / 60, n % 60)})
        })
        .collect();
    let rig = Rig::data_with(
        CHART_PLUGIN,
        StreamMode::Points,
        StreamLimits {
            data_gap_ms: 20,
            ..short_grace()
        },
        json!(base).to_string(),
    );
    let mut paused = PausedClient::watching(&rig.rig, &rig.space);
    // With everything its watch brings read, so that the next bytes are the result's.
    paused.attach(&rig.term);
    let pull = paused.pull(&rig.panel, 10, 1);
    paused.send(&[pull]);
    paused.wait_for_bytes();
    // Ten points are about 40 KB: two updates don't fit in one frame.
    for update in 0..3 {
        let points: Vec<Value> = (0..10).map(|n| point(update * 10 + n)).collect();
        rig.feed(&json!(points).to_string());
        let append = rig
            .next_append(ANSWER_WAIT)
            .expect("the other client's points");
        assert_eq!(append.from_seq, update as u64 * 10);
    }
    let mut seen = Vec::new();
    while seen.len() < 2 {
        seen.extend(told(&paused.recv()));
    }
    assert_eq!(
        seen,
        [("result", 10), ("points", 20)],
        "0 to 19 are missing"
    );

    let pull = paused.pull(&rig.panel, 11, 1);
    paused.send(&[pull]);
    let result = loop {
        if let DaemonMessage::PanelResult(result) = paused.recv() {
            break result;
        }
    };
    assert_eq!(result.appended, 30);
    let text: Value = serde_json::from_str(result.result.as_str()).unwrap();
    let records = text["records"].as_array().unwrap();
    assert_eq!(
        records[records.len() - 30..],
        (0..30).map(point).collect::<Vec<_>>()
    );
}

/// Promise: a table's stream outlives a short absence of its last client: the process and the
/// result stay, and updates go on where they were.
#[test]
fn a_table_streams_on_when_its_last_client_is_back_in_time() {
    let mut rig = Rig::data_with(
        TABLE_PLUGIN,
        StreamMode::Replace,
        StreamLimits::production(),
        "[]".to_owned(),
    );
    rig.feed(&rows("one"));
    assert_eq!(rig.next_replace().seq, 1);
    rig.client
        .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    rig.feed(&rows("two"));
    assert!(wait_until(ANSWER_WAIT, || rig.lane.batches().len() == 2));
    rig.rewatch();
    rig.feed(&rows("three"));
    let update = rig.next_replace();
    assert_eq!((update.result_id, update.seq), (1, 3));
    assert_eq!(update.records.as_str(), rows("three"));
    assert_eq!((rig.runner.cancels(), rig.runner.starts().len()), (0, 1));
    assert_eq!(rig.engine.runs(), 1, "no new load");
}

/// Promise: once the last client has been away past the grace, the process stops and the updates
/// are gone: the result is the base again and says it isn't live. Watching again loads anew, and
/// the stream goes on under the new result.
#[test]
fn a_tables_stream_stops_without_clients_and_starts_again_with_a_new_load() {
    let mut rig = Rig::table();
    rig.feed(&rows("one"));
    rig.next_replace();
    rig.unwatch_until_stopped(1);

    let pulled = rig.result(1).unwrap();
    assert_eq!(pulled.appended, 0);
    let stream = pulled.stream.expect("where the stream stands");
    assert_eq!((stream.live, stream.updated_ms), (false, None));

    assert!(rig.engine.wait_for_runs(2), "watching again loaded nothing");
    assert_eq!(rig.runner.starts().len(), 1, "started before its load");
    rig.finish_in(1, true, StreamMode::Replace, "[]".to_owned());
    assert!(rig.runner.wait_for_starts(2));
    rig.feed_to(1, &rows("again"));
    let update = rig.next_replace();
    assert_eq!((update.result_id, update.seq), (2, 1));
    assert_eq!(update.records.as_str(), rows("again"));
}

/// Promise: a refresh that fails takes nothing from a live table: updates go on during it and
/// after it, under the same result, from the same process. One that succeeds moves the stream to
/// the new result without a restart.
#[test]
fn a_failed_refresh_leaves_a_tables_stream_as_it_was() {
    let mut rig = Rig::table();
    rig.feed(&rows("before"));
    assert_eq!(rig.next_replace().seq, 1);
    let refresh = |rig: &mut Rig, runs| {
        let panel = rig.panel.clone();
        let asked = rig.mcp.tool("refresh_panel", json!({ "panel": panel }));
        assert!(!asked.is_error, "{:?}", asked.body);
        assert!(rig.engine.wait_for_runs(runs));
    };
    refresh(&mut rig, 2);
    rig.feed(&rows("during"));
    assert_eq!(rig.next_replace().seq, 2);
    rig.engine.finish(
        1,
        Ok(LoaderRun {
            output: LoaderOutput::NotJson,
            trace: Trace::new(),
            finished_ms: plugin_support::finished_ms(),
            stream: None,
        }),
    );
    // The next run starts only once the failed one has ended.
    refresh(&mut rig, 3);
    rig.feed(&rows("after"));
    let update = rig.next_replace();
    assert_eq!((update.result_id, update.seq), (1, 3));
    let pulled = rig.result(1).unwrap();
    assert!(pulled.result.as_str().contains("after"));
    assert!(pulled.stream.expect("where the stream stands").live);

    // Lines read before the new base was made are thrown away: it is made now, lines come later.
    rig.rig.wall.set(plugin_support::finished_ms() + 1_000);
    rig.finish_in(2, true, StreamMode::Replace, "[]".to_owned());
    let deadline = Instant::now() + ANSWER_WAIT;
    let update = loop {
        assert!(Instant::now() < deadline, "no update of the new result");
        rig.feed(&rows("new"));
        let update = rig.next_replace();
        if update.result_id != 1 {
            break update;
        }
    };
    assert_eq!((update.result_id, update.seq), (2, 1));
    assert_eq!((rig.runner.cancels(), rig.runner.starts().len()), (0, 1));
}

#[derive(Default)]
struct CountedMcp(AtomicUsize);

#[async_trait::async_trait]
impl McpRunner for CountedMcp {
    fn eligible(&self, _: &ApprovedMcp) -> Result<(), McpFailure> {
        Ok(())
    }

    async fn execute(&self, _: McpExecution) -> Result<McpResult, McpFailure> {
        self.0.fetch_add(1, Ordering::SeqCst);
        McpResult::new(json!({"content":[{"type":"text","text":"base"}],"structuredContent":null}))
    }

    async fn retire(&self, _: &str, _: &str) {}
    async fn shutdown(&self) {}
}

struct ObserveMcpLines {
    lane: QuickJsLoaderEngine,
    calls: Mutex<Vec<McpAccess>>,
    traces: Mutex<Vec<Trace>>,
}

#[async_trait::async_trait]
impl LoaderEngine for ObserveMcpLines {
    async fn run(&self, _: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        panic!("expected a stream mapping")
    }

    async fn run_lines(
        &self,
        request: LoaderRequest,
        lines: String,
    ) -> Result<LoaderRun, LoaderEngineError> {
        self.calls.lock().unwrap().push(request.mcp_access.clone());
        let run = self.lane.run_lines(request, lines).await?;
        self.traces.lock().unwrap().push(run.trace.clone());
        Ok(run)
    }
}

#[test]
fn production_on_lines_denies_mcp_before_transport() {
    use combined::adapters::fs::project_dirs::FsProjectDirs;
    use combined::core::{SourceBroker, SourceParts};
    use combined::testing::{FakeMonotonic, FakeSourceRunner, FakeWallClock};

    let trust = Arc::new(FixedHostTrust::new());
    trust.install(Scope::Host, &[
        ("plugin.json", r#"{"version":1,"name":"jira","release":"1.0.0","capabilities":{"cli":["tail"],"mcp":["tracker/Issue.Read"]},"panels":{"log":{"title":"Log","produces":"combine/log@1","loader":"l.js"}}}"#),
        ("l.js", r#"export default async function load(ctx) {
            const reply = await ctx.mcp.call("tracker", "Issue.Read", {phase:"load"});
            ctx.cli.stream("tail", {});
            return [{at:"2023-11-14T22:00:00Z",text:reply.content[0].text}];
        }
        export async function onLines(ctx, lines) {
            try { await ctx.mcp.call("tracker", "Issue.Read", {phase:"map"}); }
            catch(e) { return [{at:lines[0].at,text:`${lines[0].text}: ${e.code}: ${e.message}`}]; }
            throw new Error("MCP call unexpectedly allowed");
        }"#),
    ]);
    let mut entries: Value = serde_json::from_str(&approve_all(ENTRY)).unwrap();
    entries["mcp"]["servers"] = json!([{
        "label":"tracker","transport":"stdio","program":"/fixture/no-process","cwd":"/work","ttl_ms":0
    }]);
    let parsed = parse_host_settings(&entries.to_string()).unwrap();
    entries["mcp"]["approvals"]["tracker"] =
        json!({"hash":parsed.mcp().servers()[0].definition_hash,"tools":["Issue.Read"]});
    let settings = Arc::new(FixedSettings::loaded(&entries.to_string()));
    let runner = Arc::new(FakeStreamRunner::new());
    let transport = Arc::new(CountedMcp::default());
    let wall = Arc::new(FakeWallClock::new(plugin_support::finished_ms()));
    let sources = Arc::new(SourceBroker::new(SourceParts {
        settings: settings.clone(),
        runner: Arc::new(FakeSourceRunner::new()),
        mcp_runner: transport.clone(),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(FakeMonotonic::new(0)),
        wall: wall.clone(),
    }));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mcp = Arc::new(McpBroker::new(&sources));
    let engine = |shape| {
        QuickJsLoaderEngine::start_with_mcp(
            shape,
            wall.clone(),
            sources.clone(),
            mcp.clone(),
            runtime.handle().clone(),
        )
    };
    let lane = Arc::new(ObserveMcpLines {
        lane: engine(EngineShape::stream_lane()),
        calls: Mutex::default(),
        traces: Mutex::default(),
    });
    let rig = PanelRig::with_config(PanelServerConfig {
        options: wire_options(),
        host_trust: Some(trust),
        settings: Some(settings),
        loader_engine: Some(Arc::new(engine(EngineShape::loaders()))),
        stream_runner: Some(runner.clone()),
        stream_lane: Some(lane.clone()),
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    let mut mcp = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    mcp.wait_loaded();
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    let made = mcp.tool("create_panel", json!({"plugin":"jira@1/log"}));
    assert!(!made.is_error, "{:?}", made.body);
    assert!(
        runner.wait_for_starts(1),
        "permitted load did not start the stream"
    );
    assert_eq!(transport.0.load(Ordering::SeqCst), 1);
    runner.feed(
        0,
        StreamLine {
            bytes: b"live line".to_vec(),
            cut: false,
        },
    );

    let deadline = Instant::now() + ANSWER_WAIT;
    let append = loop {
        let message = client
            .recv_within(deadline.saturating_duration_since(Instant::now()))
            .expect("an append from the production stream lane");
        if let DaemonMessage::PanelResultAppend(append) = message {
            break append;
        }
    };
    assert_eq!(append.panel, made.body["panel"]);
    let records: Value = serde_json::from_str(append.records.as_str()).unwrap();
    assert_eq!(
        records[0]["text"],
        "live line: not_approved: MCP tool is not approved"
    );
    assert_eq!(*lane.calls.lock().unwrap(), [McpAccess::Denied]);
    let traces = lane.traces.lock().unwrap();
    assert_eq!(traces.len(), 1);
    assert_eq!(traces[0].entries(), [TraceEntry::denied(TraceKind::Mcp)]);
    assert!(traces[0].mcp_refused_not_approved());
    assert_eq!(transport.0.load(Ordering::SeqCst), 1);
}

#[test]
fn a_real_dependent_stream_call_publishes_only_a_snapshot_and_keeps_source_checks() {
    use combine_protocol::{SelectionJson, SelectionReason, SetSelection};
    use combined::adapters::fs::project_dirs::FsProjectDirs;
    use combined::core::{SourceBroker, SourceParts};
    use combined::ports::{CliSources, StreamRefusal};
    use combined::testing::{FakeMonotonic, FakeSourceRunner, FakeWallClock};

    let trust = Arc::new(FixedHostTrust::new());
    trust.install(Scope::Host, &[
        ("plugin.json", READER_PLUGIN),
        ("l.js", r#"export default async function load(ctx) {
            ctx.cli.stream("tail", {});
            return [{at:"2023-11-14T22:13:20.000Z",text:ctx.state.picked}];
        }"#),
        ("choices.js", "export default function load() { return []; }"),
        ("kinds/detail.json", READER_KIND),
        ("kinds/choice.json", r#"{"version":1,"title":"Choice","record":"combine/log@1","selection":{"sets":"picked","value":"/text","schema":{"type":"string"}},"view":{}}"#),
    ]);
    let settings = Arc::new(FixedSettings::loaded(&approve_all(ENTRY)));
    let commands = Arc::new(FakeSourceRunner::new());
    let runner = Arc::new(FakeStreamRunner::new());
    let sources = Arc::new(SourceBroker::new(SourceParts {
        settings: settings.clone(),
        runner: commands.clone(),
        mcp_runner: Arc::new(combined::testing::NoMcpRunner),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(FakeMonotonic::new(0)),
        wall: Arc::new(FakeWallClock::new(plugin_support::finished_ms())),
    }));
    assert!(matches!(
        sources.check_stream("tail", r#"{"unexpected":true}"#),
        Err(StreamRefusal::BadArgs)
    ));
    let rig = PanelRig::with_config(PanelServerConfig {
        options: wire_options(),
        host_trust: Some(trust),
        sources: Some(sources),
        settings: Some(settings.clone()),
        stream_runner: Some(runner.clone()),
        stream_limits: Some(short_grace()),
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    let mut mcp = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    mcp.wait_loaded();
    for (id, plugin) in [("choices", "jira@1/choices"), ("detail", "jira@1/log")] {
        let created = mcp.tool("create_panel", json!({"id":id,"plugin":plugin}));
        assert!(!created.is_error, "{created:?}");
    }
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    client.send(&ClientMessage::SetSelection(SetSelection {
        request: RequestId(2),
        space: rig.space.0.clone(),
        key: "picked".to_owned(),
        value: SelectionJson::new(r#""held""#.to_owned()).unwrap(),
        reason: SelectionReason::Gesture,
        expected: None,
        chosen_in: None,
    }));
    let mut offered = None;
    let mut last_panels = None;
    let ready = wait_until(ANSWER_WAIT, || {
        let (_, panels) = panel_support::rewatch_panels(&mut client, &rig.space, 3);
        offered = panels
            .panels
            .iter()
            .find(|panel| panel.id == "detail")
            .and_then(|panel| panel.plugin.as_ref()?.announcement.clone());
        last_panels = Some(panels);
        offered.is_some()
    });
    assert!(
        ready,
        "the dependent stream snapshot did not publish: {last_panels:?}"
    );
    let offered = offered.unwrap();
    assert!(offered.fresh_publication);
    client.send(&ClientMessage::GetPanelResult(GetPanelResult {
        request: RequestId(4),
        space: rig.space.0.clone(),
        panel: "detail".to_owned(),
        result_id: offered.result_id,
    }));
    let result = loop {
        if let DaemonMessage::PanelResult(result) = client.recv() {
            if result.request == RequestId(4) {
                break result;
            }
        }
    };
    assert_eq!((result.appended, result.lines_dropped), (0, 0));
    let body: Value = serde_json::from_str(result.result.as_str()).unwrap();
    assert_eq!(body.as_array().unwrap()[0]["text"], "held");
    assert!(
        runner.starts().is_empty(),
        "a dependent stream request must not start a process"
    );
    assert_eq!(commands.starts(), 0);
    client.send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    while client.recv_within(QUIET).is_some() {}
    let (_, panels) = panel_support::rewatch_panels(&mut client, &rig.space, 5);
    let after = panels
        .panels
        .iter()
        .find(|panel| panel.id == "detail")
        .unwrap()
        .plugin
        .as_ref()
        .unwrap()
        .announcement
        .as_ref()
        .unwrap();
    assert_eq!(
        after.result_id, offered.result_id,
        "rewatching cannot reload a nonexistent dependent ring"
    );
    assert!(runner.starts().is_empty());
    for era in [Era::Legacy, Era::Modern] {
        let mut explicit = McpWire::open(&rig, cwd_caller(&rig), era);
        let args =
            json!({"panel":"detail","input":{"state":{"picked":"explicit"},"last":"picked"}});
        let refreshed = explicit.tool("refresh_panel", args.clone());
        assert!(!refreshed.is_error, "{refreshed:?}");
        let mut result_id = None;
        assert!(wait_until(ANSWER_WAIT, || {
            let status = explicit.tool("panel_status", args.clone());
            assert_eq!(status.body["run"]["stream"], Value::Null);
            assert_eq!(status.body["run"]["dropped"], 0);
            result_id = status.body["run"]["last_good"]["result_id"]
                .as_str()
                .map(str::to_owned);
            status.body["run"]["last"]["generation"] == refreshed.body["generation"]
                && status.body["run"]["last"]["outcome"] == "ok"
                && result_id.is_some()
        }));
        assert_ne!(result_id.unwrap(), offered.result_id.to_string());
        let (_, panels) = panel_support::rewatch_panels(&mut client, &rig.space, 8);
        let client_result = panels
            .panels
            .iter()
            .find(|panel| panel.id == "detail")
            .and_then(|panel| panel.plugin.as_ref()?.announcement.as_ref())
            .unwrap();
        assert_eq!(client_result.result_id, offered.result_id);
        assert!(
            runner.starts().is_empty(),
            "explicit streaming loads are snapshots too"
        );
        assert_eq!(commands.starts(), 0);
    }
    settings.set_text(ENTRY).unwrap();
    client.send(&ClientMessage::SetSelection(SetSelection {
        request: RequestId(6),
        space: rig.space.0.clone(),
        key: "picked".to_owned(),
        value: SelectionJson::new(r#""changed""#.to_owned()).unwrap(),
        reason: SelectionReason::Gesture,
        expected: None,
        chosen_in: None,
    }));
    assert!(
        wait_until(ANSWER_WAIT, || {
            let (_, panels) = panel_support::rewatch_panels(&mut client, &rig.space, 7);
            panels
                .panels
                .iter()
                .find(|panel| panel.id == "detail")
                .and_then(|panel| panel.error.as_ref())
                .is_some_and(|error| error.code == "not_approved")
        }),
        "the real dependent loader still observes source approval refusals"
    );
    assert!(runner.starts().is_empty());
}

#[test]
fn a_shared_stream_is_retired_when_its_panel_becomes_dependent() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    while rig.client.recv_within(Duration::from_millis(60)).is_some() {}
    rig.trust.install(Scope::Host, &[
        ("plugin.json", READER_PLUGIN), ("l.js", LOADER),
        ("choices.js", LOADER), ("kinds/detail.json", READER_KIND),
        ("kinds/choice.json", r#"{"version":1,"title":"Choice","record":"combine/log@1","selection":{"sets":"picked","value":"/text","schema":{"type":"string"}},"view":{}}"#),
    ]);
    assert!(rig.cancelled(1));
    while rig.client.recv_within(Duration::from_millis(60)).is_some() {}
    rig.feed("a retired stream generation");
    assert!(rig.next_append(QUIET).is_none());
    rig.rewatch();
    assert_eq!(rig.runner.starts().len(), 1);
    let status = rig.mcp.tool("panel_status", json!({"panel":rig.panel}));
    assert_eq!(status.body["run"]["stream"], Value::Null);
    assert_eq!(status.body["run"]["last_good"], Value::Null);
}

fn count(append: &PanelResultAppend) -> u64 {
    let records: Vec<Value> = serde_json::from_str(append.records.as_str()).unwrap();
    records.len() as u64
}

fn texts(appends: &[PanelResultAppend]) -> Vec<String> {
    appends
        .iter()
        .flat_map(|append| {
            let records: Vec<Value> = serde_json::from_str(append.records.as_str()).unwrap();
            records
                .into_iter()
                .map(|record| record["text"].as_str().unwrap().to_owned())
        })
        .collect()
}

#[test]
fn watching_the_layout_starts_the_stream_and_unwatching_stops_it() {
    let grace = StreamLimits {
        watch_grace_ms: 400,
        ..StreamLimits::production()
    };
    let mut rig = Rig::start(&approve_all(ENTRY), grace);
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    let (space, command) = rig.runner.starts().remove(0);
    assert_eq!(space, rig.space);
    assert_eq!(command.program, "/usr/bin/tail");
    assert_eq!(rig.runner.cancels(), 0);

    let unwatched = Instant::now();
    rig.client
        .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    assert!(rig.cancelled(1), "the stream outlived its watchers");
    assert!(
        unwatched.elapsed() >= Duration::from_millis(350),
        "the stream stopped before its grace: {:?}",
        unwatched.elapsed()
    );
}

#[test]
fn a_kind_log_ring_extends_its_exact_base_but_does_not_own_the_definition() {
    let mut rig = Rig::start_with_plugin(
        &approve_all(ENTRY),
        short_grace(),
        &[("plugin.json", KIND_LOG_PLUGIN), ("l.js", LOADER)],
    );
    rig.trust.install(
        Scope::Host,
        &[
            ("plugin.json", LOG_KINDS),
            ("kinds/messages.json", LOG_KIND),
        ],
    );
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    assert_eq!(
        rig.engine.run(0).request.stream_mode,
        combined::ports::StreamMode::Log
    );
    let base = rig.result(1).unwrap();
    let hash = base.kind_hash.unwrap();
    assert_eq!(base.descriptor.record_type, "combine/log@1");
    rig.feed("first");
    let append = rig.next_append(ANSWER_WAIT).expect("an append");
    assert_eq!((append.result_id, append.from_seq), (1, 0));
    let derived = rig.result(1).unwrap();
    assert_eq!(derived.kind_hash.as_deref(), Some(hash.as_ref()));
    assert_eq!(derived.descriptor, base.descriptor);
    assert_eq!(derived.appended, 1);

    // Drop the ring independently of its base. Replace the current fill too,
    // so only the retained base can answer the old hash.
    rig.settings.set_text(ENTRY).unwrap();
    assert!(rig.cancelled(1));
    let changed = LOG_KIND.replace("Messages", "New messages");
    rig.trust.install(
        Scope::Host,
        &[
            ("plugin.json", LOG_KINDS),
            ("kinds/messages.json", &changed),
        ],
    );
    assert!(rig.engine.wait_for_runs(2));
    let stopped = rig.result(1).unwrap();
    assert_eq!(stopped.appended, 0);
    assert_eq!(stopped.kind_hash.as_deref(), Some(hash.as_ref()));
    let ask_kind = |rig: &mut Rig| {
        let request = rig.request();
        rig.client.send(&ClientMessage::GetKind(GetKind {
            request,
            hash: hash.to_string(),
        }));
        rig.answer(request)
    };
    let DaemonMessage::Kind(kept) = ask_kind(&mut rig) else {
        panic!("stopping a ring must not release its base definition");
    };
    assert_eq!(kept.definition.as_str(), LOG_KIND);

    rig.finish_with_stream(1, false);
    rig.pick(ANSWER_WAIT, |message| {
        let DaemonMessage::Panels(panels) = message else {
            return None;
        };
        panels.panels.iter().find_map(|panel| {
            let result = panel.plugin.as_ref()?.announcement.as_ref()?;
            (panel.id == rig.panel && result.result_id == 2).then_some(())
        })
    })
    .expect("the new base was not announced");
    assert_eq!(rig.result(1).unwrap_err().code, ErrorCode::ResultGone);
    let DaemonMessage::Error(error) = ask_kind(&mut rig) else {
        panic!("rebasing must not keep the obsolete definition");
    };
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.message, "the kind definition is not available");
}

#[test]
fn a_live_kind_log_ring_cannot_keep_replaced_or_evicted_bases() {
    let mut scheduler = SchedulerSettings::production();
    // Allow one sealed base, including enough room for any daemon-assigned revision.
    let seal_bytes = json!({
        "kind": "0".repeat(64),
        "last": null,
        "manifest": "0".repeat(64),
        "page": null,
        "params": {},
        "revision": u64::MAX,
        "state": null,
    })
    .to_string()
    .len();
    scheduler.limits.results_max_bytes = log_result(0).len() + LOG_KIND.len() + 64 + seal_bytes;
    let mut rig = Rig::start_with_scheduler(
        &approve_all(ENTRY),
        short_grace(),
        &[("plugin.json", KIND_LOG_PLUGIN), ("l.js", LOADER)],
        scheduler,
    );
    let install = |rig: &Rig, definition: &str| {
        rig.trust.install(
            Scope::Host,
            &[
                ("plugin.json", LOG_KINDS),
                ("kinds/messages.json", definition),
            ],
        );
    };
    let ask = |rig: &mut Rig, hash: &str| {
        let request = rig.request();
        rig.client.send(&ClientMessage::GetKind(GetKind {
            request,
            hash: hash.to_owned(),
        }));
        rig.answer(request)
    };
    let assert_gone = |rig: &mut Rig, id, hash: &str| {
        assert_eq!(rig.result(id).unwrap_err().code, ErrorCode::ResultGone);
        let DaemonMessage::Error(error) = ask(rig, hash) else {
            panic!("the derivative kept definition {hash} after losing base {id}");
        };
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.message, "the kind definition is not available");
    };
    let assert_live = |rig: &mut Rig, id, text| {
        rig.feed(text);
        let append = rig
            .next_append(ANSWER_WAIT)
            .expect("the ring is still live");
        assert_eq!((append.result_id, append.from_seq), (id, 0));
        let result = rig.result(id).unwrap();
        assert_eq!(result.appended, 1);
        result.kind_hash.unwrap()
    };

    install(&rig, LOG_KIND);
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    let first_hash = assert_live(&mut rig, 1, "old ring");
    let second = LOG_KIND.replace("Messages", "Second!!");
    install(&rig, &second);
    assert!(rig.engine.wait_for_runs(2));
    assert_eq!(rig.result(1).unwrap().appended, 1);
    let DaemonMessage::Kind(old) = ask(&mut rig, &first_hash) else {
        panic!("the live ring still has its original base");
    };
    assert_eq!(old.definition.as_str(), LOG_KIND);

    rig.finish_with_stream(1, false);
    rig.pick(ANSWER_WAIT, |message| match message {
        DaemonMessage::Panels(panels) => panels.panels.iter().find_map(|p| {
            (p.id == rig.panel && p.plugin.as_ref()?.announcement.as_ref()?.result_id == 2)
                .then_some(())
        }),
        _ => None,
    })
    .expect("the same command should take the replacement base");
    assert_gone(&mut rig, 1, &first_hash);
    let second_hash = assert_live(&mut rig, 2, "rebased ring");
    assert_ne!(first_hash, second_hash);
    assert_eq!(rig.runner.starts().len(), 1, "rebase kept the process");

    let third = LOG_KIND.replace("Messages", "Third!!!");
    install(&rig, &third);
    assert!(rig.engine.wait_for_runs(3));
    let streaming = rig.panel.clone();
    rig.place_and_approve();
    assert!(rig.engine.wait_for_runs(4));
    assert_ne!(rig.panel, streaming);
    let competitor = std::mem::replace(&mut rig.panel, streaming);
    assert_eq!(rig.result(2).unwrap().appended, 1);
    let DaemonMessage::Kind(old) = ask(&mut rig, &second_hash) else {
        panic!("the second base is still retained before eviction");
    };
    assert_eq!(old.definition.as_str(), second);

    rig.engine.finish(
        3,
        Ok(HeldLoaderEngine::returned(
            &log_result(0),
            plugin_support::finished_ms(),
        )),
    );
    rig.pick(ANSWER_WAIT, |message| match message {
        DaemonMessage::Panels(panels) => panels.panels.iter().find_map(|p| {
            (p.id == competitor && p.plugin.as_ref()?.announcement.as_ref()?.result_id == 3)
                .then_some(())
        }),
        _ => None,
    })
    .expect("the competing panel evicted the last base");
    assert_gone(&mut rig, 2, &second_hash);
    assert!(rig.cancelled(1));
}

#[test]
fn a_panel_in_a_hidden_layout_tab_streams_and_refreshes_as_before() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    rig.move_to_a_hidden_tab();
    std::thread::sleep(QUIET);
    assert_eq!(rig.runner.cancels(), 0, "the hidden tab's stream stopped");
    rig.feed("hidden");
    let append = rig
        .next_append(ANSWER_WAIT)
        .expect("an append for the hidden panel");
    assert_eq!(texts(&[append]), ["hidden"]);

    rig.unwatch_until_stopped(1);
    rig.rewatch();
    assert!(
        rig.engine.wait_for_runs(2),
        "watching again asked for no fresh load"
    );
    rig.finish_with_stream(1, false);
    assert!(
        rig.runner.wait_for_starts(2),
        "the fresh load started nothing"
    );
}

#[test]
fn watching_again_refreshes_the_panel_and_its_fresh_load_starts_the_stream() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    rig.unwatch_until_stopped(1);
    std::thread::sleep(QUIET);
    assert_eq!(rig.engine.runs(), 1, "a reload while nobody watched");

    rig.rewatch();
    assert!(
        rig.engine.wait_for_runs(2),
        "watching again asked for no fresh load"
    );
    assert_eq!(
        rig.runner.starts().len(),
        1,
        "started before its fresh load"
    );
    rig.finish_with_stream(1, false);
    assert!(
        rig.runner.wait_for_starts(2),
        "the fresh load started nothing"
    );
    rig.runner.feed(
        1,
        StreamLine {
            bytes: b"again".to_vec(),
            cut: false,
        },
    );
    let append = rig
        .next_append(ANSWER_WAIT)
        .expect("an append on the fresh result");
    assert_eq!((append.result_id, append.from_seq), (2, 0));
    assert_eq!(texts(&[append]), ["again"]);
}

#[test]
fn a_failed_reload_is_asked_for_again_after_the_backoff() {
    let limits = StreamLimits {
        restart_first_ms: 200,
        ..short_grace()
    };
    let mut rig = Rig::start(&approve_all(ENTRY), limits);
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    rig.unwatch_until_stopped(1);
    rig.rewatch();
    assert!(rig.engine.wait_for_runs(2), "no reload on watching again");
    rig.engine.finish(
        1,
        Err(LoaderEngineError::Unavailable(
            "down for the test".to_owned(),
        )),
    );
    assert!(
        rig.engine.wait_for_runs(3),
        "a failed reload was never asked for again"
    );
    rig.finish_with_stream(2, false);
    assert!(
        rig.runner.wait_for_starts(2),
        "the retried reload started nothing"
    );
}

#[test]
fn an_older_run_ending_keeps_the_reload_in_flight() {
    let limits = StreamLimits {
        restart_first_ms: 200,
        ..short_grace()
    };
    let mut rig = Rig::start(&approve_all(ENTRY), limits);
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    // A manual refresh, held.
    let refreshed = rig
        .mcp
        .tool("refresh_panel", json!({"panel": rig.panel.clone()}));
    assert!(!refreshed.is_error, "{:?}", refreshed.body);
    assert!(rig.engine.wait_for_runs(2), "the refresh run never arrived");
    // The stream stops on unwatch; watching again starts its reload beside the held refresh.
    rig.unwatch_until_stopped(1);
    rig.rewatch();
    assert!(rig.engine.wait_for_runs(3), "no reload on watching again");

    // The older refresh completes: a newer request overtook it, so it records nothing, and it
    // answers nothing either. The reload keeps its place, and nothing asks again.
    rig.finish_with_stream(1, false);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(
        rig.engine.runs(),
        3,
        "the older run's completion released the reload in flight"
    );
    assert_eq!(rig.runner.starts().len(), 1);
    rig.finish_with_stream(2, false);
    assert!(rig.runner.wait_for_starts(2), "the reload started nothing");
    std::thread::sleep(QUIET);
    assert_eq!(rig.engine.runs(), 3);
}

#[test]
fn a_reload_overtaken_by_a_newer_refresh_is_answered_by_the_newer_run() {
    let limits = StreamLimits {
        restart_first_ms: 200,
        ..short_grace()
    };
    let mut rig = Rig::start(&approve_all(ENTRY), limits);
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    rig.unwatch_until_stopped(1);
    rig.rewatch();
    assert!(rig.engine.wait_for_runs(2), "no reload on watching again");
    // A manual refresh overtakes the reload's run while it is held.
    let refreshed = rig
        .mcp
        .tool("refresh_panel", json!({"panel": rig.panel.clone()}));
    assert!(!refreshed.is_error, "{:?}", refreshed.body);
    assert!(rig.engine.wait_for_runs(3), "the refresh run never arrived");

    // The reload's own run ends, overtaken: it records nothing, and the newer run answers the
    // reload, so nothing asks again meanwhile.
    rig.finish_with_stream(1, false);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(
        rig.engine.runs(),
        3,
        "an overtaken run's completion failed the reload"
    );
    rig.finish_with_stream(2, false);
    assert!(
        rig.runner.wait_for_starts(2),
        "the newer run started nothing"
    );
}

#[test]
fn shutdown_kills_a_stream_whose_stop_is_still_pending() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    // The fake runner sees the cancel and sends no end: the stop is still pending.
    rig.unwatch_until_stopped(1);
    assert!(rig.rig.server.shutdown().is_none());
    assert_eq!(
        rig.runner.kills(),
        1,
        "shutdown left a stopping stream's group to its asynchronous stop"
    );
}

#[test]
fn an_entry_approved_again_under_a_new_hash_reloads_and_restarts() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    let first_hash = rig.spec().definition_hash;
    // The entry is edited: unapproved under its new hash, the stream stops.
    let edited = r#"{"version":1,"cli":[{"label":"tail","program":"/usr/bin/tail","args":["-F","log"],"mode":"stream"}]}"#;
    rig.settings.set_text(edited).unwrap();
    assert!(rig.cancelled(1), "the edited entry kept running");
    std::thread::sleep(QUIET);
    assert_eq!(rig.engine.runs(), 1, "a reload for an unapproved entry");

    // Approved under the new hash: one fresh `load`, and its stream starts.
    rig.settings.set_text(&approve_all(edited)).unwrap();
    assert_ne!(rig.spec().definition_hash, first_hash);
    assert!(
        rig.engine.wait_for_runs(2),
        "approving the edited entry asked for no reload"
    );
    rig.finish_with_stream(1, false);
    assert!(
        rig.runner.wait_for_starts(2),
        "the re-approved entry never started"
    );
    std::thread::sleep(QUIET);
    assert_eq!(rig.engine.runs(), 2, "more than one reload");
}

#[test]
fn an_unapproved_entry_never_starts() {
    let mut rig = Rig::start(ENTRY, short_grace());
    rig.land(false);
    std::thread::sleep(QUIET);
    assert!(rig.runner.starts().is_empty());
    assert!(rig.engine.runs() <= 1, "no reload for an unapproved entry");
}

#[test]
fn revoking_the_entry_stops_the_stream() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    rig.settings.set_text(ENTRY).unwrap();
    assert!(rig.cancelled(1), "the revoked entry kept running");
    std::thread::sleep(QUIET);
    assert_eq!(rig.runner.starts().len(), 1);
}

#[test]
fn the_spawn_is_admitted_only_while_approved_and_not_stopped() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    assert!(rig.runner.admits(0));
    // The runner asks just before its spawn: the newest settings answer, before the server has
    // seen them.
    rig.settings.set_text(ENTRY).unwrap();
    assert!(!rig.runner.admits(0), "a revoked entry was admitted");
    assert!(rig.cancelled(1), "the revoked entry kept running");
    // Approved again, the stopped process's start is still refused: only a new start may spawn.
    rig.settings.set_text(&approve_all(ENTRY)).unwrap();
    assert!(!rig.runner.admits(0), "a stopped start was admitted");
}

#[test]
fn a_trust_revoke_cancels_the_stream_on_the_same_turn() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    rig.trust.break_plugin(&rig.plugin_hash, "files changed");
    assert!(
        rig.cancelled(1),
        "the untrusted panel's stream kept running"
    );
    std::thread::sleep(QUIET);
    assert_eq!(rig.runner.starts().len(), 1, "an untrusted panel started");
}

#[test]
fn a_line_arrives_while_every_scheduled_run_is_held() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    let refreshed = rig
        .mcp
        .tool("refresh_panel", json!({"panel": rig.panel.clone()}));
    assert!(!refreshed.is_error, "{:?}", refreshed.body);
    assert!(rig.engine.wait_for_runs(2), "the refresh run never arrived");
    rig.feed("hello");
    let append = rig.next_append(ANSWER_WAIT).expect("an append");
    assert_eq!((append.result_id, append.from_seq), (1, 0));
    assert_eq!(texts(&[append]), ["hello"]);
    let answer = rig.result(1).unwrap();
    assert_eq!(answer.appended, 1);
    assert!(answer.result.as_str().contains("hello"));
    assert_eq!(rig.engine.runs(), 2, "the held run was still held");
}

#[test]
fn a_burst_of_400_lines_arrives_as_contiguous_appends() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    rig.feed_lines(400);
    let appends = rig.appends(400);
    assert!(appends.iter().all(|append| count(append) <= 100));
    assert!(appends.iter().all(|append| append.lines_dropped == 0));
    let expected: Vec<String> = (0..400).map(|i| format!("line {:03}", i % 1000)).collect();
    assert_eq!(texts(&appends), expected);
}

#[test]
fn a_burst_of_400_lines_arrives_contiguously_through_the_scripted_lane() {
    let mut rig = Rig::approved();
    rig.land(true);
    assert!(rig.runner.wait_for_starts(1));
    rig.feed_lines(400);
    let appends = rig.appends(400);
    assert!(appends.iter().all(|append| count(append) <= 100));
    assert!(rig.lane.batches().len() >= 4);
    assert_eq!(texts(&appends).len(), 400);
}

#[test]
fn a_failed_lines_run_counts_its_lines_as_dropped() {
    let mut rig = Rig::approved();
    rig.land(true);
    assert!(rig.runner.wait_for_starts(1));
    rig.lane.fail(true);
    rig.feed_lines(3);
    let append = rig.next_append(ANSWER_WAIT).expect("an append");
    assert_eq!(
        (append.from_seq, count(&append), append.lines_dropped),
        (0, 0, 3)
    );

    let answer = rig.result(1).unwrap();
    assert_eq!((answer.appended, answer.lines_dropped), (0, 3));
}

#[test]
fn a_pulled_result_has_the_appended_count_and_lines() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    rig.feed_lines(5);
    rig.appends(5);
    let answer = rig.result(1).unwrap();
    assert_eq!((answer.appended, answer.lines_dropped), (5, 0));
    let result: Value = serde_json::from_str(answer.result.as_str()).unwrap();
    assert_eq!(result["records"].as_array().unwrap().len(), 5);

    let gone = rig.result(2).unwrap_err();
    assert_eq!(gone.code, ErrorCode::ResultGone);
}

#[test]
fn shutdown_kills_every_stream_before_it_returns() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    assert!(rig.rig.server.shutdown().is_none());
    assert_eq!(
        rig.runner.kills(),
        1,
        "shutdown only asked the process to stop"
    );
}

/// The panel's `run.stream` in `panel_status`, polled until `done` holds.
fn stream_status(rig: &mut Rig, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let status = rig
            .mcp
            .tool("panel_status", json!({"panel": rig.panel.clone()}));
        assert!(!status.is_error, "{:?}", status.body);
        let stream = status.body["run"]["stream"].clone();
        if done(&stream) {
            return stream;
        }
        assert!(
            Instant::now() < deadline,
            "the stream never got to it: {stream}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn panel_status_shows_where_the_stream_stands() {
    let limits = StreamLimits {
        restart_first_ms: 60_000,
        ..short_grace()
    };
    let mut rig = Rig::start(&approve_all(ENTRY), limits);
    let listed = rig.mcp.call("tools/list", json!({}));
    let described = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "panel_status")
        .unwrap()["description"]
        .as_str()
        .unwrap()
        .to_owned();
    for needle in [
        "run.stream",
        "starting (asked for; the command hasn't been spawned yet)",
        "ending (it exited",
        "reload_backoff",
        "waiting_for_place (the host's 16 streams run)",
        "lines_dropped",
        "points_skipped",
    ] {
        assert!(described.contains(needle), "{needle}");
    }
    rig.place_and_approve();
    let before = rig
        .mcp
        .tool("panel_status", json!({"panel": rig.panel.clone()}));
    assert!(before.body["run"].is_object(), "{:?}", before.body);
    assert_eq!(
        before.body["run"]["stream"],
        Value::Null,
        "a panel with no stream yet"
    );

    rig.finish_with_stream(0, false);
    assert!(rig.runner.wait_for_starts(1));
    // The runner has the command but hasn't spawned it: it isn't running, and has no start.
    let starting = stream_status(&mut rig, |stream| !stream.is_null());
    assert_eq!(starting["state"], "starting");
    assert_eq!(starting["started_ms"], Value::Null);
    std::thread::sleep(QUIET);
    let still = stream_status(&mut rig, |_| true);
    assert_eq!(still["state"], "starting", "no spawn was acknowledged");

    let spawned_at = rig.rig.wall.now_unix_ms();
    rig.runner.spawned(0);
    rig.feed_lines(3);
    rig.appends(3);
    let running = stream_status(&mut rig, |stream| stream["appended"] == 3);
    assert_eq!(running["state"], "running");
    assert_eq!(running["label"], "tail");
    assert_eq!(running["started_ms"], spawned_at);
    assert_eq!(running["retry_in_ms"], Value::Null);
    assert_eq!(running["lines_dropped"], 0);
    assert_eq!(running["points_skipped"], 0);
    assert_eq!(running.as_object().unwrap().len(), 7, "{running}");
    let runs = rig.engine.runs();
    let refused = rig.mcp.tool(
        "refresh_panel",
        json!({
            "panel":rig.panel.clone(), "input":{"state":{"picked":"not followed"}}
        }),
    );
    assert_eq!(
        refused.body["error"],
        json!({
            "code":"invalid_field", "field":"input",
            "message":"invalid followed input for this panel"
        })
    );
    assert_eq!(stream_status(&mut rig, |_| true), running);
    assert_eq!(rig.engine.runs(), runs);

    // A step of the wall clock doesn't move the start.
    rig.rig.wall.advance(3_600_000);
    let stepped = stream_status(&mut rig, |_| true);
    assert_eq!(stepped["started_ms"], spawned_at);

    rig.runner.exited(0);
    let ending = stream_status(&mut rig, |stream| stream["state"] != "running");
    assert_eq!(ending["state"], "ending");
    assert_eq!(ending["started_ms"], spawned_at);

    rig.runner.end(0, StreamEnd::Exited(1));
    let restarting = stream_status(&mut rig, |stream| stream["state"] != "ending");
    assert_eq!(restarting["state"], "restarting");
    let retry = restarting["retry_in_ms"].as_u64().expect("a wait left");
    assert!((1..=60_000).contains(&retry), "{retry}");
    assert_eq!(restarting["started_ms"], Value::Null);

    rig.client
        .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    let stopped = stream_status(&mut rig, |stream| stream["state"] != "restarting");
    assert_eq!(stopped["state"], "stopped");
    assert_eq!(stopped["appended"], 0);
}

#[test]
fn an_ended_process_is_restarted_after_its_backoff() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    rig.runner.end(0, StreamEnd::Exited(1));
    assert!(rig.runner.wait_for_starts(2), "the stream wasn't restarted");
}

fn files_under(dir: &Path, found: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => files_under(&path, found),
            Ok(kind) if kind.is_file() => found.push(path),
            _ => {}
        }
    }
}

#[test]
fn a_line_is_written_to_no_file() {
    let mut rig = Rig::approved();
    rig.land(false);
    assert!(rig.runner.wait_for_starts(1));
    rig.feed("MARKER-7c1d9e4a-line");
    let appends = rig.appends(1);
    assert_eq!(texts(&appends), ["MARKER-7c1d9e4a-line"]);
    let mut files = Vec::new();
    files_under(rig.rig.dir.path(), &mut files);
    assert!(!files.is_empty(), "the temp root has no files to check");
    for file in files {
        let bytes = fs::read(&file).unwrap_or_default();
        let found = bytes
            .windows(b"MARKER-7c1d9e4a".len())
            .any(|window| window == b"MARKER-7c1d9e4a");
        assert!(!found, "a line reached {}", file.display());
    }
}
