//! The streams of charts and tables: their inbox, when a batch is mapped, what an answer changes,
//! what a new base takes over, and what waits for one connection. Explicit `Millis`, no process
//! and no loader.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use combine_protocol::{DaemonMessage, WireMessage};
use combined::core::{
    finish_update_run, sample_data_lines_json, stream_mode_of, Change, Descriptor, DescriptorSpec,
    Line, PendingUpdates, RecordTypeRegistry, RunInputs, RunReport, StreamEffect, StreamInbox,
    StreamKey, StreamLimits, StreamReport, StreamResult, StreamWorld, Streams, Update,
    UPDATE_FRAME_MAX_BYTES,
};
use combined::model::{Millis, PanelId, SpaceId};
use combined::ports::{
    LineReading, LoaderEngineError, LoaderOutput, LoaderRun, StreamMode, StreamRequest, StreamSpec,
    Trace,
};
use serde_json::{json, Value};

const WALL: u64 = 1_700_000_000_000;

#[derive(Default)]
struct World {
    watched: RefCell<BTreeSet<StreamKey>>,
    last_good: RefCell<BTreeMap<StreamKey, u64>>,
    revoked: Cell<bool>,
}

impl StreamWorld for World {
    fn watched(&self, key: &StreamKey) -> bool {
        self.watched.borrow().contains(key)
    }
    fn last_good(&self, key: &StreamKey) -> Option<u64> {
        self.last_good.borrow().get(key).copied()
    }
    fn approves(&self, _: &StreamSpec) -> bool {
        !self.revoked.get()
    }
    fn approves_label(&self, _: &StreamSpec) -> bool {
        !self.revoked.get()
    }
}

fn key(n: u32) -> StreamKey {
    StreamKey {
        space: SpaceId("/work/a".to_owned()),
        panel: PanelId::new(format!("p{n}")).unwrap(),
    }
}

fn descriptor(mode: StreamMode, y_axis: Option<(f64, f64)>) -> Descriptor {
    let (record_type, x_axis) = match mode {
        StreamMode::Log => ("combine/log@1", None),
        StreamMode::Points => ("combine/series@1", Some("time")),
        StreamMode::Replace => ("combine/series@1", Some("category")),
        StreamMode::Off => panic!("no stream"),
    };
    let descriptor = Descriptor::check(&DescriptorSpec {
        record_type,
        paging: None,
        columns: None,
        x_axis,
        y_axis,
        plugin: None,
    })
    .unwrap();
    assert_eq!(stream_mode_of(&descriptor), mode);
    descriptor
}

fn line(read: u64, text: &str) -> Line {
    Line {
        at_wall_ms: WALL + read,
        read_ms: Millis(read),
        text: text.to_owned(),
    }
}

fn point(second: u32, y: u32) -> Value {
    json!({"series": "cpu", "x": format!("2026-12-30T10:00:{second:02}Z"), "y": y})
}

fn bar(name: &str, y: u32) -> Value {
    json!({"series": "disk", "x": name, "y": y})
}

/// A set of streams and the world around them.
struct Rig {
    world: World,
    streams: Streams,
}

/// A process that was started.
struct Started {
    gen: u64,
    inbox: Arc<StreamInbox>,
}

/// What a landing brings, besides its panel, result and time.
struct Landing {
    mode: StreamMode,
    program: &'static str,
    base: Value,
    /// By the wall clock, after [`WALL`].
    as_of: u64,
    y_axis: Option<(f64, f64)>,
}

fn landing(mode: StreamMode) -> Landing {
    Landing {
        mode,
        program: "top",
        base: json!([]),
        as_of: 0,
        y_axis: None,
    }
}

impl Rig {
    fn new() -> Rig {
        Rig {
            world: World::default(),
            streams: Streams::new(StreamLimits::production()),
        }
    }

    fn land(&mut self, key: &StreamKey, id: u64, landing: Landing, now: u64) {
        self.world.watched.borrow_mut().insert(key.clone());
        self.world.last_good.borrow_mut().insert(key.clone(), id);
        self.streams.result_landed(
            key.clone(),
            id,
            Arc::from(landing.base.to_string()),
            WALL + landing.as_of,
            Some(StreamRequest {
                spec: StreamSpec {
                    label: "top".to_owned(),
                    definition_hash: "h".to_owned(),
                    program: landing.program.to_owned(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                },
                on_lines: true,
                mode: landing.mode,
                window_secs: None,
            }),
            RunInputs {
                source: Arc::from(format!("// {id}")),
                params: Arc::from("{}"),
                descriptor: descriptor(landing.mode, landing.y_axis),
            },
            Millis(now),
            &self.world,
        );
    }

    /// The effects since the last call.
    fn effects(&mut self) -> Vec<StreamEffect> {
        self.streams.take_effects()
    }

    fn tick(&mut self, now: u64) -> Vec<StreamEffect> {
        self.streams.tick(Millis(now), &self.world);
        self.effects()
    }

    fn mapped(
        &mut self,
        key: &StreamKey,
        batch: u64,
        records: Value,
        now: u64,
    ) -> Vec<StreamEffect> {
        self.answered(key, batch, returned(&records), now)
    }

    fn answered(
        &mut self,
        key: &StreamKey,
        batch: u64,
        run: Result<LoaderRun, LoaderEngineError>,
        now: u64,
    ) -> Vec<StreamEffect> {
        self.streams.mapped(key, batch, run, Millis(now));
        self.effects()
    }

    /// Reads one line at `at` and gives its batch, cut when due.
    fn batch(&mut self, started: &Started, text: &str, at: u64, due: u64) -> u64 {
        started.inbox.push(started.gen, line(at, text));
        let maps = maps(&self.tick(due));
        assert_eq!(maps.len(), 1, "one batch at {due}");
        assert_eq!(texts(&maps[0].1), [text]);
        maps[0].0
    }

    fn result(&self, key: &StreamKey, id: u64) -> StreamResult {
        self.streams.result(key, id).expect("a held result")
    }
}

/// One started stream of this mode.
fn started(mode: StreamMode) -> (Rig, StreamKey, Started) {
    let (mut rig, key) = (Rig::new(), key(1));
    rig.land(&key, 7, landing(mode), 0);
    let mut starts = starts(rig.effects());
    assert_eq!(starts.len(), 1);
    (rig, key, starts.remove(0))
}

fn starts(effects: Vec<StreamEffect>) -> Vec<Started> {
    effects
        .into_iter()
        .filter_map(|effect| match effect {
            StreamEffect::Start {
                gen,
                inbox,
                command,
                ..
            } => {
                assert_eq!(command.reading, LineReading::Data);
                inbox.begin(gen);
                Some(Started { gen, inbox })
            }
            _ => None,
        })
        .collect()
}

fn maps(effects: &[StreamEffect]) -> Vec<(u64, String)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            StreamEffect::Map {
                batch, lines_json, ..
            } => Some((*batch, lines_json.clone())),
            _ => None,
        })
        .collect()
}

fn texts(lines_json: &str) -> Vec<String> {
    let lines: Vec<Value> = serde_json::from_str(lines_json).unwrap();
    lines
        .iter()
        .map(|line| line["text"].as_str().unwrap().to_owned())
        .collect()
}

fn updates(effects: &[StreamEffect]) -> Vec<Arc<Update>> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            StreamEffect::Update(update) => Some(Arc::clone(update)),
            _ => None,
        })
        .collect()
}

fn reports(effects: &[StreamEffect]) -> Vec<StreamReport> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            StreamEffect::Report(report) => Some(report.clone()),
            _ => None,
        })
        .collect()
}

fn run_of(output: LoaderOutput) -> Result<LoaderRun, LoaderEngineError> {
    Ok(LoaderRun {
        output,
        trace: Trace::new(),
        finished_ms: WALL,
        stream: None,
    })
}

fn returned(records: &Value) -> Result<LoaderRun, LoaderEngineError> {
    run_of(LoaderOutput::Returned(records.to_string()))
}

fn records(text: &str) -> Value {
    serde_json::from_str::<Value>(text).unwrap()
}

// which panels stream

#[test]
fn a_paged_table_and_other_types_do_not_stream() {
    let of = |record_type, paging| {
        let columns = vec![combined::core::ColumnSpec {
            id: "a",
            label: "A",
            column_type: "text",
            highlight: false,
        }];
        let columns = (record_type == "combine/row@1").then_some(columns);
        let spec = DescriptorSpec {
            record_type,
            paging,
            columns,
            x_axis: None,
            y_axis: None,
            plugin: None,
        };
        stream_mode_of(&Descriptor::check(&spec).unwrap())
    };
    assert_eq!(of("combine/row@1", None), StreamMode::Replace);
    assert_eq!(
        of("combine/row@1", Some(("append", "/key"))),
        StreamMode::Off
    );
    assert_eq!(of("combine/issue@1", None), StreamMode::Off);
}

// the inbox

#[test]
fn a_full_inbox_drops_its_oldest_line_and_counts_it_once() {
    let inbox = StreamInbox::for_data(&StreamLimits::production());
    inbox.begin(1);
    assert!(inbox.push(1, line(0, "l0")), "the first line wakes");
    for n in 1..40 {
        assert!(!inbox.push(1, line(0, &format!("l{n}"))));
    }
    // A token is back, and the inbox is full: the oldest goes. When it filled stays.
    assert!(!inbox.push(1, line(50, "l40")));
    assert_eq!(inbox.waiting(), (40, Some(Millis(0))));
    let (lines, dropped) = inbox.take(usize::MAX);
    assert_eq!((lines[0].text.as_str(), dropped), ("l1", 1));
    assert_eq!(lines[39].text, "l40");
    assert_eq!(inbox.waiting(), (0, None));
}

#[test]
fn a_line_refused_by_rate_pushes_none_out() {
    let inbox = StreamInbox::for_data(&StreamLimits::production());
    inbox.begin(1);
    for n in 0..41 {
        inbox.push(1, line(0, &format!("l{n}")));
    }
    let (lines, dropped) = inbox.take(usize::MAX);
    assert_eq!((lines.len(), dropped), (40, 1));
    assert_eq!(
        (lines[0].text.as_str(), lines[39].text.as_str()),
        ("l0", "l39")
    );
}

#[test]
fn a_full_inbox_by_size_drops_its_oldest_lines() {
    let inbox = StreamInbox::for_data(&StreamLimits::production());
    inbox.begin(1);
    // Each control character takes six bytes of JSON text: one such line fits, two don't.
    let long = "\u{1}".repeat(65_536);
    for start in ["a", "b", "c"] {
        inbox.push(1, line(0, &format!("{start}{}", &long[1..])));
    }
    let (lines, dropped) = inbox.take(usize::MAX);
    assert_eq!((lines.len(), dropped), (1, 2));
    assert!(lines[0].text.starts_with('c'));
    assert_eq!(lines[0].text.len(), 65_536);
}

#[test]
fn a_line_that_is_too_long_counts_once_and_takes_no_token() {
    let inbox = StreamInbox::for_data(&StreamLimits::production());
    inbox.begin(1);
    inbox.too_long(1);
    inbox.too_long(0);
    for n in 0..40 {
        inbox.push(1, line(0, &format!("l{n}")));
    }
    let (lines, dropped) = inbox.take(usize::MAX);
    assert_eq!((lines.len(), dropped), (40, 1));
}

#[test]
fn sample_lines_are_given_as_they_are() {
    let text = "\u{1b}[0m \"quoted\" ".repeat(500);
    let lines = sample_data_lines_json(std::slice::from_ref(&text), WALL + 5);
    let lines: Value = serde_json::from_str(&lines).unwrap();
    assert_eq!(
        lines,
        json!([{"at": "2023-11-14T22:13:20.005Z", "text": text}])
    );
}

// batches

#[test]
fn a_batch_goes_after_100_ms_and_the_next_500_ms_after_it() {
    let (mut rig, key, started) = started(StreamMode::Replace);
    assert!(started.inbox.push(started.gen, line(0, "a")));
    rig.streams.lines_waiting(&key, started.gen, Millis(0));
    assert_eq!(rig.streams.next_deadline(), Some(Millis(100)));
    assert!(rig.tick(99).is_empty());
    let first = maps(&rig.tick(100));
    assert_eq!(first.len(), 1);

    started.inbox.push(started.gen, line(150, "b"));
    assert!(rig.tick(160).is_empty(), "one run a panel");
    assert_eq!(rig.streams.next_deadline(), None);
    let effects = rig.mapped(&key, first[0].0, json!([]), 200);
    assert!(maps(&effects).is_empty());
    assert_eq!(rig.streams.next_deadline(), Some(Millis(600)));
    started.inbox.push(started.gen, line(400, "c"));
    assert!(maps(&rig.tick(599)).is_empty());
    let second = maps(&rig.tick(600));
    assert_eq!(texts(&second[0].1), ["b", "c"]);
}

#[test]
fn a_line_left_when_the_process_ends_is_still_mapped() {
    let (mut rig, key, started) = started(StreamMode::Replace);
    started.inbox.push(started.gen, line(0, "a"));
    let end = combined::ports::StreamEnd::Exited(0);
    rig.streams
        .ended(&key, started.gen, end, Millis(10), &rig.world);
    let effects = rig.tick(100);
    assert_eq!(texts(&maps(&effects)[0].1), ["a"]);
    assert!(reports(&effects).is_empty(), "restarting is live");
}

// a chart's points

#[test]
fn points_are_added_and_told_with_how_many_are_kept() {
    let (mut rig, key, started) = started(StreamMode::Points);
    let batch = rig.batch(&started, "a", 0, 100);
    let effects = rig.mapped(&key, batch, json!([point(2, 2), point(1, 1)]), 120);
    let update = &updates(&effects)[0];
    assert_eq!((update.result_id, update.updated_ms), (7, WALL));
    let Change::Points {
        from_seq,
        records: added,
        kept,
    } = &update.change
    else {
        panic!("expected points");
    };
    assert_eq!((*from_seq, *kept), (0, 2));
    assert_eq!(
        records(&added[0]),
        point(1, 1),
        "in the order of their times"
    );

    let batch = rig.batch(&started, "b", 700, 800);
    let effects = rig.mapped(&key, batch, json!([point(3, 3)]), 820);
    assert!(matches!(
        updates(&effects)[0].change,
        Change::Points {
            from_seq: 2,
            kept: 3,
            ..
        }
    ));
    let result = rig.result(&key, 7);
    assert_eq!(result.appended, 3);
    assert_eq!(
        records(&result.text)["records"],
        json!([point(1, 1), point(2, 2), point(3, 3)])
    );
    let stream = result.stream.unwrap();
    assert!(stream.live);
    assert_eq!(
        (stream.points_skipped, stream.updated_ms),
        (0, Some(WALL + 700))
    );
}

/// 40 lines of 8 series.
#[test]
fn a_batch_of_320_points_is_taken_whole() {
    let (mut rig, key, started) = started(StreamMode::Points);
    let batch = rig.batch(&started, "x", 0, 100);
    let points: Vec<Value> = (0..320)
        .map(|n| {
            let mut point = point(n / 8, n);
            point["series"] = json!(format!("core {}", n % 8));
            point
        })
        .collect();
    rig.mapped(&key, batch, json!(points), 110);
    assert_eq!(rig.result(&key, 7).appended, 320);
}

#[test]
fn points_say_how_many_lines_were_dropped_so_far() {
    let (mut rig, key, started) = started(StreamMode::Points);
    started.inbox.too_long(started.gen);
    let batch = rig.batch(&started, "x", 0, 100);
    let effects = rig.mapped(&key, batch, json!([point(1, 1)]), 110);
    let Some(DaemonMessage::PanelResultAppend(append)) = updates(&effects)[0].message() else {
        panic!("expected points");
    };
    assert_eq!(append.lines_dropped, 1);
}

#[test]
fn a_batch_of_older_points_changes_nothing_but_the_count() {
    let (mut rig, key, started) = started(StreamMode::Points);
    let batch = rig.batch(&started, "a", 0, 100);
    rig.mapped(&key, batch, json!([point(30, 1)]), 120);
    let batch = rig.batch(&started, "b", 700, 800);
    let effects = rig.mapped(&key, batch, json!([point(10, 1), point(20, 1)]), 820);
    assert!(updates(&effects).is_empty());
    assert_eq!(
        reports(&effects),
        [StreamReport {
            key: key.clone(),
            result_id: 7,
            live: true,
            lines_dropped: 0,
            points_skipped: 2,
        }]
    );
    let stream = rig.result(&key, 7).stream.unwrap();
    assert_eq!(
        (stream.points_skipped, stream.updated_ms),
        (2, Some(WALL)),
        "the age stays that of the last change"
    );
}

#[test]
fn a_refused_answer_counts_its_lines_and_changes_nothing() {
    let wrong = json!([point(5, 5), {"series": "cpu", "x": "soon", "y": 1}]);
    let many: Vec<Value> = (0..1_001).map(|_| point(5, 5)).collect();
    let large: Vec<Value> = (0..20)
        .map(|n| json!({"series": "s".repeat(4_000), "x": n.to_string(), "y": 1}))
        .collect();
    let failed = Err(LoaderEngineError::Unavailable("gone".to_owned()));
    for (mode, run) in [
        (StreamMode::Points, returned(&wrong)),
        (StreamMode::Points, returned(&json!(many))),
        (StreamMode::Replace, returned(&json!(large))),
        (StreamMode::Replace, returned(&json!({"records": []}))),
        (StreamMode::Replace, failed),
    ] {
        let (mut rig, key, started) = started(mode);
        let batch = rig.batch(&started, "a", 0, 100);
        let effects = rig.answered(&key, batch, run, 120);
        assert!(updates(&effects).is_empty());
        let reports = reports(&effects);
        assert_eq!((reports.len(), reports[0].lines_dropped), (1, 1));
        let result = rig.result(&key, 7);
        assert_eq!((result.appended, result.lines_dropped), (0, 1));
        assert_eq!(result.stream.unwrap().updated_ms, None);
    }
}

#[test]
fn a_streamed_row_needs_a_key() {
    let descriptor = Descriptor::check(&DescriptorSpec {
        record_type: "combine/row@1",
        paging: None,
        columns: Some(vec![combined::core::ColumnSpec {
            id: "a",
            label: "A",
            column_type: "text",
            highlight: false,
        }]),
        x_axis: None,
        y_axis: None,
        plugin: None,
    })
    .unwrap();
    let check = |key: &str| {
        let run = returned(&json!([{"key": key, "cells": {"a": "x"}}])).unwrap();
        finish_update_run(RecordTypeRegistry::shipped().unwrap(), &descriptor, &run)
    };
    assert!(matches!(check("k"), RunReport::Valid(_)));
    let RunReport::Failed(failure) = check("") else {
        panic!("an empty key passed");
    };
    assert_eq!(
        (failure.index, failure.pointer.as_deref()),
        (Some(0), Some("/key"))
    );
}

// a table's rows, or a bar chart's bars

#[test]
fn an_answer_takes_the_place_of_all_records() {
    let (mut rig, key, started) = started(StreamMode::Replace);
    for (n, bars) in [json!([bar("a", 1), bar("b", 2)]), json!([])]
        .into_iter()
        .enumerate()
    {
        let at = n as u64 * 700;
        let batch = rig.batch(&started, "x", at, at + 100);
        let effects = rig.mapped(&key, batch, bars.clone(), at + 120);
        let Change::Replace { seq, records: now } = &updates(&effects)[0].change else {
            panic!("expected a replacement");
        };
        assert_eq!(*seq, n as u64 + 1);
        assert_eq!(now.len(), bars.as_array().unwrap().len());
        assert_eq!(records(&rig.result(&key, 7).text)["records"], bars);
    }
}

#[test]
fn undefined_changes_nothing() {
    let (mut rig, key, started) = started(StreamMode::Replace);
    let batch = rig.batch(&started, "x", 0, 100);
    let effects = rig.answered(&key, batch, run_of(LoaderOutput::NoValue), 120);
    assert!(effects.is_empty());
    let result = rig.result(&key, 7);
    assert_eq!((result.appended, result.lines_dropped), (0, 0));
}

// where the stream stands

#[test]
fn drops_are_told_at_once_and_then_every_500_ms() {
    let (mut rig, _key, started) = started(StreamMode::Replace);
    started.inbox.too_long(started.gen);
    let told = reports(&rig.tick(1_000));
    assert_eq!((told[0].lines_dropped, told[0].live), (1, true));
    started.inbox.too_long(started.gen);
    assert!(rig.tick(1_499).is_empty());
    assert_eq!(rig.streams.next_deadline(), None, "no timer for the counts");
    assert_eq!(reports(&rig.tick(1_500))[0].lines_dropped, 2);
    assert!(rig.tick(3_000).is_empty());
}

#[test]
fn a_revoked_stream_is_told_as_not_live_and_keeps_its_counts() {
    let (mut rig, key, started) = started(StreamMode::Replace);
    started.inbox.too_long(started.gen);
    rig.tick(1_000);
    let batch = rig.batch(&started, "x", 1_000, 1_100);
    rig.world.revoked.set(true);
    let effects = rig.tick(1_110);
    assert!(matches!(effects[0], StreamEffect::Stop { .. }));
    let told = &reports(&effects)[0];
    assert_eq!(
        (told.live, told.lines_dropped, told.result_id),
        (false, 1, 7)
    );
    assert!(rig.streams.live(&key, 7).is_none());
    // The run under way answers to no one.
    assert!(rig
        .mapped(&key, batch, json!([bar("a", 1)]), 1_120)
        .is_empty());
    let base = r#"[{"series":"disk","x":"a","y":1}]"#;
    let result = rig.streams.result_or_base(&key, 7, base, |_| true).unwrap();
    assert_eq!((result.text.as_str(), result.appended), (base, 0));
    assert!(!result.stream.unwrap().live);
}

/// The reader counts a line it can't keep without waking the loop, so a stop may come before the
/// count was taken.
#[test]
fn a_line_dropped_right_before_the_stop_is_told_with_it() {
    let (mut rig, key, started) = started(StreamMode::Replace);
    started.inbox.too_long(started.gen);
    rig.world.revoked.set(true);
    let told = &reports(&rig.tick(10))[0];
    assert_eq!((told.live, told.lines_dropped), (false, 1));
    let pulled = rig.streams.result_or_base(&key, 7, "[]", |_| true).unwrap();
    assert_eq!(pulled.lines_dropped, 1);
}

/// The approval can go before the stop is seen. A pull in between gets nothing the stream made.
#[test]
fn a_pull_of_an_entry_no_longer_approved_gets_the_base() {
    let (mut rig, key, started) = started(StreamMode::Replace);
    let batch = rig.batch(&started, "x", 0, 100);
    rig.mapped(&key, batch, json!([bar("a", 1)]), 110);
    let pull = |approved: bool| {
        let result = rig.streams.result_or_base(&key, 7, "[]", |_| approved);
        let result = result.unwrap();
        let stream = result.stream.unwrap();
        (
            result.appended,
            result.text != "[]",
            stream.live,
            stream.updated_ms.is_some(),
        )
    };
    assert_eq!(pull(true), (1, true, true, true));
    assert_eq!(pull(false), (0, false, false, false));
}

#[test]
fn a_run_asked_for_as_its_stream_stops_never_starts() {
    let (mut rig, key, started) = started(StreamMode::Replace);
    started.inbox.push(started.gen, line(0, "x"));
    rig.streams.lines_waiting(&key, started.gen, Millis(100));
    rig.world.revoked.set(true);
    let effects = rig.tick(100);
    assert!(maps(&effects).is_empty(), "{effects:?}");
    // It takes no place on the lane either.
    rig.world.revoked.set(false);
    rig.land(&key, 8, landing(StreamMode::Replace), 200);
    let again = starts(rig.effects()).remove(0);
    rig.batch(&again, "y", 200, 300);
}

// a new base

#[test]
fn a_new_base_maps_the_batch_under_way_again_alone_and_first() {
    let (mut rig, key, started) = started(StreamMode::Points);
    let old = rig.batch(&started, "a", 0, 100);
    started.inbox.push(started.gen, line(110, "b"));
    rig.land(&key, 8, landing(StreamMode::Points), 120);
    assert!(
        maps(&rig.effects()).is_empty(),
        "the old run still takes the panel's turn"
    );
    // A second base before the replay went: still the one batch.
    rig.land(&key, 9, landing(StreamMode::Points), 130);
    let effects = rig.mapped(&key, old, json!([point(1, 1)]), 140);
    assert!(updates(&effects).is_empty(), "the old answer is ignored");
    let replay = maps(&effects);
    assert_eq!(texts(&replay[0].1), ["a"]);
    let StreamEffect::Map { request, .. } = &effects[0] else {
        panic!("expected only the replay");
    };
    assert_eq!(request.source, "// 9", "with the new loader");

    // A third while the replay runs: the same lines once more.
    rig.land(&key, 10, landing(StreamMode::Points), 150);
    rig.effects();
    let again = maps(&rig.mapped(&key, replay[0].0, json!([point(1, 1)]), 160));
    assert_eq!(texts(&again[0].1), ["a"]);
    let effects = rig.mapped(&key, again[0].0, json!([point(1, 1)]), 170);
    assert_eq!(updates(&effects)[0].result_id, 10);
    assert_eq!(texts(&maps(&rig.tick(660))[0].1), ["b"]);
    assert_eq!(rig.result(&key, 10).lines_dropped, 0);
}

#[test]
fn a_new_base_of_a_table_forgets_the_lines_read_before_it() {
    let (mut rig, key, started) = started(StreamMode::Replace);
    let old = rig.batch(&started, "a", 0, 100);
    started.inbox.push(started.gen, line(110, "b"));
    started.inbox.push(started.gen, line(150, "c"));
    let base = Landing {
        as_of: 150,
        ..landing(StreamMode::Replace)
    };
    rig.land(&key, 8, base, 200);
    let effects = rig.mapped(&key, old, json!([bar("a", 1)]), 210);
    assert!(effects.is_empty(), "nothing to map again");
    assert_eq!(texts(&maps(&rig.tick(600))[0].1), ["c"]);
    assert_eq!(rig.result(&key, 8).lines_dropped, 0);
}

/// The reader can pause between reading a line and handing it over, while the base lands.
#[test]
fn a_line_read_before_a_tables_base_and_handed_over_after_it_is_forgotten() {
    let (mut rig, key, started) = started(StreamMode::Replace);
    let base = Landing {
        as_of: 150,
        ..landing(StreamMode::Replace)
    };
    rig.land(&key, 8, base, 200);
    assert!(!started.inbox.push(started.gen, line(110, "old")));
    assert!(rig.tick(400).is_empty(), "neither mapped nor counted");
    // Read after the base landed: newer, also when the wall clock was set back meanwhile.
    let behind = Line {
        at_wall_ms: WALL - 3_600_000,
        ..line(410, "new")
    };
    assert!(started.inbox.push(started.gen, behind));
    assert_eq!(texts(&maps(&rig.tick(510))[0].1), ["new"]);
    assert_eq!(rig.result(&key, 8).lines_dropped, 0);
}

/// A `load` can take longer than a line: what was applied meanwhile is newer than its base.
#[test]
fn a_new_base_of_a_table_takes_over_what_was_applied_since_its_as_of() {
    let (mut rig, key, started) = started(StreamMode::Replace);
    let as_of = |as_of| Landing {
        as_of,
        ..landing(StreamMode::Replace)
    };
    let one = rig.batch(&started, "one", 300, 400);
    rig.mapped(&key, one, json!([bar("a", 1)]), 410);
    let two = rig.batch(&started, "two", 800, 900);

    // A client that pulls before the replay is through never sees the table go back to the base.
    let kept = |rig: &Rig, id| {
        let result = rig.result(&key, id);
        assert_eq!(records(&result.text)["records"], json!([bar("a", 1)]));
        assert_eq!(result.appended, 1);
        assert_eq!(result.stream.and_then(|s| s.updated_ms), Some(WALL + 300));
    };
    // Both were read after 200: the applied one first, then the one under way.
    rig.land(&key, 8, as_of(200), 1_000);
    rig.effects();
    kept(&rig, 8);
    let replay = maps(&rig.mapped(&key, two, json!([bar("a", 2)]), 1_010));
    assert_eq!(texts(&replay[0].1), ["one"]);
    // A second base before the replay is through changes neither.
    rig.land(&key, 9, as_of(250), 1_020);
    rig.effects();
    kept(&rig, 9);
    let replay = maps(&rig.mapped(&key, replay[0].0, json!([bar("a", 1)]), 1_030));
    assert_eq!(texts(&replay[0].1), ["one"]);
    let replay = maps(&rig.mapped(&key, replay[0].0, json!([bar("a", 1)]), 1_040));
    assert_eq!(texts(&replay[0].1), ["two"]);
    rig.mapped(&key, replay[0].0, json!([bar("a", 2)]), 1_050);
    let result = rig.result(&key, 9);
    assert_eq!(records(&result.text)["records"], json!([bar("a", 2)]));
    assert_eq!(result.lines_dropped, 0);

    // A base as of a later time is newer than both.
    rig.land(&key, 10, as_of(900), 2_000);
    assert!(maps(&rig.tick(3_000)).is_empty());
    assert_eq!(rig.result(&key, 10).appended, 0);
}

/// Records made for another descriptor can't stand in the new base.
#[test]
fn a_new_base_with_another_descriptor_shows_until_the_replay_is_through() {
    let (mut rig, key, started) = started(StreamMode::Replace);
    let one = rig.batch(&started, "one", 300, 400);
    rig.mapped(&key, one, json!([bar("a", 1)]), 410);
    let other = Landing {
        as_of: 200,
        y_axis: Some((0.0, 10.0)),
        ..landing(StreamMode::Replace)
    };
    rig.land(&key, 8, other, 1_000);
    assert_eq!(rig.result(&key, 8).appended, 0);
}

/// Promise: with a full inbox and a run of the largest batch under way, a refresh loses nothing.
#[test]
fn a_new_base_with_a_full_inbox_and_a_large_run_drops_nothing() {
    let (mut rig, key, started) = started(StreamMode::Points);
    let wide = "x".repeat(65_000);
    for n in 0..8 {
        started.inbox.push(started.gen, line(n, &wide));
    }
    let old = maps(&rig.tick(107)).remove(0);
    assert_eq!(texts(&old.1).len(), 8, "half a MiB in one run");
    for n in 0..8 {
        started.inbox.push(started.gen, line(2_000 + n, &wide));
    }
    rig.land(&key, 8, landing(StreamMode::Points), 2_100);
    rig.effects();
    let replay = maps(&rig.mapped(&key, old.0, json!([]), 2_110));
    assert_eq!(replay[0].1, old.1);
    rig.mapped(&key, replay[0].0, json!([]), 2_120);
    assert_eq!(texts(&maps(&rig.tick(2_610))[0].1).len(), 8);
    assert_eq!(rig.result(&key, 8).lines_dropped, 0);
}

#[test]
fn a_plugin_update_to_another_mode_starts_anew_without_the_old_lines() {
    let (mut rig, key, started) = started(StreamMode::Points);
    let old = rig.batch(&started, "a", 0, 100);
    started.inbox.push(started.gen, line(110, "b"));
    rig.land(&key, 8, landing(StreamMode::Replace), 120);
    let effects = rig.effects();
    assert!(matches!(effects[0], StreamEffect::Stop { gen, .. } if gen == started.gen));
    let new = starts(effects).remove(0);
    assert_ne!(new.gen, started.gen);
    assert!(rig.mapped(&key, old, json!([bar("a", 1)]), 130).is_empty());
    let batch = rig.batch(&new, "c", 200, 300);
    let effects = rig.mapped(&key, batch, json!([bar("a", 2)]), 310);
    assert!(matches!(
        updates(&effects)[0].change,
        Change::Replace { seq: 1, .. }
    ));
}

#[test]
fn another_command_starts_anew_without_the_old_lines() {
    let (mut rig, key, started) = started(StreamMode::Points);
    let old = rig.batch(&started, "a", 0, 100);
    started.inbox.push(started.gen, line(110, "b"));
    let base = Landing {
        program: "other",
        ..landing(StreamMode::Points)
    };
    rig.land(&key, 8, base, 120);
    let effects = rig.effects();
    assert!(matches!(effects[0], StreamEffect::Stop { .. }));
    let new = starts(effects).remove(0);
    assert!(!started.inbox.push(started.gen, line(130, "c")));
    assert!(rig.mapped(&key, old, json!([point(1, 1)]), 140).is_empty());
    let batch = rig.batch(&new, "d", 200, 300);
    let effects = rig.mapped(&key, batch, json!([point(2, 2)]), 310);
    assert_eq!(updates(&effects)[0].result_id, 8);
}

// the lane

#[test]
fn runs_of_stopped_streams_keep_their_places_and_new_ones_wait_in_order() {
    let mut rig = Rig::new();
    let old: Vec<StreamKey> = (0..16).map(key).collect();
    for (n, key) in old.iter().enumerate() {
        rig.land(key, n as u64 + 1, landing(StreamMode::Replace), 0);
    }
    for started in starts(rig.effects()) {
        started.inbox.push(started.gen, line(0, "old"));
    }
    let running = maps(&rig.tick(100));
    assert_eq!(running.len(), 16);
    for key in &old {
        rig.world.last_good.borrow_mut().remove(key);
    }
    rig.streams.sync(Millis(110), &rig.world);
    rig.effects();

    let new: Vec<StreamKey> = (20..36).map(key).collect();
    for (n, key) in new.iter().enumerate() {
        rig.land(key, n as u64 + 50, landing(StreamMode::Replace), 120);
    }
    // Each one's line is read 1 ms before that of the one before it.
    let started = starts(rig.effects());
    assert_eq!(started.len(), 16);
    for (n, started) in started.iter().enumerate() {
        let at = 200 - n as u64;
        started
            .inbox
            .push(started.gen, line(at, &format!("new {n}")));
    }
    for now in 285..=400 {
        assert!(maps(&rig.tick(now)).is_empty(), "every place is taken");
    }
    assert_eq!(rig.streams.next_deadline(), None, "no busy timer");

    for (n, went) in [(3, "new 15"), (4, "new 14")] {
        let maps = maps(&rig.mapped(&old[n], running[n].0, json!([]), 410));
        assert_eq!(maps.len(), 1, "one place, one run");
        assert_eq!(texts(&maps[0].1), [went]);
    }
}

/// Promise: a run that hangs holds its own panel's lines and one place. The 15 other streams go
/// on batch after batch, and its own waiting lines go as one batch when it answers.
#[test]
fn a_hanging_run_holds_back_only_its_own_panel() {
    let mut rig = Rig::new();
    let keys: Vec<StreamKey> = (0..16).map(key).collect();
    for (n, key) in keys.iter().enumerate() {
        rig.land(key, n as u64 + 1, landing(StreamMode::Replace), 0);
    }
    let started = starts(rig.effects());
    for started in &started {
        started.inbox.push(started.gen, line(0, "round 0"));
    }
    let mut running = maps(&rig.tick(100));
    assert_eq!(running.len(), 16);
    let hanging = running.remove(0).0;
    for round in 1..=4 {
        let at = round * 500;
        for (key, (batch, _)) in keys[1..].iter().zip(&running) {
            let effects = rig.mapped(key, *batch, json!([bar("a", 1)]), at);
            assert_eq!(updates(&effects).len(), 1);
        }
        for started in &started {
            started
                .inbox
                .push(started.gen, line(at, &format!("round {round}")));
        }
        running = maps(&rig.tick(at + 100));
        assert_eq!(running.len(), 15, "round {round}");
    }
    let next = maps(&rig.mapped(&keys[0], hanging, json!([]), 2_200));
    assert_eq!(
        texts(&next[0].1),
        ["round 1", "round 2", "round 3", "round 4"]
    );
    for (n, key) in keys.iter().enumerate() {
        assert_eq!(rig.result(key, n as u64 + 1).lines_dropped, 0);
    }
}

// what waits for one connection

fn points(key: &StreamKey, from_seq: u64, count: usize, pad: usize) -> Arc<Update> {
    let record = point(1, 1).to_string() + &" ".repeat(pad);
    Arc::new(Update {
        key: key.clone(),
        result_id: 7,
        change: Change::Points {
            from_seq,
            records: vec![Arc::from(record); count],
            kept: 500,
        },
        updated_ms: WALL + from_seq,
        lines_dropped: 0,
    })
}

fn table(key: &StreamKey, seq: u64, pad: usize) -> Arc<Update> {
    let record = bar("a", 1).to_string() + &" ".repeat(pad);
    Arc::new(Update {
        key: key.clone(),
        result_id: 7,
        change: Change::Replace {
            seq,
            records: vec![Arc::from(record)],
        },
        updated_ms: WALL,
        lines_dropped: 0,
    })
}

/// A table's update whose whole frame is `bytes`.
fn table_of(key: &StreamKey, bytes: usize) -> Arc<Update> {
    table(key, 1, bytes - table(key, 1, 0).frame_bytes().unwrap())
}

fn seqs(messages: &[DaemonMessage]) -> Vec<(String, u64)> {
    messages
        .iter()
        .map(|message| match message {
            DaemonMessage::PanelResultAppend(m) => (m.panel.clone(), m.from_seq),
            DaemonMessage::PanelResultReplace(m) => (m.panel.clone(), m.seq),
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

#[test]
fn an_update_of_exactly_the_largest_frame_goes_and_one_byte_more_does_not() {
    let key = key(1);
    let largest = table_of(&key, UPDATE_FRAME_MAX_BYTES);
    let sent = largest.message().unwrap().encode().unwrap();
    assert_eq!(sent.len(), UPDATE_FRAME_MAX_BYTES);
    let mut waiting = PendingUpdates::default();
    waiting.push(&table_of(&key, UPDATE_FRAME_MAX_BYTES + 1));
    assert!(waiting.is_empty());
    waiting.push(&largest);
    let (messages, bytes) = waiting.take(|_| true);
    assert_eq!((messages.len(), bytes), (1, UPDATE_FRAME_MAX_BYTES));
}

#[test]
fn a_table_keeps_its_place_and_only_its_newest_records() {
    let mut waiting = PendingUpdates::default();
    waiting.push(&table(&key(1), 1, 0));
    waiting.push(&table(&key(2), 1, 0));
    waiting.push(&table(&key(1), 4, 0));
    let (messages, _) = waiting.take(|_| true);
    assert_eq!(
        seqs(&messages),
        [("p1".to_owned(), 4), ("p2".to_owned(), 1)]
    );
}

#[test]
fn points_are_joined_while_they_fit_and_else_leave_a_gap() {
    let mut waiting = PendingUpdates::default();
    waiting.push(&points(&key(1), 0, 2, 0));
    waiting.push(&points(&key(1), 2, 3, 0));
    let (messages, _) = waiting.take(|_| true);
    let [DaemonMessage::PanelResultAppend(joined)] = &messages[..] else {
        panic!("expected one append, got {messages:?}");
    };
    assert_eq!(
        records(joined.records.as_str()).as_array().unwrap().len(),
        5
    );
    assert_eq!((joined.from_seq, joined.updated_ms), (0, Some(WALL + 2)));

    waiting.push(&points(&key(1), 5, 1, 40_000));
    waiting.push(&points(&key(1), 6, 1, 40_000));
    let (messages, _) = waiting.take(|_| true);
    assert_eq!(seqs(&messages), [("p1".to_owned(), 6)], "5 is missing");
}

#[test]
fn a_turn_takes_the_longest_waiting_ones_that_fit_together() {
    let mut waiting = PendingUpdates::default();
    let half = UPDATE_FRAME_MAX_BYTES / 2;
    for (n, bytes) in [(1, half), (2, half), (3, 1_000), (4, half + 1), (5, half)] {
        waiting.push(&table_of(&key(n), bytes));
    }
    let panels = |waiting: &mut PendingUpdates| -> Vec<String> {
        let (messages, _) = waiting.take(|update| update.key != key(3));
        seqs(&messages)
            .into_iter()
            .map(|(panel, _)| panel)
            .collect()
    };
    assert_eq!(panels(&mut waiting), ["p1", "p2"]);
    assert_eq!(
        panels(&mut waiting),
        ["p4"],
        "p3 may not go, p5 doesn't fit"
    );
    waiting.purge(&key(5));
    assert!(waiting.is_empty());
}
