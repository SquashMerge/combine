//! The streams state machine: line text, the inbox, batching and the append queue, retention,
//! and the process lifecycle, all with explicit `Millis` and no process or loader.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use combined::core::{
    line_text, sample_lines_json, Append, Descriptor, DescriptorSpec, Line, PendingAppends,
    RunInputs, StreamEffect, StreamInbox, StreamKey, StreamLimits, StreamState, StreamStatus,
    StreamWorld, Streams, LINE_TEXT_MAX_BYTES,
};
use combined::model::{json_len, Millis, PanelId, SpaceId};
use combined::ports::{
    LoaderEngineError, LoaderOutput, LoaderRun, StreamEnd, StreamMode, StreamRequest, StreamSpec,
    Trace,
};
use serde_json::{json, Value};

struct World {
    watched: RefCell<BTreeSet<StreamKey>>,
    last_good: RefCell<BTreeMap<StreamKey, u64>>,
    approved: Cell<bool>,
    /// The entry's label is approved under a hash the stream's run didn't see.
    relabeled: Cell<bool>,
}

impl World {
    fn new() -> World {
        World {
            watched: RefCell::new(BTreeSet::new()),
            last_good: RefCell::new(BTreeMap::new()),
            approved: Cell::new(true),
            relabeled: Cell::new(false),
        }
    }

    fn watch(&self, key: &StreamKey, watched: bool) {
        if watched {
            self.watched.borrow_mut().insert(key.clone());
        } else {
            self.watched.borrow_mut().remove(key);
        }
    }

    fn base(&self, key: &StreamKey, id: Option<u64>) {
        match id {
            Some(id) => self.last_good.borrow_mut().insert(key.clone(), id),
            None => self.last_good.borrow_mut().remove(key),
        };
    }
}

impl StreamWorld for World {
    fn watched(&self, key: &StreamKey) -> bool {
        self.watched.borrow().contains(key)
    }
    fn last_good(&self, key: &StreamKey) -> Option<u64> {
        self.last_good.borrow().get(key).copied()
    }
    fn approves(&self, _spec: &StreamSpec) -> bool {
        self.approved.get()
    }
    fn approves_label(&self, _spec: &StreamSpec) -> bool {
        self.approved.get() || self.relabeled.get()
    }
}

fn key(n: u32) -> StreamKey {
    StreamKey {
        space: SpaceId("/work/a".to_owned()),
        panel: PanelId::new(format!("p{n}")).unwrap(),
    }
}

fn spec(program: &str) -> StreamSpec {
    StreamSpec {
        label: "tail".to_owned(),
        definition_hash: "h".to_owned(),
        program: program.to_owned(),
        args: vec!["-f".to_owned()],
        env: BTreeMap::new(),
    }
}

fn inputs() -> RunInputs {
    RunInputs {
        source: Arc::from("export default () => {}"),
        params: Arc::from("{}"),
        descriptor: Descriptor::check(&DescriptorSpec {
            record_type: "combine/log@1",
            paging: None,
            columns: None,
            x_axis: None,
            y_axis: None,
            plugin: None,
        })
        .unwrap(),
    }
}

fn line(read: u64, text: &str) -> Line {
    Line {
        at_wall_ms: 1_700_000_000_000 + read,
        read_ms: Millis(read),
        text: text.to_owned(),
    }
}

/// A started stream: key, the streams, the world watching it, and the process generation.
fn started(on_lines: bool, base: &str) -> (StreamKey, Streams, World, u64, Arc<StreamInbox>) {
    let key = key(1);
    let world = World::new();
    world.watch(&key, true);
    world.base(&key, Some(7));
    let mut streams = Streams::new(StreamLimits::production());
    land(
        &mut streams,
        &key,
        7,
        base,
        spec("tail"),
        on_lines,
        Millis(0),
        &world,
    );
    let mut effects = streams.take_effects();
    assert_eq!(effects.len(), 1);
    let StreamEffect::Start { gen, inbox, .. } = effects.remove(0) else {
        panic!("expected a start");
    };
    inbox.begin(gen);
    (key, streams, world, gen, inbox)
}

#[allow(clippy::too_many_arguments)]
fn land(
    streams: &mut Streams,
    key: &StreamKey,
    id: u64,
    base: &str,
    spec: StreamSpec,
    on_lines: bool,
    now: Millis,
    world: &World,
) {
    streams.result_landed(
        key.clone(),
        id,
        Arc::from(base),
        0,
        Some(StreamRequest {
            spec,
            on_lines,
            mode: StreamMode::Log,
            window_secs: None,
        }),
        inputs(),
        now,
        world,
    );
}

fn push_lines(inbox: &StreamInbox, gen: u64, from: u64, count: u64, at: u64) -> bool {
    let mut wake = false;
    for n in from..from + count {
        wake |= inbox.push(gen, line(at, &format!("l{n}")));
    }
    wake
}

fn appends(effects: Vec<StreamEffect>) -> Vec<Arc<Append>> {
    effects
        .into_iter()
        .filter_map(|effect| match effect {
            StreamEffect::Append(append) => Some(append),
            _ => None,
        })
        .collect()
}

fn run_of(output: LoaderOutput) -> LoaderRun {
    LoaderRun {
        output,
        trace: Trace::new(),
        finished_ms: 1_700_000_000_000,
        stream: None,
    }
}

fn returned(records: Value) -> Result<LoaderRun, LoaderEngineError> {
    Ok(run_of(LoaderOutput::Returned(records.to_string())))
}

// line text

#[test]
fn line_text_escapes_controls_and_replaces_bad_utf8() {
    assert_eq!(line_text(b"a\x1b[0mb\tc", false), "a\\u001B[0mb\\u0009c");
    assert_eq!(
        line_text(b"ok \xff\xfe end", false),
        "ok \u{fffd}\u{fffd} end"
    );
    assert_eq!(
        line_text("a\u{2028}b\u{202e}".as_bytes(), false),
        "a\\u2028b\\u202E"
    );
}

#[test]
fn line_text_marks_a_read_cut_once_and_bounds_the_text() {
    assert_eq!(line_text(b"abc", true), "abc\u{2026}");
    let long = vec![b'x'; 4_096];
    let text = line_text(&long, true);
    assert!(text.ends_with('\u{2026}'));
    assert!(!text.ends_with("\u{2026}\u{2026}"));
    assert!(json_len(&text) <= LINE_TEXT_MAX_BYTES);
    let quotes = vec![b'"'; 4_096];
    let text = line_text(&quotes, true);
    assert!(json_len(&text) <= LINE_TEXT_MAX_BYTES);
    assert_eq!(text.matches('\u{2026}').count(), 1);
    let uncut = line_text(&long, false);
    assert_eq!(uncut.len(), 4_096);
}

// the inbox

#[test]
fn inbox_wakes_on_first_line_and_on_a_full_batch() {
    let inbox = StreamInbox::new(&StreamLimits::production());
    inbox.begin(1);
    assert!(inbox.push(1, line(0, "a")));
    assert!(!inbox.push(1, line(0, "b")));
    assert!(!push_lines(&inbox, 1, 0, 97, 0));
    assert!(inbox.push(1, line(0, "c")));
    assert_eq!(inbox.waiting(), (100, Some(Millis(0))));
}

#[test]
fn inbox_drops_past_its_depth_and_counts() {
    let inbox = StreamInbox::new(&StreamLimits::production());
    inbox.begin(1);
    push_lines(&inbox, 1, 0, 450, 0);
    assert_eq!(inbox.waiting().0, 400);
    let (lines, dropped) = inbox.take(1_000);
    assert_eq!(lines.len(), 400);
    assert_eq!(dropped, 50);
    assert_eq!(inbox.take(10), (Vec::new(), 0));
}

#[test]
fn inbox_rate_is_200_a_second_with_a_burst_of_400() {
    let mut limits = StreamLimits::production();
    limits.inbox_lines = 10_000;
    let inbox = StreamInbox::new(&limits);
    inbox.begin(1);
    push_lines(&inbox, 1, 0, 450, 0);
    assert_eq!(inbox.take(10_000).1, 50);
    push_lines(&inbox, 1, 0, 150, 500);
    let (lines, dropped) = inbox.take(10_000);
    assert_eq!((lines.len(), dropped), (100, 50));
}

#[test]
fn inbox_ignores_a_stale_generation_and_clear_discards() {
    let inbox = StreamInbox::new(&StreamLimits::production());
    inbox.begin(2);
    assert!(!inbox.push(1, line(0, "stale")));
    assert_eq!(inbox.waiting().0, 0);
    assert!(inbox.push(2, line(0, "fresh")));
    inbox.clear();
    assert_eq!(inbox.waiting().0, 0);
    assert!(!inbox.push(2, line(0, "after")));
}

// batching without onLines

#[test]
fn a_batch_is_cut_100_ms_after_the_oldest_line() {
    let (key, mut streams, world, gen, inbox) = started(false, "[]");
    inbox.push(gen, line(1_000, "a"));
    inbox.push(gen, line(1_050, "b"));
    streams.lines_waiting(&key, gen, Millis(1_050));
    assert!(streams.take_effects().is_empty());
    assert_eq!(streams.next_deadline(), Some(Millis(1_100)));
    streams.tick(Millis(1_099), &world);
    assert!(streams.take_effects().is_empty());
    streams.tick(Millis(1_100), &world);
    let sent = appends(streams.take_effects());
    assert_eq!(sent.len(), 1);
    assert_eq!(
        (sent[0].from_seq, sent[0].result_id, sent[0].records.len()),
        (0, 7, 2)
    );
    let first: Value = serde_json::from_str(&sent[0].records[0]).unwrap();
    assert_eq!(
        first,
        json!({"at": "2023-11-14T22:13:21.000Z", "text": "a"})
    );
    assert_eq!(streams.next_deadline(), None);
}

#[test]
fn a_full_batch_is_cut_at_once_and_a_burst_makes_four_appends() {
    let (key, mut streams, _world, gen, inbox) = started(false, "[]");
    assert!(push_lines(&inbox, gen, 0, 400, 5_000));
    streams.lines_waiting(&key, gen, Millis(5_000));
    let sent = appends(streams.take_effects());
    let from: Vec<u64> = sent.iter().map(|a| a.from_seq).collect();
    assert_eq!(from, [0, 100, 200, 300]);
    assert!(sent.iter().all(|a| a.records.len() == 100));
    let result = streams.result(&key, 7).unwrap();
    assert_eq!(result.appended, 400);
    assert_eq!(result.lines_dropped, 0);
}

#[test]
fn drops_reach_the_next_append() {
    let (key, mut streams, _world, gen, inbox) = started(false, "[]");
    push_lines(&inbox, gen, 0, 420, 0);
    streams.lines_waiting(&key, gen, Millis(0));
    let sent = appends(streams.take_effects());
    assert_eq!(sent.len(), 4);
    assert_eq!(sent[0].lines_dropped, 20);
    assert_eq!(streams.result(&key, 7).unwrap().lines_dropped, 20);
}

#[test]
fn drops_into_an_empty_inbox_reach_clients_on_the_next_tick() {
    let (key, mut streams, world, gen, inbox) = started(false, "[]");
    // The burst goes in a batch at a time, each drained at once.
    for batch in 0..4 {
        push_lines(&inbox, gen, batch * 100, 100, 0);
        streams.lines_waiting(&key, gen, Millis(0));
    }
    let sent = appends(streams.take_effects());
    assert_eq!(sent.iter().map(|a| a.records.len()).sum::<usize>(), 400);
    assert!(sent.iter().all(|a| a.lines_dropped == 0));
    assert_eq!(inbox.waiting().0, 0);
    // The bucket is empty: these are dropped, none waits, and no wake is asked for.
    assert!(!push_lines(&inbox, gen, 400, 25, 0));
    assert_eq!(inbox.waiting().0, 0);
    // The housekeeping tick.
    streams.tick(Millis(1), &world);
    let sent = appends(streams.take_effects());
    let [append] = &sent[..] else {
        panic!("expected one append, got {sent:?}");
    };
    assert!(append.records.is_empty());
    assert_eq!(append.from_seq, 400);
    assert_eq!(append.lines_dropped, 25);
    assert_eq!(streams.result(&key, 7).unwrap().lines_dropped, 25);
    // Told once.
    streams.tick(Millis(2), &world);
    assert!(streams.take_effects().is_empty());
}

// batching with onLines

#[test]
fn on_lines_keeps_one_map_in_flight_and_cuts_at_the_landing() {
    let (key, mut streams, _world, gen, inbox) = started(true, "[]");
    inbox.push(gen, line(0, "a"));
    streams.lines_waiting(&key, gen, Millis(0));
    streams.tick(Millis(100), &_world);
    let mut effects = streams.take_effects();
    assert_eq!(effects.len(), 1);
    let StreamEffect::Map {
        batch,
        request,
        lines_json,
        ..
    } = effects.remove(0)
    else {
        panic!("expected a map");
    };
    assert_eq!(request.allowed_cli, Some(Vec::new()));
    assert_eq!(request.stream_mode, combined::ports::StreamMode::Off);
    let sent: Value = serde_json::from_str(&lines_json).unwrap();
    assert_eq!(sent[0]["text"], "a");

    inbox.push(gen, line(150, "b"));
    streams.lines_waiting(&key, gen, Millis(150));
    streams.tick(Millis(400), &_world);
    assert!(streams.take_effects().is_empty());
    assert_eq!(streams.next_deadline(), None);

    streams.mapped(
        &key,
        batch,
        returned(json!([{"at": "2023-11-14T22:13:20.000Z", "text": "A", "level": "info"}])),
        Millis(300),
    );
    let effects = streams.take_effects();
    assert_eq!(effects.len(), 2);
    let StreamEffect::Append(append) = &effects[0] else {
        panic!("expected an append");
    };
    assert_eq!((append.from_seq, append.records.len()), (0, 1));
    assert!(matches!(effects[1], StreamEffect::Map { .. }));
}

#[test]
fn a_line_read_while_a_map_runs_waits_for_its_window_after_the_landing() {
    let (key, mut streams, world, gen, inbox) = started(true, "[]");
    inbox.push(gen, line(0, "a"));
    streams.tick(Millis(100), &world);
    let StreamEffect::Map { batch, .. } = streams.take_effects().remove(0) else {
        panic!("expected a map");
    };
    inbox.push(gen, line(150, "b"));
    streams.mapped(&key, batch, returned(json!([])), Millis(180));
    assert!(streams.take_effects().is_empty());
    assert_eq!(streams.next_deadline(), Some(Millis(250)));
    streams.tick(Millis(250), &world);
    assert!(matches!(
        streams.take_effects()[0],
        StreamEffect::Map { .. }
    ));
}

/// A log's batch waits for the panel's run under way, also one a new base overtook.
#[test]
fn a_logs_next_batch_waits_for_the_run_of_the_old_base() {
    let (key, mut streams, world, gen, inbox) = started(true, "[]");
    inbox.push(gen, line(0, "a"));
    streams.tick(Millis(100), &world);
    let StreamEffect::Map { batch, .. } = streams.take_effects().remove(0) else {
        panic!("expected a map");
    };
    world.base(&key, Some(8));
    land(
        &mut streams,
        &key,
        8,
        "[]",
        spec("tail"),
        true,
        Millis(110),
        &world,
    );
    inbox.push(gen, line(120, "b"));
    streams.tick(Millis(5_000), &world);
    assert!(streams.take_effects().is_empty(), "one run a panel");
    streams.mapped(&key, batch, returned(json!([])), Millis(5_010));
    let effects = streams.take_effects();
    assert_eq!(effects.len(), 1, "the old answer appends nothing");
    let StreamEffect::Map { lines_json, .. } = &effects[0] else {
        panic!("expected the next batch");
    };
    assert!(lines_json.contains(r#""text":"b""#), "{lines_json}");
    assert_eq!(streams.result(&key, 8).unwrap().lines_dropped, 0);
}

#[test]
fn a_burst_with_on_lines_makes_four_sequential_maps() {
    let (key, mut streams, world, gen, inbox) = started(true, "[]");
    push_lines(&inbox, gen, 0, 400, 0);
    streams.lines_waiting(&key, gen, Millis(0));
    let mut effects = streams.take_effects();
    let mut now = 0;
    for expected in 0..4u64 {
        assert_eq!(effects.len(), 1, "map {expected}");
        let StreamEffect::Map {
            batch, lines_json, ..
        } = effects.remove(0)
        else {
            panic!("expected a map");
        };
        let lines: Value = serde_json::from_str(&lines_json).unwrap();
        assert_eq!(lines.as_array().unwrap().len(), 100);
        assert_eq!(lines[0]["text"], format!("l{}", expected * 100));
        now += 50;
        let records: Vec<Value> = (0..100)
            .map(|n| json!({"at": "2023-11-14T22:13:20.000Z", "text": format!("r{n}")}))
            .collect();
        streams.mapped(&key, batch, returned(Value::Array(records)), Millis(now));
        effects = streams.take_effects();
        let append = match effects.remove(0) {
            StreamEffect::Append(append) => append,
            other => panic!("expected an append, got {other:?}"),
        };
        assert_eq!(append.from_seq, expected * 100);
    }
    assert!(effects.is_empty());
    streams.tick(Millis(10_000), &world);
    assert!(streams.take_effects().is_empty());
}

#[test]
fn drops_into_an_empty_inbox_are_told_while_a_map_is_in_flight() {
    let (key, mut streams, world, gen, inbox) = started(true, "[]");
    let records = |batch: u64| {
        let records: Vec<Value> = (0..100)
            .map(|n| json!({"at": "2023-11-14T22:13:20.000Z", "text": format!("r{batch}-{n}")}))
            .collect();
        returned(Value::Array(records))
    };
    // The burst, a batch at a time; the last batch's map is held.
    let mut held = None;
    for batch in 0..4u64 {
        push_lines(&inbox, gen, batch * 100, 100, 0);
        streams.lines_waiting(&key, gen, Millis(0));
        let effects = streams.take_effects();
        let [StreamEffect::Map { batch: id, .. }] = effects[..] else {
            panic!("expected one map, got {effects:?}");
        };
        if batch < 3 {
            streams.mapped(&key, id, records(batch), Millis(0));
            let sent = appends(streams.take_effects());
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].lines_dropped, 0);
        } else {
            held = Some(id);
        }
    }
    assert_eq!(inbox.waiting().0, 0);
    // The bucket is empty: these are dropped and none waits.
    assert!(!push_lines(&inbox, gen, 400, 25, 0));
    streams.tick(Millis(250), &world);
    let sent = appends(streams.take_effects());
    let [append] = &sent[..] else {
        panic!("expected one append while the map is held, got {sent:?}");
    };
    assert!(append.records.is_empty());
    assert_eq!(append.from_seq, 300);
    assert_eq!(append.lines_dropped, 25);
    assert_eq!(streams.result(&key, 7).unwrap().lines_dropped, 25);
    // Told once.
    streams.tick(Millis(500), &world);
    assert!(streams.take_effects().is_empty());
    // The held map lands and continues at the same sequence.
    streams.mapped(&key, held.unwrap(), records(3), Millis(600));
    let sent = appends(streams.take_effects());
    let [append] = &sent[..] else {
        panic!("expected the map's append, got {sent:?}");
    };
    assert_eq!(append.from_seq, 300);
    assert_eq!(append.records.len(), 100);
    assert_eq!(append.lines_dropped, 25);
}

#[test]
fn failed_invalid_or_oversized_batches_count_as_dropped() {
    let (key, mut streams, world, gen, inbox) = started(true, "[]");
    let take_map = |streams: &mut Streams, at: u64, text: &str| {
        inbox.push(gen, line(at, text));
        streams.tick(Millis(at + 100), &world);
        let StreamEffect::Map { batch, .. } = streams.take_effects().remove(0) else {
            panic!("expected a map");
        };
        batch
    };

    let batch = take_map(&mut streams, 0, "a");
    streams.mapped(
        &key,
        batch,
        Err(LoaderEngineError::Busy { queued: 0 }),
        Millis(200),
    );
    let sent = appends(streams.take_effects());
    assert_eq!(
        (
            sent.len(),
            sent[0].records.len(),
            sent[0].from_seq,
            sent[0].lines_dropped
        ),
        (1, 0, 0, 1)
    );

    let batch = take_map(&mut streams, 300, "b");
    streams.mapped(&key, batch, returned(json!([{"nope": 1}])), Millis(400));
    assert_eq!(appends(streams.take_effects())[0].lines_dropped, 2);

    let batch = take_map(&mut streams, 500, "c");
    let many: Vec<Value> = (0..101)
        .map(|_| json!({"at": "2023-11-14T22:13:20.000Z", "text": "x"}))
        .collect();
    streams.mapped(&key, batch, returned(Value::Array(many)), Millis(600));
    assert_eq!(appends(streams.take_effects())[0].lines_dropped, 3);

    let batch = take_map(&mut streams, 700, "d");
    streams.mapped(&key, batch, Ok(run_of(LoaderOutput::NoValue)), Millis(800));
    assert!(streams.take_effects().is_empty());

    let batch = take_map(&mut streams, 900, "e");
    streams.mapped(&key, batch + 1, returned(json!([])), Millis(1_000));
    assert!(streams.take_effects().is_empty());
    streams.mapped(
        &key,
        batch,
        Ok(run_of(LoaderOutput::NotJson)),
        Millis(1_000),
    );
    assert_eq!(appends(streams.take_effects())[0].lines_dropped, 4);
    assert_eq!(streams.result(&key, 7).unwrap().appended, 0);
}

// the ring

#[test]
fn the_ring_keeps_the_base_and_materializes_the_result() {
    let base = r#"{"type":"combine/log@1","records":[{"at":"2023-11-14T22:13:20.000Z","text":"old"}],"as_of":"2023-11-14T22:13:20.000Z","errors":[]}"#;
    let (key, mut streams, world, gen, inbox) = started(false, base);
    let result = streams.result(&key, 7).unwrap();
    assert_eq!(result.appended, 0);
    let parsed: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(parsed["records"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["as_of"], "2023-11-14T22:13:20.000Z");
    assert_eq!(parsed["errors"], json!([]));
    assert_eq!(parsed["type"], "combine/log@1");

    inbox.push(gen, line(0, "new"));
    streams.tick(Millis(100), &world);
    let result = streams.result(&key, 7).unwrap();
    assert_eq!(result.appended, 1);
    let parsed: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(parsed["records"][1]["text"], "new");
    assert!(streams.result(&key, 8).is_none());

    let (key, streams, _, _, _) =
        started(false, r#"[{"at":"2023-11-14T22:13:20.000Z","text":"x"}]"#);
    let text = streams.result(&key, 7).unwrap().text;
    assert_eq!(
        text,
        r#"{"type":"combine/log@1","records":[{"at":"2023-11-14T22:13:20.000Z","text":"x"}]}"#
    );
}

#[test]
fn the_ring_trims_oldest_first_to_the_record_and_byte_bounds() {
    let mut limits = StreamLimits::production();
    limits.retention_lines = 150;
    let key = key(1);
    let world = World::new();
    world.watch(&key, true);
    world.base(&key, Some(7));
    let mut streams = Streams::new(limits);
    land(
        &mut streams,
        &key,
        7,
        "[]",
        spec("tail"),
        false,
        Millis(0),
        &world,
    );
    let StreamEffect::Start { gen, inbox, .. } = streams.take_effects().remove(0) else {
        panic!("expected a start");
    };
    inbox.begin(gen);
    for round in 0..3 {
        push_lines(&inbox, gen, round * 100, 100, round * 1_000);
        streams.lines_waiting(&key, gen, Millis(round * 1_000));
    }
    let result = streams.result(&key, 7).unwrap();
    assert_eq!(result.appended, 300);
    let parsed: Value = serde_json::from_str(&result.text).unwrap();
    let records = parsed["records"].as_array().unwrap();
    assert_eq!(records.len(), 150);
    assert_eq!(records[0]["text"], "l150");

    let mut limits = StreamLimits::production();
    limits.retention_bytes = 300;
    let mut streams = Streams::new(limits);
    let base: Vec<Value> = (0..20)
        .map(|n| json!({"at": "2023-11-14T22:13:20.000Z", "text": format!("t{n:02}")}))
        .collect();
    land(
        &mut streams,
        &key,
        7,
        &Value::Array(base).to_string(),
        spec("tail"),
        false,
        Millis(0),
        &world,
    );
    let text = streams.result(&key, 7).unwrap().text;
    assert!(text.len() <= 300);
    let parsed: Value = serde_json::from_str(&text).unwrap();
    let records = parsed["records"].as_array().unwrap();
    assert!(!records.is_empty() && records.len() < 20);
    assert_eq!(records.last().unwrap()["text"], "t19");
}

// the append queue

fn append(result_id: u64, from_seq: u64, count: usize, dropped: u64) -> Append {
    Append {
        key: key(1),
        result_id,
        from_seq,
        records: (0..count).map(|_| Arc::from("{}")).collect(),
        lines_dropped: dropped,
    }
}

#[test]
fn four_contiguous_appends_queue_as_four_messages() {
    let limits = StreamLimits::production();
    let mut queue = PendingAppends::default();
    for n in 0..4 {
        queue.push(&append(7, n * 100, 100, n), &limits);
    }
    let messages = queue.drain();
    assert_eq!(messages.len(), 4);
    assert_eq!(
        messages.iter().map(|m| m.from_seq).collect::<Vec<_>>(),
        [0, 100, 200, 300]
    );
    assert_eq!(messages[3].lines_dropped, 3);
    assert!(queue.drain().is_empty());
}

#[test]
fn a_fifth_full_append_or_another_result_replaces_the_queue() {
    let limits = StreamLimits::production();
    let mut queue = PendingAppends::default();
    for n in 0..5 {
        queue.push(&append(7, n * 100, 100, 0), &limits);
    }
    let messages = queue.drain();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].from_seq, 400);

    queue.push(&append(7, 0, 10, 0), &limits);
    queue.push(&append(8, 0, 10, 0), &limits);
    let messages = queue.drain();
    assert_eq!((messages.len(), messages[0].result_id), (1, 8));

    queue.push(&append(7, 0, 10, 0), &limits);
    queue.push(&append(7, 50, 10, 0), &limits);
    let messages = queue.drain();
    assert_eq!((messages.len(), messages[0].from_seq), (1, 50));
}

#[test]
fn small_contiguous_appends_merge_up_to_100_records_a_message() {
    let limits = StreamLimits::production();
    let mut queue = PendingAppends::default();
    queue.push(&append(7, 0, 60, 1), &limits);
    queue.push(&append(7, 60, 40, 2), &limits);
    queue.push(&append(7, 100, 1, 3), &limits);
    queue.push(&append(7, 101, 0, 4), &limits);
    let messages = queue.drain();
    assert_eq!(messages.len(), 2);
    assert_eq!(
        (messages[0].records.len(), messages[0].lines_dropped),
        (100, 2)
    );
    assert_eq!(
        (messages[1].records.len(), messages[1].lines_dropped),
        (1, 4)
    );
}

// the lifecycle

#[test]
fn nothing_starts_while_unapproved_and_a_revoke_stops() {
    let key = key(1);
    let world = World::new();
    world.watch(&key, true);
    world.base(&key, Some(7));
    world.approved.set(false);
    let mut streams = Streams::new(StreamLimits::production());
    land(
        &mut streams,
        &key,
        7,
        "[]",
        spec("tail"),
        false,
        Millis(0),
        &world,
    );
    streams.sync(Millis(10), &world);
    assert!(streams.take_effects().is_empty());

    world.approved.set(true);
    streams.sync(Millis(20), &world);
    assert!(matches!(
        streams.take_effects()[..],
        [StreamEffect::Reload { .. }]
    ));
    land(
        &mut streams,
        &key,
        8,
        "[]",
        spec("tail"),
        false,
        Millis(30),
        &world,
    );
    world.base(&key, Some(8));
    let effects = streams.take_effects();
    let [StreamEffect::Start { gen, .. }] = effects[..] else {
        panic!("expected one start, got {effects:?}");
    };
    world.approved.set(false);
    streams.sync(Millis(40), &world);
    let stops = streams.take_effects();
    assert!(matches!(stops[..], [StreamEffect::Stop { gen: g, .. }] if g == gen));
    world.approved.set(true);
    streams.sync(Millis(50), &world);
    assert!(matches!(
        streams.take_effects()[..],
        [StreamEffect::Reload { .. }]
    ));
}

#[test]
fn a_base_gone_is_stopped_and_forgotten_in_the_same_call() {
    let (key, mut streams, world, gen, _inbox) = started(false, "[]");
    world.base(&key, None);
    streams.sync(Millis(5), &world);
    let effects = streams.take_effects();
    assert!(matches!(effects[..], [StreamEffect::Stop { gen: g, .. }] if g == gen));
    assert!(streams.result(&key, 7).is_none());
    world.base(&key, Some(7));
    streams.sync(Millis(6), &world);
    assert!(streams.take_effects().is_empty());

    let (key, mut streams, world, _, _) = started(false, "[]");
    world.base(&key, Some(9));
    streams.sync(Millis(5), &world);
    assert!(matches!(
        streams.take_effects()[..],
        [StreamEffect::Stop { .. }]
    ));
}

#[test]
fn an_unwatched_stream_stops_after_the_grace_unless_watched_again() {
    let (key, mut streams, world, gen, inbox) = started(false, "[]");
    world.watch(&key, false);
    streams.sync(Millis(1_000), &world);
    assert_eq!(streams.next_deadline(), Some(Millis(11_000)));
    streams.tick(Millis(10_999), &world);
    assert!(streams.take_effects().is_empty());
    world.watch(&key, true);
    streams.sync(Millis(11_000), &world);
    assert!(streams.take_effects().is_empty());
    assert_eq!(streams.next_deadline(), None);

    world.watch(&key, false);
    streams.sync(Millis(20_000), &world);
    inbox.push(gen, line(20_000, "x"));
    streams.tick(Millis(30_000), &world);
    let effects = streams.take_effects();
    assert!(effects
        .iter()
        .any(|e| matches!(e, StreamEffect::Stop { gen: g, .. } if *g == gen)));
    assert_eq!(inbox.waiting().0, 0);
    assert!(streams.result(&key, 7).is_none());
    streams.tick(Millis(31_000), &world);
    assert!(streams.take_effects().is_empty());

    world.watch(&key, true);
    streams.sync(Millis(32_000), &world);
    assert!(matches!(
        streams.take_effects()[..],
        [StreamEffect::Reload { .. }]
    ));
    streams.sync(Millis(33_000), &world);
    assert!(streams.take_effects().is_empty());
    land(
        &mut streams,
        &key,
        8,
        "[]",
        spec("tail"),
        false,
        Millis(34_000),
        &world,
    );
    world.base(&key, Some(8));
    assert!(matches!(
        streams.take_effects()[..],
        [StreamEffect::Start { .. }]
    ));
}

#[test]
fn a_restart_during_the_watch_grace_keeps_its_deadline() {
    let (key, mut streams, world, gen, _inbox) = started(false, "[]");
    world.watch(&key, false);
    streams.sync(Millis(100), &world);
    assert_eq!(streams.next_deadline(), Some(Millis(10_100)));
    streams.ended(&key, gen, StreamEnd::Exited(0), Millis(7_000), &world);
    streams.tick(Millis(8_000), &world);
    let effects = streams.take_effects();
    let [StreamEffect::Start { gen: restarted, .. }] = effects[..] else {
        panic!("expected a restart, got {effects:?}");
    };
    assert_eq!(streams.next_deadline(), Some(Millis(10_100)));
    streams.tick(Millis(10_099), &world);
    assert!(streams.take_effects().is_empty());
    streams.tick(Millis(10_100), &world);
    let effects = streams.take_effects();
    assert!(
        matches!(effects[..], [StreamEffect::Stop { gen: g, .. }] if g == restarted),
        "expected the restarted process stopped at 10,100 ms, got {effects:?}"
    );
    assert!(streams.result(&key, 7).is_none());
}

#[test]
fn sixteen_streams_run_per_host_and_the_rest_wait_oldest_first() {
    let world = World::new();
    let mut streams = Streams::new(StreamLimits::production());
    let keys: Vec<StreamKey> = (0..18).map(key).collect();
    for (n, key) in keys.iter().enumerate() {
        world.watch(key, true);
        world.base(key, Some(n as u64 + 1));
        land(
            &mut streams,
            key,
            n as u64 + 1,
            "[]",
            spec("tail"),
            false,
            Millis(0),
            &world,
        );
    }
    let effects = streams.take_effects();
    let started: Vec<&StreamKey> = effects
        .iter()
        .filter_map(|e| match e {
            StreamEffect::Start { key, .. } => Some(key),
            _ => None,
        })
        .collect();
    assert_eq!(started, keys[..16].iter().collect::<Vec<_>>());
    streams.sync(Millis(1), &world);
    assert!(streams.take_effects().is_empty());

    world.watch(&keys[3], false);
    world.watch(&keys[5], false);
    streams.sync(Millis(100), &world);
    streams.tick(Millis(10_100), &world);
    let effects = streams.take_effects();
    let stopped = effects
        .iter()
        .filter(|e| matches!(e, StreamEffect::Stop { .. }))
        .count();
    let reloads: Vec<&StreamKey> = effects
        .iter()
        .filter_map(|e| match e {
            StreamEffect::Reload { key } => Some(key),
            _ => None,
        })
        .collect();
    assert_eq!(stopped, 2);
    assert_eq!(reloads, [&keys[16], &keys[17]]);
    streams.sync(Millis(10_200), &world);
    assert!(streams.take_effects().is_empty());
}

#[test]
fn a_self_exit_restarts_with_doubling_backoff_and_keeps_the_appends() {
    let (key, mut streams, world, mut gen, inbox) = started(false, "[]");
    inbox.push(gen, line(0, "keep"));
    streams.tick(Millis(100), &world);
    streams.take_effects();
    let mut now = 100;
    for wait in [1_000, 2_000, 4_000, 8_000, 16_000, 32_000, 60_000, 60_000] {
        streams.ended(&key, gen, StreamEnd::Exited(1), Millis(now), &world);
        assert!(streams.take_effects().is_empty());
        assert_eq!(streams.next_deadline(), Some(Millis(now + wait)));
        streams.tick(Millis(now + wait - 1), &world);
        assert!(streams.take_effects().is_empty());
        now += wait;
        streams.tick(Millis(now), &world);
        let effects = streams.take_effects();
        let [StreamEffect::Start {
            gen: next,
            inbox: again,
            ..
        }] = &effects[..]
        else {
            panic!("expected one start, got {effects:?}");
        };
        assert!(*next > gen);
        assert!(Arc::ptr_eq(again, &inbox));
        gen = *next;
        inbox.begin(gen);
    }
    let result = streams.result(&key, 7).unwrap();
    assert_eq!(result.appended, 1);
}

#[test]
fn the_backoff_resets_after_a_minute_of_running() {
    let (key, mut streams, world, gen, _inbox) = started(false, "[]");
    streams.ended(&key, gen, StreamEnd::Spawn, Millis(0), &world);
    streams.tick(Millis(1_000), &world);
    let StreamEffect::Start { gen, .. } = streams.take_effects().remove(0) else {
        panic!("expected a start");
    };
    streams.ended(&key, gen, StreamEnd::Signal, Millis(1_000), &world);
    assert_eq!(streams.next_deadline(), Some(Millis(3_000)));
    streams.tick(Millis(3_000), &world);
    let StreamEffect::Start { gen, .. } = streams.take_effects().remove(0) else {
        panic!("expected a start");
    };
    streams.ended(&key, gen, StreamEnd::Io, Millis(63_000), &world);
    assert_eq!(streams.next_deadline(), Some(Millis(64_000)));
}

#[test]
fn a_stopped_end_does_not_restart() {
    let (key, mut streams, world, gen, _inbox) = started(false, "[]");
    streams.ended(&key, gen, StreamEnd::Stopped, Millis(10), &world);
    streams.tick(Millis(1_000_000), &world);
    assert!(!streams
        .take_effects()
        .iter()
        .any(|e| matches!(e, StreamEffect::Start { .. })));
    assert!(streams.result(&key, 7).is_none());
}

#[test]
fn an_approval_revoked_in_backoff_never_restarts() {
    let (key, mut streams, world, gen, _inbox) = started(false, "[]");
    streams.ended(&key, gen, StreamEnd::Exited(0), Millis(0), &world);
    world.approved.set(false);
    streams.tick(Millis(1_000), &world);
    assert!(streams.take_effects().is_empty());
    assert_eq!(streams.next_deadline(), None);
}

#[test]
fn a_rebase_with_the_same_spec_keeps_the_process_and_another_spec_restarts_it() {
    let (key, mut streams, world, gen, inbox) = started(false, "[]");
    inbox.push(gen, line(0, "a"));
    streams.tick(Millis(100), &world);
    assert_eq!(streams.result(&key, 7).unwrap().appended, 1);
    streams.take_effects();

    world.base(&key, Some(8));
    land(
        &mut streams,
        &key,
        8,
        "[]",
        spec("tail"),
        false,
        Millis(200),
        &world,
    );
    assert!(streams.take_effects().is_empty());
    assert!(streams.result(&key, 7).is_none());
    assert_eq!(streams.result(&key, 8).unwrap().appended, 0);
    inbox.push(gen, line(300, "b"));
    streams.tick(Millis(400), &world);
    assert_eq!(appends(streams.take_effects())[0].result_id, 8);

    world.base(&key, Some(9));
    land(
        &mut streams,
        &key,
        9,
        "[]",
        spec("other"),
        false,
        Millis(500),
        &world,
    );
    let effects = streams.take_effects();
    assert!(matches!(effects[0], StreamEffect::Stop { gen: g, .. } if g == gen));
    let StreamEffect::Start {
        command, gen: new, ..
    } = &effects[1]
    else {
        panic!("expected a start");
    };
    assert_eq!(command.program, "other");
    assert_eq!(command.cwd, "/work/a");
    assert!(*new > gen);

    world.base(&key, Some(10));
    streams.result_landed(
        key.clone(),
        10,
        Arc::from("[]"),
        0,
        None,
        inputs(),
        Millis(600),
        &world,
    );
    assert!(matches!(
        streams.take_effects()[..],
        [StreamEffect::Stop { .. }]
    ));
    assert!(streams.result(&key, 10).is_none());
}

#[test]
fn stop_all_stops_every_running_stream() {
    let (_key, mut streams, _world, gen, _inbox) = started(false, "[]");
    streams.stop_all();
    assert!(matches!(streams.take_effects()[..], [StreamEffect::Stop { gen: g, .. }] if g == gen));
    assert_eq!(streams.next_deadline(), None);
}

#[test]
fn the_start_carries_its_spec_and_removed_panels_leave_nothing_kept() {
    let world = World::new();
    let mut streams = Streams::new(StreamLimits::production());
    let mut id = 0;
    for round in 0..50u32 {
        let key = key(round);
        id += 1;
        world.watch(&key, true);
        world.base(&key, Some(id));
        let program = format!("tail-{round}");
        land(
            &mut streams,
            &key,
            id,
            "[]",
            spec(&program),
            false,
            Millis(u64::from(round)),
            &world,
        );
        let effects = streams.take_effects();
        let [StreamEffect::Start {
            key: started,
            spec: carried,
            ..
        }] = &effects[..]
        else {
            panic!("expected one start, got {effects:?}");
        };
        assert_eq!(started, &key);
        assert_eq!(carried, &spec(&program));
        // The panel goes: its last good result is dropped.
        world.watch(&key, false);
        world.base(&key, None);
        streams.sync(Millis(u64::from(round)), &world);
        assert!(matches!(
            streams.take_effects()[..],
            [StreamEffect::Stop { .. }]
        ));
        assert!(streams.is_empty(), "round {round} kept {}", streams.len());
    }
}

fn reloads(effects: &[StreamEffect]) -> Vec<&StreamKey> {
    effects
        .iter()
        .filter_map(|e| match e {
            StreamEffect::Reload { key } => Some(key),
            _ => None,
        })
        .collect()
}

fn starts(effects: &[StreamEffect]) -> Vec<&StreamKey> {
    effects
        .iter()
        .filter_map(|e| match e {
            StreamEffect::Start { key, .. } => Some(key),
            _ => None,
        })
        .collect()
}

/// Streams landed in order while unapproved, none started: then approved.
fn waiting(limits: StreamLimits, count: u32) -> (Vec<StreamKey>, Streams, World) {
    let world = World::new();
    world.approved.set(false);
    let mut streams = Streams::new(limits);
    let keys: Vec<StreamKey> = (0..count).map(key).collect();
    for (n, key) in keys.iter().enumerate() {
        world.watch(key, true);
        world.base(key, Some(n as u64 + 1));
        land(
            &mut streams,
            key,
            n as u64 + 1,
            "[]",
            spec("tail"),
            false,
            Millis(0),
            &world,
        );
    }
    assert!(streams.take_effects().is_empty());
    world.approved.set(true);
    (keys, streams, world)
}

#[test]
fn a_failed_reload_asks_again_after_the_restart_backoff() {
    let (keys, mut streams, world) = waiting(StreamLimits::production(), 1);
    let key = &keys[0];
    streams.sync(Millis(100), &world);
    assert_eq!(reloads(&streams.take_effects()), [key]);
    let mut now = 100;
    for (generation, wait) in [(1, 1_000), (2, 2_000), (3, 4_000)] {
        // The scheduler takes the reload at `generation`; that run ends with no new result.
        streams.reload_asked(key, generation);
        streams.reload_failed(key, generation, Millis(now));
        streams.sync(Millis(now), &world);
        assert!(streams.take_effects().is_empty());
        assert_eq!(streams.next_deadline(), Some(Millis(now + wait)));
        streams.tick(Millis(now + wait - 1), &world);
        assert!(streams.take_effects().is_empty());
        now += wait;
        streams.tick(Millis(now), &world);
        assert_eq!(
            reloads(&streams.take_effects()),
            [key],
            "no reload {wait} ms after a failed one"
        );
    }
    // The reload lands: the stream starts, and a later failure waits 1 s again.
    world.base(key, Some(9));
    land(
        &mut streams,
        key,
        9,
        "[]",
        spec("tail"),
        false,
        Millis(now),
        &world,
    );
    let effects = streams.take_effects();
    let [StreamEffect::Start { gen, .. }] = effects[..] else {
        panic!("expected a start, got {effects:?}");
    };
    world.approved.set(false);
    streams.sync(Millis(now + 1), &world);
    streams.ended(key, gen, StreamEnd::Stopped, Millis(now + 1), &world);
    streams.take_effects();
    world.approved.set(true);
    streams.sync(Millis(now + 2), &world);
    assert_eq!(reloads(&streams.take_effects()), [key]);
    // A refusal fails the reload too.
    streams.reload_refused(key, Millis(now + 2));
    assert_eq!(streams.next_deadline(), Some(Millis(now + 1_002)));
}

#[test]
fn a_pending_reload_holds_its_place_and_a_failed_one_gives_it_back() {
    let limits = StreamLimits {
        streams_max: 1,
        ..StreamLimits::production()
    };
    let (keys, mut streams, world) = waiting(limits, 2);
    let (older, younger) = (&keys[0], &keys[1]);
    streams.sync(Millis(10), &world);
    assert_eq!(reloads(&streams.take_effects()), [older]);

    // The younger stream's result lands (an interval run, say) while the older one's reload is
    // pending: the place is the older one's.
    world.base(younger, Some(5));
    land(
        &mut streams,
        younger,
        5,
        "[]",
        spec("tail"),
        false,
        Millis(20),
        &world,
    );
    streams.sync(Millis(20), &world);
    let effects = streams.take_effects();
    assert!(
        starts(&effects).is_empty() && reloads(&effects).is_empty(),
        "a younger stream took the place of a pending reload: {effects:?}"
    );

    // The older one's reload fails: its place goes to the younger one at once.
    streams.reload_asked(older, 3);
    streams.reload_failed(older, 3, Millis(30));
    streams.sync(Millis(30), &world);
    assert_eq!(reloads(&streams.take_effects()), [younger]);
    // Its wait over, the older one finds no place and waits, asking nothing.
    streams.tick(Millis(1_030), &world);
    assert!(streams.take_effects().is_empty());
    assert_eq!(streams.next_deadline(), None);

    world.base(younger, Some(6));
    land(
        &mut streams,
        younger,
        6,
        "[]",
        spec("tail"),
        false,
        Millis(1_040),
        &world,
    );
    let effects = streams.take_effects();
    assert_eq!(starts(&effects), [younger]);
    let StreamEffect::Start { gen, .. } = effects[0] else {
        unreachable!();
    };
    // The younger one stops: the older one, first in line, asks for its reload.
    world.watch(younger, false);
    streams.ended(younger, gen, StreamEnd::Stopped, Millis(1_050), &world);
    assert_eq!(reloads(&streams.take_effects()), [older]);
}

#[test]
fn an_entry_approved_again_under_a_new_hash_asks_for_one_reload() {
    // A running stream whose entry is edited and approved in one write: the process stops and
    // the stream asks for the `load` that resolves the new entry.
    let (key, mut streams, world, gen, _inbox) = started(false, "[]");
    world.approved.set(false);
    world.relabeled.set(true);
    streams.sync(Millis(10), &world);
    let effects = streams.take_effects();
    assert!(
        matches!(effects[..], [StreamEffect::Stop { gen: g, .. }, StreamEffect::Reload { .. }] if g == gen),
        "expected a stop and one reload, got {effects:?}"
    );
    streams.sync(Millis(20), &world);
    assert!(streams.take_effects().is_empty(), "a second reload");

    // A stopped stream whose entry was edited, unapproved, then approved under the new hash.
    let (key2, mut streams2, world2, _, _) = started(false, "[]");
    world2.approved.set(false);
    streams2.sync(Millis(10), &world2);
    assert!(matches!(
        streams2.take_effects()[..],
        [StreamEffect::Stop { .. }]
    ));
    world2.relabeled.set(true);
    streams2.sync(Millis(20), &world2);
    assert_eq!(reloads(&streams2.take_effects()), [&key2]);

    // The reload lands under the old hash, as a run that saw the settings before the edit
    // would: the stream doesn't start, and asks again only after the backoff, not at once.
    world.base(&key, Some(8));
    land(
        &mut streams,
        &key,
        8,
        "[]",
        spec("tail"),
        false,
        Millis(30),
        &world,
    );
    streams.sync(Millis(30), &world);
    assert!(streams.take_effects().is_empty());
    assert_eq!(streams.next_deadline(), Some(Millis(1_030)));
    streams.tick(Millis(1_030), &world);
    assert_eq!(reloads(&streams.take_effects()), [&key]);
}

#[test]
fn a_stream_that_never_starts_keeps_no_ring() {
    let limits = StreamLimits {
        streams_max: 1,
        ..StreamLimits::production()
    };
    let world = World::new();
    let mut streams = Streams::new(limits);
    let (first, second) = (key(1), key(2));
    for (id, key) in [(1, &first), (2, &second)] {
        world.watch(key, true);
        world.base(key, Some(id));
        land(
            &mut streams,
            key,
            id,
            r#"{"type":"combine/log@1","records":[{"text":"base"}]}"#,
            spec("tail"),
            false,
            Millis(0),
            &world,
        );
    }
    assert_eq!(starts(&streams.take_effects()), [&first]);
    assert!(streams.result(&first, 1).is_some());
    assert!(
        streams.result(&second, 2).is_none(),
        "a stream with no place keeps a second copy of its base"
    );
    // The first one stops; the second's fresh result starts it, and it has a ring then.
    world.watch(&first, false);
    streams.sync(Millis(1), &world);
    streams.tick(Millis(10_001), &world);
    assert_eq!(reloads(&streams.take_effects()), [&second]);
    world.base(&second, Some(3));
    land(
        &mut streams,
        &second,
        3,
        r#"{"type":"combine/log@1","records":[{"text":"base"}]}"#,
        spec("tail"),
        false,
        Millis(10_002),
        &world,
    );
    assert_eq!(starts(&streams.take_effects()), [&second]);
    let result = streams
        .result(&second, 3)
        .expect("a running stream's result");
    assert!(result.text.contains("base"));
}

#[test]
fn an_older_run_ending_leaves_a_pending_reload_and_its_place() {
    let limits = StreamLimits {
        streams_max: 1,
        ..StreamLimits::production()
    };
    let (keys, mut streams, world) = waiting(limits, 2);
    let (older, younger) = (&keys[0], &keys[1]);
    streams.sync(Millis(10), &world);
    assert_eq!(reloads(&streams.take_effects()), [older]);
    // A run of the panel ends with no new result before the scheduler has taken the reload,
    // then one ordered before the reload's generation: neither answers it.
    streams.reload_failed(older, 4, Millis(15));
    streams.reload_asked(older, 5);
    streams.reload_failed(older, 4, Millis(20));
    streams.sync(Millis(20), &world);
    assert!(
        streams.take_effects().is_empty(),
        "an older run released the pending reload's place"
    );
    assert_eq!(streams.next_deadline(), None, "a retry was scheduled");
    streams.tick(Millis(5_000), &world);
    assert!(
        streams.take_effects().is_empty(),
        "the reload was asked again"
    );
    // The reload's own run, or a newer one, does answer it.
    streams.reload_failed(older, 5, Millis(5_010));
    streams.sync(Millis(5_010), &world);
    assert_eq!(reloads(&streams.take_effects()), [younger]);
}

// status

const WALL: u64 = 1_700_000_000_000;

fn state_at(streams: &Streams, key: &StreamKey, now: u64, world: &World) -> Option<StreamStatus> {
    streams.status(key, Millis(now), world)
}

#[test]
fn status_follows_a_stream_from_running_to_stopped_and_back() {
    let other = key(2);
    let (key, mut streams, world, gen, inbox) = started(false, "[]");
    assert_eq!(
        state_at(&streams, &other, 0, &world),
        None,
        "a panel with no stream"
    );

    // Asked for, not yet spawned: no start time.
    assert_eq!(
        state_at(&streams, &key, 0, &world),
        Some(StreamStatus {
            state: StreamState::Starting,
            label: "tail".to_owned(),
            started_ms: None,
            retry_in_ms: None,
            appended: 0,
            lines_dropped: 0,
            points_skipped: 0,
        })
    );
    // An acknowledgement of another generation changes nothing.
    streams.spawned(&key, gen + 1, WALL - 1);
    assert_eq!(
        state_at(&streams, &key, 10, &world).unwrap().state,
        StreamState::Starting
    );
    streams.spawned(&key, gen, WALL + 20);

    // 401 lines at once: the burst keeps 400 and drops one; the batches append the 400.
    push_lines(&inbox, gen, 0, 401, 0);
    streams.tick(Millis(100), &world);
    streams.take_effects();
    assert_eq!(
        state_at(&streams, &key, 500, &world),
        Some(StreamStatus {
            state: StreamState::Running,
            label: "tail".to_owned(),
            started_ms: Some(WALL + 20),
            retry_in_ms: None,
            appended: 400,
            lines_dropped: 1,
            points_skipped: 0,
        })
    );
    // The start is the one acknowledged: a second acknowledgement, or a later read, keeps it.
    streams.spawned(&key, gen, WALL + 9_999);
    assert_eq!(
        state_at(&streams, &key, 900, &world).unwrap().started_ms,
        Some(WALL + 20)
    );

    // The process exits: it is ending while the runner reads what it left.
    streams.exited(&key, gen);
    let ending = state_at(&streams, &key, 950, &world).unwrap();
    assert_eq!(
        (ending.state, ending.started_ms),
        (StreamState::Ending, Some(WALL + 20))
    );

    // Its end comes: it restarts after 1 s.
    streams.ended(&key, gen, StreamEnd::Exited(1), Millis(1_000), &world);
    let restarting = state_at(&streams, &key, 1_200, &world).unwrap();
    assert_eq!(
        (
            restarting.state,
            restarting.started_ms,
            restarting.retry_in_ms
        ),
        (StreamState::Restarting, None, Some(800))
    );
    assert_eq!(restarting.appended, 400, "a restart keeps the appends");

    // Unwatched past the grace: stopped, its appends discarded.
    world.watch(&key, false);
    streams.sync(Millis(1_200), &world);
    streams.tick(Millis(11_200), &world);
    streams.take_effects();
    let stopped = state_at(&streams, &key, 11_300, &world).unwrap();
    assert_eq!(
        (stopped.state, stopped.appended, stopped.lines_dropped),
        (StreamState::Stopped, 0, 0)
    );

    // Watched again: it asks for a reload and holds a place until it is answered.
    world.watch(&key, true);
    streams.sync(Millis(11_400), &world);
    assert_eq!(reloads(&streams.take_effects()), [&key]);
    assert_eq!(
        state_at(&streams, &key, 11_400, &world).unwrap().state,
        StreamState::ReloadPending
    );

    // The reload fails: it asks again after the backoff.
    streams.reload_asked(&key, 3);
    streams.reload_failed(&key, 3, Millis(11_500));
    let backoff = state_at(&streams, &key, 11_600, &world).unwrap();
    assert_eq!(
        (backoff.state, backoff.retry_in_ms),
        (StreamState::ReloadBackoff, Some(900))
    );

    // Its base goes: no stream is shown.
    world.base(&key, Some(8));
    assert_eq!(state_at(&streams, &key, 11_700, &world), None);
}

#[test]
fn status_shows_a_stream_that_waits_for_a_place() {
    let limits = StreamLimits {
        streams_max: 1,
        ..StreamLimits::production()
    };
    let (keys, mut streams, world) = waiting(limits, 2);
    streams.sync(Millis(10), &world);
    assert_eq!(reloads(&streams.take_effects()), [&keys[0]]);
    assert_eq!(
        state_at(&streams, &keys[0], 10, &world).unwrap().state,
        StreamState::ReloadPending
    );
    assert_eq!(
        state_at(&streams, &keys[1], 10, &world).unwrap().state,
        StreamState::WaitingForPlace
    );
    world.approved.set(false);
    assert_eq!(
        state_at(&streams, &keys[1], 20, &world).unwrap().state,
        StreamState::Stopped,
        "an unapproved stream waits for nothing"
    );
}

#[test]
fn sample_lines_are_made_as_a_stream_makes_lines() {
    let text = sample_lines_json(&["a\u{1b}b".to_owned()], WALL + 5);
    let lines: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        lines,
        json!([{"at": "2023-11-14T22:13:20.005Z", "text": "a\\u001Bb"}])
    );
    // Below, at and above the runner's 4,096-byte read limit, ASCII and multibyte: a line that
    // reaches it keeps 4,096 bytes and is marked cut, as the runner reads it.
    let cases = [
        ("x".repeat(4_095), false),
        ("x".repeat(4_096), true),
        ("x".repeat(4_097), true),
        (format!("{}\u{e9}", "x".repeat(4_093)), false),
        ("\u{e9}".repeat(2_048), true),
        (format!("{}\u{e9}", "x".repeat(4_095)), true),
    ];
    for (line, cut) in cases {
        let text = sample_lines_json(std::slice::from_ref(&line), WALL);
        let lines: Value = serde_json::from_str(&text).unwrap();
        let kept = &line.as_bytes()[..line.len().min(4_096)];
        assert_eq!(
            lines[0]["text"],
            line_text(kept, cut),
            "a line of {} bytes",
            line.len()
        );
    }
}
