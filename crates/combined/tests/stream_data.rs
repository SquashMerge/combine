//! What a chart and a table that a stream updates keep: `core::Points` and `core::Replaced`.

use std::sync::Arc;

use combined::core::{parse_rfc3339_ms, Committed, PointLimits, Points, Replaced};
use serde_json::{json, Value};

const SERIES: &str = "combine/series@1";
const WIDE: PointLimits = PointLimits {
    window_ms: None,
    points: 1_000,
    bytes: 983_040,
};

/// The point of `series` at `seconds` past ten.
fn at(series: &str, seconds: u32) -> Value {
    let (minutes, seconds) = (seconds / 60, seconds % 60);
    json!({"x": format!("2026-12-30T10:{minutes:02}:{seconds:02}Z"), "series": series, "y": 1})
}

fn chart(base: &[Value], limits: PointLimits) -> Points {
    let base = json!({"type": SERIES, "records": base}).to_string();
    Points::new(SERIES, &base, limits)
}

/// Takes `records`, and gives what was committed with how many points were left out.
fn take(chart: &mut Points, records: &[Value]) -> (Committed, u64) {
    let admitted = chart.admit(records);
    let skipped = admitted.skipped();
    (chart.commit(admitted), skipped)
}

/// The kept points as `series@seconds`, from the result text.
fn held(chart: &Points) -> Vec<String> {
    let result: Value = serde_json::from_str(&chart.text()).unwrap();
    result["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| {
            let x = point["x"].as_str().unwrap();
            let ms =
                parse_rfc3339_ms(x).unwrap() - parse_rfc3339_ms("2026-12-30T10:00:00Z").unwrap();
            format!("{}@{}", point["series"].as_str().unwrap(), ms / 1_000)
        })
        .collect()
}

fn committed(from_seq: u64, kept: u64) -> Committed {
    Committed { from_seq, kept }
}

#[test]
fn a_point_older_than_the_newest_of_any_series_is_left_out() {
    let mut chart = chart(&[at("A", 10), at("A", 14)], WIDE);
    assert_eq!(chart.taken(), 0);
    assert_eq!(take(&mut chart, &[at("B", 9)]), (committed(0, 2), 1));
    assert_eq!(take(&mut chart, &[at("B", 14)]), (committed(0, 3), 0));
    assert_eq!(take(&mut chart, &[at("A", 15)]), (committed(1, 4), 0));
    assert_eq!(held(&chart), ["A@10", "A@14", "B@14", "A@15"]);
}

#[test]
fn a_batch_is_sorted_and_equal_times_keep_their_order() {
    let mut chart = chart(&[], WIDE);
    let batch = [at("B", 12), at("A", 12), at("A", 10), at("B", 11)];
    assert_eq!(take(&mut chart, &batch), (committed(0, 4), 0));
    assert_eq!(held(&chart), ["A@10", "B@11", "B@12", "A@12"]);
}

#[test]
fn a_repeated_point_is_left_out_and_not_counted() {
    let mut chart = chart(&[at("A", 10), at("A", 11)], WIDE);
    let again = [at("A", 10), at("A", 11), at("A", 12), at("A", 12)];
    assert_eq!(take(&mut chart, &again), (committed(0, 3), 0));
    // The same instant with another offset, and one that differs below a millisecond.
    let same = [
        json!({"x": "2026-12-30T11:00:12+01:00", "series": "A", "y": 2}),
        json!({"x": "2026-12-30T10:00:12.0004Z", "series": "A", "y": 3}),
    ];
    assert_eq!(take(&mut chart, &same), (committed(1, 3), 0));
}

#[test]
fn a_clock_that_goes_back_leaves_every_point_out_until_it_has_caught_up() {
    let mut chart = chart(&[at("A", 600)], WIDE);
    let late: Vec<Value> = (0..5).map(|second| at("A", second)).collect();
    assert_eq!(take(&mut chart, &late), (committed(0, 1), 5));
    assert_eq!(take(&mut chart, &[at("A", 601)]), (committed(0, 2), 0));
}

#[test]
fn a_series_keeps_its_unit_while_the_chart_holds_a_point_of_it() {
    let in_unit = |series: &str, seconds, unit: &str| {
        let mut point = at(series, seconds);
        point["unit"] = json!(unit);
        point
    };
    let limits = PointLimits {
        window_ms: Some(10_000),
        ..WIDE
    };
    let mut chart = chart(&[in_unit("A", 0, "MB")], limits);
    assert_eq!(
        take(&mut chart, &[in_unit("A", 1, "GB")]),
        (committed(0, 1), 1)
    );
    assert_eq!(take(&mut chart, &[at("A", 1)]), (committed(0, 1), 1));
    // In one batch the first point of a series decides.
    let new = [in_unit("B", 2, "s"), in_unit("B", 3, "ms")];
    assert_eq!(take(&mut chart, &new), (committed(0, 2), 1));
    assert_eq!(take(&mut chart, &[at("C", 11)]), (committed(1, 2), 0));
    assert_eq!(
        take(&mut chart, &[in_unit("A", 12, "GB")]),
        (committed(2, 3), 0)
    );
}

#[test]
fn the_window_holds_its_first_instant_and_moves_only_with_a_taken_point() {
    let limits = PointLimits {
        window_ms: Some(10_000),
        ..WIDE
    };
    let mut chart = chart(&[at("A", 0), at("A", 1)], limits);
    assert_eq!(take(&mut chart, &[at("A", 10)]), (committed(0, 3), 0));
    assert_eq!(take(&mut chart, &[at("B", 5)]), (committed(1, 3), 1));
    assert_eq!(take(&mut chart, &[at("A", 11)]), (committed(1, 3), 0));
    assert_eq!(held(&chart), ["A@1", "A@10", "A@11"]);
}

/// What a client does with an update: adds the points, then drops the oldest until as many
/// are left as the chart keeps.
#[test]
fn a_client_that_follows_kept_holds_the_same_points() {
    let one = at("A", 0).to_string().len();
    for limits in [
        PointLimits {
            window_ms: Some(7_000),
            points: 9,
            bytes: 983_040,
        },
        PointLimits {
            window_ms: None,
            points: 5,
            bytes: 983_040,
        },
        PointLimits {
            window_ms: Some(60_000),
            points: 1_000,
            bytes: 60 + 6 * one,
        },
    ] {
        let mut chart = chart(&[at("A", 3), at("B", 1), at("A", 2)], limits);
        let mut client = held(&chart);
        let mut seq = chart.taken();
        for step in 0..60_u32 {
            let batch: Vec<Value> = (0..step % 5)
                .map(|n| at(["A", "B", "C"][((step + n) % 3) as usize], step + 3 * n))
                .collect();
            let admitted = chart.admit(&batch);
            let new: Vec<String> = admitted
                .records()
                .map(|text| {
                    let point: Value = serde_json::from_str(text).unwrap();
                    let x = parse_rfc3339_ms(point["x"].as_str().unwrap()).unwrap();
                    let start = parse_rfc3339_ms("2026-12-30T10:00:00Z").unwrap();
                    format!(
                        "{}@{}",
                        point["series"].as_str().unwrap(),
                        (x - start) / 1_000
                    )
                })
                .collect();
            let now = chart.commit(admitted);
            assert_eq!(now.from_seq, seq);
            seq += new.len() as u64;
            client.extend(new);
            client.drain(..client.len() - now.kept as usize);
            assert_eq!(client, held(&chart), "step {step}");
            assert_eq!(chart.taken(), seq);
            assert!(chart.text().len() <= limits.bytes);
        }
    }
}

#[test]
fn a_batch_larger_than_the_chart_counts_every_point_it_took() {
    let limits = PointLimits { points: 2, ..WIDE };
    let mut chart = chart(&[at("A", 0)], limits);
    let batch: Vec<Value> = (1..6).map(|second| at("A", second)).collect();
    assert_eq!(take(&mut chart, &batch), (committed(0, 2), 0));
    assert_eq!(chart.taken(), 5);
    assert_eq!(held(&chart), ["A@4", "A@5"]);
}

#[test]
fn admitting_changes_nothing_and_tells_the_size() {
    let chart = chart(&[at("A", 0)], WIDE);
    let before = chart.text();
    let admitted = chart.admit(&[at("A", 1), at("B", 1)]);
    let array: Vec<&str> = admitted.records().map(|text| &**text).collect();
    let array = format!("[{}]", array.join(","));
    assert_eq!(admitted.array_bytes(), array.len());
    assert_eq!(chart.text(), before);
    assert_eq!(chart.taken(), 0);
    let none = chart.admit(&[]);
    assert!(none.is_empty());
    assert_eq!(none.array_bytes(), 2);
}

#[test]
fn a_result_text_keeps_its_envelope_and_its_size_is_known() {
    let base = json!({
        "type": SERIES,
        "records": [at("A", 1), at("A", 0)],
        "as_of": "2026-12-30T10:00:01Z",
        "errors": [{"source": "cpu", "code": "partial", "message": "one core \"0\""}],
    });
    let chart = Points::new(SERIES, &base.to_string(), WIDE);
    let text = chart.text();
    let result: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(result["as_of"], base["as_of"]);
    assert_eq!(result["errors"], base["errors"]);
    assert_eq!(result["records"], json!([at("A", 0), at("A", 1)]));
    // The size it counts is the text's: with exactly that much room both points stay.
    for (room, kept) in [(text.len(), 2), (text.len() - 1, 1)] {
        let limits = PointLimits {
            bytes: room,
            ..WIDE
        };
        let chart = Points::new(SERIES, &base.to_string(), limits);
        assert_eq!(held(&chart).len(), kept, "{room} bytes");
    }

    let bare = Points::new(SERIES, &json!([at("A", 0)]).to_string(), WIDE);
    assert_eq!(held(&bare), ["A@0"]);
    let empty = Points::new(SERIES, "[]", WIDE);
    assert_eq!(empty.text(), r#"{"type":"combine/series@1","records":[]}"#);
}

#[test]
fn an_update_replaces_a_table_whole_and_clears_its_errors() {
    let base = r#"{"type":"combine/row@1","records":[{"key":"a","cells":{}}],"as_of":"2026-12-30T10:00:01Z","errors":[{"source":"x","code":"c","message":"m"}]}"#;
    let mut table = Replaced::new("combine/row@1", base);
    assert_eq!(table.seq(), 0);
    let before: Value = serde_json::from_str(&table.text()).unwrap();
    assert_eq!(before, serde_json::from_str::<Value>(base).unwrap());

    assert_eq!(
        table.replace(vec![Arc::from(r#"{"key":"b","cells":{}}"#)]),
        1
    );
    assert_eq!(
        table.text(),
        r#"{"type":"combine/row@1","records":[{"key":"b","cells":{}}],"as_of":"2026-12-30T10:00:01Z"}"#
    );
    assert_eq!(table.replace(Vec::new()), 2);
    assert_eq!(
        table.text(),
        r#"{"type":"combine/row@1","records":[],"as_of":"2026-12-30T10:00:01Z"}"#
    );
    assert_eq!(table.seq(), 2);
}
