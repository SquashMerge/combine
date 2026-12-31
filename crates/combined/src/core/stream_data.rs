//! What a stream makes of the result of a chart or a table (SPEC.md, Streaming loaders). A time
//! chart keeps a window of points ([`Points`]); a table or a category chart is replaced whole
//! ([`Replaced`]). No clock, no lines and no wire: `core::streams` owns those.
//!
//! Time only moves forward in a chart. A point older than the newest one is left out, so the
//! kept points are always the end of one list in time order. That is why a client needs no more
//! than the new points and how many are kept: every limit only removes from the front.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use serde_json::Value;

use super::records::parse_rfc3339_ms;

/// The parts of a base result that its records are put back into.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Envelope {
    /// The record type's name as JSON text.
    record_type: String,
    as_of: Option<String>,
    errors: Option<String>,
}

impl Envelope {
    /// Reads a base result once: an envelope or a bare array of records.
    fn parse(record_type: &str, base: &str) -> (Envelope, Vec<Value>) {
        let mut envelope = Envelope {
            record_type: Value::from(record_type).to_string(),
            as_of: None,
            errors: None,
        };
        let records = match serde_json::from_str::<Value>(base) {
            Ok(Value::Array(records)) => records,
            Ok(Value::Object(mut fields)) => {
                envelope.as_of = fields.remove("as_of").map(|value| value.to_string());
                envelope.errors = fields.remove("errors").map(|value| value.to_string());
                match fields.remove("records") {
                    Some(Value::Array(records)) => records,
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        };
        (envelope, records)
    }

    fn text<'a>(&self, records: impl Iterator<Item = &'a str>, records_bytes: usize) -> String {
        let mut text = String::with_capacity(self.bytes() + records_bytes);
        text.push_str("{\"type\":");
        text.push_str(&self.record_type);
        text.push_str(",\"records\":[");
        for (index, record) in records.enumerate() {
            if index > 0 {
                text.push(',');
            }
            text.push_str(record);
        }
        text.push(']');
        for (key, value) in [("as_of", &self.as_of), ("errors", &self.errors)] {
            if let Some(value) = value {
                text.push_str(",\"");
                text.push_str(key);
                text.push_str("\":");
                text.push_str(value);
            }
        }
        text.push('}');
        text
    }

    /// The bytes of [`Envelope::text`] around the records.
    fn bytes(&self) -> usize {
        let field = |key: &str, value: &Option<String>| {
            value
                .as_ref()
                .map_or(0, |value| key.len() + ",\"\":".len() + value.len())
        };
        "{\"type\":,\"records\":[]}".len()
            + self.record_type.len()
            + field("as_of", &self.as_of)
            + field("errors", &self.errors)
    }
}

/// The bytes of `count` records of `bytes` in all, with the commas between them.
fn joined(bytes: usize, count: usize) -> usize {
    bytes + count.saturating_sub(1)
}

/// What a chart keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointLimits {
    /// A point is kept while it is at most this much older than the newest; `None` keeps by
    /// count and size alone.
    pub window_ms: Option<i64>,
    pub points: usize,
    /// Bytes of the whole result text.
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Point {
    at: i64,
    series: Arc<str>,
    unit: Option<Arc<str>>,
    text: Arc<str>,
}

impl Point {
    /// `None` for a record that isn't a point with a time, which a checked result doesn't hold.
    fn read(record: &Value) -> Option<Point> {
        let field = |name: &str| record.get(name).and_then(Value::as_str);
        Some(Point {
            at: parse_rfc3339_ms(field("x")?)?,
            series: Arc::from(field("series")?),
            unit: field("unit").map(Arc::from),
            text: Arc::from(record.to_string()),
        })
    }
}

/// The points of one batch that a chart takes, and how many it leaves out. Nothing has changed
/// yet: [`Points::commit`] puts them in.
#[derive(Debug, PartialEq, Eq)]
pub struct Admitted {
    points: Vec<Point>,
    skipped: u64,
}

impl Admitted {
    /// The points' texts, oldest first.
    pub fn records(&self) -> impl Iterator<Item = &Arc<str>> {
        self.points.iter().map(|point| &point.text)
    }

    /// No point was taken.
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// Points older than the chart's newest or in another unit than their series. One that
    /// repeats a kept point isn't counted: a source prints its last points again when it
    /// restarts.
    pub fn skipped(&self) -> u64 {
        self.skipped
    }

    /// The bytes of the points as a JSON array.
    pub fn array_bytes(&self) -> usize {
        let bytes = self.points.iter().map(|point| point.text.len()).sum();
        "[]".len() + joined(bytes, self.points.len())
    }
}

/// Where a commit left the chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Committed {
    /// How many points had been taken before these.
    pub from_seq: u64,
    /// How many the chart holds now.
    pub kept: u64,
}

/// A time chart's points, oldest first.
#[derive(Debug, Clone)]
pub struct Points {
    envelope: Envelope,
    limits: PointLimits,
    points: VecDeque<Point>,
    /// The bytes of every kept point's text.
    bytes: usize,
    /// The kept points by series and time.
    at: BTreeSet<(Arc<str>, i64)>,
    /// The series among the kept points: the unit, and how many points.
    series: BTreeMap<Arc<str>, (Option<Arc<str>>, usize)>,
    taken: u64,
}

impl Points {
    /// The chart of a base result. Its points pass the rules a stream's points do.
    pub fn new(record_type: &str, base: &str, limits: PointLimits) -> Points {
        let (envelope, records) = Envelope::parse(record_type, base);
        let mut chart = Points {
            envelope,
            limits,
            points: VecDeque::new(),
            bytes: 0,
            at: BTreeSet::new(),
            series: BTreeMap::new(),
            taken: 0,
        };
        let base = chart.admit(&records);
        chart.commit(base);
        chart.taken = 0;
        chart
    }

    /// What the chart takes of a batch of checked points, given in any order.
    pub fn admit(&self, records: &[Value]) -> Admitted {
        let mut batch: Vec<Point> = records.iter().filter_map(Point::read).collect();
        batch.sort_by_key(|point| point.at);
        let mut admitted = Admitted {
            points: Vec::with_capacity(batch.len()),
            skipped: 0,
        };
        let newest = self.points.back().map(|point| point.at);
        let mut at = BTreeSet::new();
        let mut units: BTreeMap<Arc<str>, Option<Arc<str>>> = BTreeMap::new();
        for point in batch {
            let place = (Arc::clone(&point.series), point.at);
            if self.at.contains(&place) || at.contains(&place) {
                continue;
            }
            let unit = match self.series.get(&point.series) {
                Some((unit, _)) => Some(unit),
                None => units.get(&point.series),
            };
            let older = newest.is_some_and(|newest| point.at < newest);
            if older || unit.is_some_and(|unit| *unit != point.unit) {
                admitted.skipped += 1;
                continue;
            }
            units.insert(Arc::clone(&point.series), point.unit.clone());
            at.insert(place);
            admitted.points.push(point);
        }
        admitted
    }

    /// Puts in what [`Points::admit`] took from the chart as it still is, then drops from the
    /// front what is past a limit.
    pub fn commit(&mut self, admitted: Admitted) -> Committed {
        let from_seq = self.taken;
        for point in admitted.points {
            self.taken = self.taken.saturating_add(1);
            self.bytes += point.text.len();
            self.at.insert((Arc::clone(&point.series), point.at));
            self.series
                .entry(Arc::clone(&point.series))
                .or_insert_with(|| (point.unit.clone(), 0))
                .1 += 1;
            self.points.push_back(point);
        }
        while self.over_limit() {
            self.drop_oldest();
        }
        Committed {
            from_seq,
            kept: self.points.len() as u64,
        }
    }

    fn over_limit(&self) -> bool {
        let (Some(oldest), Some(newest)) = (self.points.front(), self.points.back()) else {
            return false;
        };
        let outside = |window: i64| newest.at.saturating_sub(oldest.at) > window;
        self.limits.window_ms.is_some_and(outside)
            || self.points.len() > self.limits.points
            || self.envelope.bytes() + joined(self.bytes, self.points.len()) > self.limits.bytes
    }

    fn drop_oldest(&mut self) {
        let Some(oldest) = self.points.pop_front() else {
            return;
        };
        self.bytes -= oldest.text.len();
        if let Some((_, count)) = self.series.get_mut(&oldest.series) {
            *count -= 1;
            if *count == 0 {
                self.series.remove(&oldest.series);
            }
        }
        self.at.remove(&(oldest.series, oldest.at));
    }

    /// How many of the stream's points were taken since the base, also those dropped again.
    pub fn taken(&self) -> u64 {
        self.taken
    }

    /// The whole result.
    pub fn text(&self) -> String {
        self.envelope.text(
            self.points.iter().map(|point| &*point.text),
            joined(self.bytes, self.points.len()),
        )
    }
}

/// The result of a table or a category chart: the base until the first update, then the newest
/// update alone.
#[derive(Debug, Clone)]
pub struct Replaced {
    envelope: Envelope,
    records: Vec<Arc<str>>,
    seq: u64,
}

impl Replaced {
    pub fn new(record_type: &str, base: &str) -> Replaced {
        let (envelope, records) = Envelope::parse(record_type, base);
        Replaced {
            envelope,
            records: records.iter().map(|r| Arc::from(r.to_string())).collect(),
            seq: 0,
        }
    }

    /// Puts checked records in place of all there were, and gives the update's number. The
    /// base's errors were about the base's records, so they go with them.
    pub fn replace(&mut self, records: Vec<Arc<str>>) -> u64 {
        self.envelope.errors = None;
        self.records = records;
        self.seq = self.seq.saturating_add(1);
        self.seq
    }

    /// The records alone, to be put in place of a base that is older than they are.
    pub fn into_records(self) -> Vec<Arc<str>> {
        self.records
    }

    /// How many updates replaced the base.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// The whole result.
    pub fn text(&self) -> String {
        let bytes = self.records.iter().map(|record| record.len()).sum();
        self.envelope.text(
            self.records.iter().map(|record| &**record),
            joined(bytes, self.records.len()),
        )
    }
}
