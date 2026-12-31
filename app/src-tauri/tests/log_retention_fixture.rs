//! The daemon's ring and the app's record lengths agree on a log whose records hold numbers that
//! serde_json and JavaScript spell differently (`1e+20` against `100000000000000000000`).
//!
//! A real `combined` stream ring takes 1,000 mapped records of 4,096-byte texts with 150 such
//! numbers each, in 10 appends. The app's `record_bytes` must count each record of the appends
//! and of the pulled result exactly as the ring does. What the webview needs to replay it is
//! written to `app/web/test/fixtures/log-retention-numeric.json`: each append's and the result's
//! lengths, one record as the daemon wrote it, and the ring's kept count. The web suite replays
//! the appends through its parse, live and paused paths and must keep the same count.
//!
//! `COMBINE_WRITE_FIXTURES=1` rewrites the fixture; otherwise the test fails when it is stale.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use combine_app::hosts::record_bytes::{array_bytes, result_bytes};
use combined::core::{
    Descriptor, DescriptorSpec, Line, RunInputs, StreamEffect, StreamKey, StreamLimits,
    StreamWorld, Streams,
};
use combined::model::{Millis, PanelId, SpaceId};
use combined::ports::{LoaderOutput, LoaderRun, StreamMode, StreamRequest, StreamSpec, Trace};
use serde_json::{json, Value};

const LINES: usize = 1_000;
const BATCH: usize = 100;
const TEXT_BYTES: usize = 4_096;
const EXT_LOGS: usize = 150;
const AT: &str = "2026-12-01T09:00:00.000Z";
const BASE_ID: u64 = 7;

struct World;

impl StreamWorld for World {
    fn watched(&self, _key: &StreamKey) -> bool {
        true
    }
    fn last_good(&self, _key: &StreamKey) -> Option<u64> {
        Some(BASE_ID)
    }
    fn approves(&self, _spec: &StreamSpec) -> bool {
        true
    }
    fn approves_label(&self, _spec: &StreamSpec) -> bool {
        true
    }
}

/// The record the web suite rebuilds for line `n`: the same text, `at` and numbers.
fn record(n: usize) -> Value {
    let text = format!("{:x<width$}", format!("line {n} "), width = TEXT_BYTES);
    json!({ "at": AT, "text": text, "ext": { "logs": vec![1e20; EXT_LOGS] } })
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
            plugin: Some("logs"),
        })
        .expect("descriptor"),
    }
}

fn lens(records: &[Arc<str>]) -> Vec<u32> {
    records
        .iter()
        .map(|r| u32::try_from(r.len()).expect("fits"))
        .collect()
}

#[test]
fn the_app_counts_numeric_log_records_as_the_ring_keeps_them() {
    let key = StreamKey {
        space: SpaceId("/work".to_owned()),
        panel: PanelId::new("log".to_owned()).expect("panel"),
    };
    let world = World;
    let mut streams = Streams::new(StreamLimits::production());
    streams.result_landed(
        key.clone(),
        BASE_ID,
        Arc::from("[]"),
        0,
        Some(StreamRequest {
            spec: StreamSpec {
                label: "tail".to_owned(),
                definition_hash: "h".to_owned(),
                program: "tail".to_owned(),
                args: vec!["-f".to_owned()],
                env: BTreeMap::new(),
            },
            on_lines: true,
            mode: StreamMode::Log,
            window_secs: None,
        }),
        inputs(),
        Millis(0),
        &world,
    );
    let StreamEffect::Start { gen, inbox, .. } = streams.take_effects().remove(0) else {
        panic!("expected a start");
    };
    inbox.begin(gen);

    let mut sent: Vec<Arc<str>> = Vec::new();
    let mut appends: Vec<Vec<u32>> = Vec::new();
    let mut now = 0;
    for b in 0..LINES / BATCH {
        for n in 0..BATCH {
            inbox.push(
                gen,
                Line {
                    at_wall_ms: 1_700_000_000_000 + now,
                    read_ms: Millis(now),
                    text: format!("l{}", b * BATCH + n),
                },
            );
        }
        streams.lines_waiting(&key, gen, Millis(now));
        let mut effects = streams.take_effects();
        if effects.is_empty() {
            streams.tick(Millis(now + 150), &world);
            effects = streams.take_effects();
        }
        let Some(StreamEffect::Map { batch, .. }) = effects.pop() else {
            panic!("expected a map for batch {b}");
        };
        let records: Vec<Value> = (b * BATCH..(b + 1) * BATCH).map(record).collect();
        streams.mapped(
            &key,
            batch,
            Ok(LoaderRun {
                output: LoaderOutput::Returned(Value::Array(records).to_string()),
                trace: Trace::new(),
                finished_ms: 1_700_000_000_000,
                stream: None,
            }),
            Millis(now + 200),
        );
        let effects = streams.take_effects();
        let [StreamEffect::Append(append)] = effects.as_slice() else {
            panic!("expected one append for batch {b}, got {effects:?}");
        };
        assert_eq!(append.lines_dropped, 0);
        assert_eq!(append.records.len(), BATCH);
        // The append as the daemon sends it (`append_message`), counted as the app counts it.
        let text = format!("[{}]", append.records.join(","));
        let counted = array_bytes(&text).expect("splits");
        assert_eq!(counted, lens(&append.records), "batch {b}");
        appends.push(counted);
        sent.extend(append.records.iter().cloned());
        now += 1_000;
    }
    assert_eq!(sent.len(), LINES);
    let sample = sent[0].to_string();
    assert!(sample.contains("1e+20"), "{sample}");

    let pulled = streams.result(&key, BASE_ID).expect("the ring's result");
    let ring: Value = serde_json::from_str(&pulled.text).expect("JSON");
    let kept = ring["records"].as_array().expect("records").len();
    let tail = &sent[LINES - kept..];
    assert_eq!(
        ring["records"],
        Value::Array(
            tail.iter()
                .map(|r| serde_json::from_str(r).expect("record"))
                .collect()
        )
    );
    let counted = result_bytes(&pulled.text).expect("splits");
    assert_eq!(counted.records, lens(tail));
    let joined: usize = tail.iter().map(|r| r.len() + 1).sum::<usize>() - 1;
    assert_eq!(
        usize::try_from(counted.envelope).expect("fits"),
        pulled.text.len() - joined
    );
    // JavaScript spells these numbers shorter: counting its own text would keep fewer.
    assert!(kept > 150 && kept < LINES, "kept {kept}");

    let fixture = json!({
        "lines": LINES,
        "batch": BATCH,
        "textBytes": TEXT_BYTES,
        "extLogs": EXT_LOGS,
        "at": AT,
        "sampleRecord": sample,
        "appendRecordBytes": appends,
        "result": {
            "recordBytes": counted.records,
            "envelopeBytes": counted.envelope,
            "bytes": pulled.text.len(),
        },
        "ringKept": kept,
    });
    let text = format!(
        "{}\n",
        serde_json::to_string(&fixture).expect("fixture text")
    );
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../web/test/fixtures/log-retention-numeric.json");
    if std::env::var("COMBINE_WRITE_FIXTURES").as_deref() == Ok("1") {
        std::fs::write(&path, &text).expect("write the fixture");
    }
    let committed = std::fs::read_to_string(&path).expect("read the fixture");
    assert_eq!(
        serde_json::from_str::<Value>(&committed).expect("fixture JSON"),
        fixture,
        "the fixture is stale; rerun with COMBINE_WRITE_FIXTURES=1"
    );
}
