//! What a stream tells clients about a chart or a table (SPEC.md, Streaming loaders): one update
//! as the message it goes out as, where the stream stands, and what waits for one connection.

use std::sync::Arc;

use combine_protocol::{
    DaemonMessage, PanelResultAppend, PanelResultReplace, PanelStreamState, RecordsJson,
    ResultStream, WireMessage,
};

use super::records::{Descriptor, RecordType, XAxis};
use super::streams::StreamKey;
use crate::ports::StreamMode;

/// The most bytes of one update's whole frame. It is what a keystroke's echo may wait behind.
pub const UPDATE_FRAME_MAX_BYTES: usize = 65_536;

/// What a stream does with the result of a panel of this descriptor: `Off` for a type no stream
/// extends, and for a paged table.
pub fn stream_mode_of(descriptor: &Descriptor) -> StreamMode {
    match descriptor.record_type {
        RecordType::Log => StreamMode::Log,
        _ if descriptor.paging.is_some() => StreamMode::Off,
        RecordType::Series if descriptor.x_axis == Some(XAxis::Time) => StreamMode::Points,
        RecordType::Series | RecordType::Row => StreamMode::Replace,
        _ => StreamMode::Off,
    }
}

/// What an update does to the records a client holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Adds points at the end, then drops the oldest until `kept` are left.
    Points {
        /// How many points were taken before these.
        from_seq: u64,
        records: Vec<Arc<str>>,
        kept: u64,
    },
    /// Puts these records in place of all.
    Replace { seq: u64, records: Vec<Arc<str>> },
}

/// One accepted update of a chart or a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub key: StreamKey,
    pub result_id: u64,
    pub change: Change,
    /// When the newest line behind it was read, by the wall clock.
    pub updated_ms: u64,
    /// The stream's running count of dropped lines, as of this update.
    pub lines_dropped: u64,
}

fn array(records: &[Arc<str>]) -> Option<RecordsJson> {
    let records: Vec<&str> = records.iter().map(|record| &**record).collect();
    RecordsJson::new(format!("[{}]", records.join(","))).ok()
}

impl Update {
    pub fn message(&self) -> Option<DaemonMessage> {
        let space = self.key.space.0.clone();
        let panel = self.key.panel.as_str().to_owned();
        Some(match &self.change {
            Change::Points {
                from_seq,
                records,
                kept,
            } => DaemonMessage::PanelResultAppend(PanelResultAppend {
                space,
                panel,
                result_id: self.result_id,
                from_seq: *from_seq,
                records: array(records)?,
                lines_dropped: self.lines_dropped,
                kept: Some(*kept),
                updated_ms: Some(self.updated_ms),
            }),
            Change::Replace { seq, records } => {
                DaemonMessage::PanelResultReplace(PanelResultReplace {
                    space,
                    panel,
                    result_id: self.result_id,
                    seq: *seq,
                    records: array(records)?,
                    updated_ms: self.updated_ms,
                })
            }
        })
    }

    /// The bytes of its whole frame; `None` for one that may not be sent.
    pub fn frame_bytes(&self) -> Option<usize> {
        let bytes = self.message()?.encode().ok()?.len();
        (bytes <= UPDATE_FRAME_MAX_BYTES).then_some(bytes)
    }

    /// Both as one, if `next` continues this one.
    fn joined(&self, next: &Update) -> Option<Update> {
        let (
            Change::Points {
                from_seq, records, ..
            },
            Change::Points {
                from_seq: next_seq,
                records: more,
                kept,
            },
        ) = (&self.change, &next.change)
        else {
            return None;
        };
        if self.result_id != next.result_id || from_seq + records.len() as u64 != *next_seq {
            return None;
        }
        Some(Update {
            change: Change::Points {
                from_seq: *from_seq,
                records: records.iter().chain(more).cloned().collect(),
                kept: *kept,
            },
            ..next.clone()
        })
    }
}

/// Where the stream behind a chart or a table stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamReport {
    pub key: StreamKey,
    pub result_id: u64,
    pub live: bool,
    pub lines_dropped: u64,
    pub points_skipped: u64,
}

impl StreamReport {
    pub fn message(&self) -> DaemonMessage {
        DaemonMessage::PanelStreamState(PanelStreamState {
            space: self.key.space.0.clone(),
            panel: self.key.panel.as_str().to_owned(),
            result_id: self.result_id,
            live: self.live,
            lines_dropped: self.lines_dropped,
            points_skipped: self.points_skipped,
        })
    }
}

/// The same, as a pulled result carries it.
pub(super) fn result_stream(live: bool, skipped: u64, updated_ms: Option<u64>) -> ResultStream {
    ResultStream {
        live,
        points_skipped: skipped,
        updated_ms,
    }
}

/// The updates that wait for one connection, at most one a panel, longest waiting first.
#[derive(Debug, Default)]
pub struct PendingUpdates {
    waiting: Vec<(Arc<Update>, usize)>,
}

impl PendingUpdates {
    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    /// Adds an update. A newer one takes over its panel's place in the line: a table's in place
    /// of the older one, a chart's joined to it while the frame fits. Points that don't fit
    /// replace the older ones, so the client finds a gap and pulls the result.
    pub fn push(&mut self, update: &Arc<Update>) {
        let Some(bytes) = update.frame_bytes() else {
            return;
        };
        let place = self
            .waiting
            .iter_mut()
            .find(|(waiting, _)| waiting.key == update.key);
        let Some(place) = place else {
            self.waiting.push((Arc::clone(update), bytes));
            return;
        };
        let joined = place.0.joined(update).and_then(|joined| {
            let bytes = joined.frame_bytes()?;
            Some((Arc::new(joined), bytes))
        });
        *place = joined.unwrap_or_else(|| (Arc::clone(update), bytes));
    }

    pub fn retain(&mut self, keep: impl Fn(&Update) -> bool) {
        self.waiting.retain(|(update, _)| keep(update));
    }

    /// Throws away what waits for one panel.
    pub fn purge(&mut self, key: &StreamKey) {
        self.waiting.retain(|(update, _)| update.key != *key);
    }

    pub fn clear(&mut self) {
        self.waiting.clear();
    }

    /// The updates to send now and the bytes of their frames: the longest waiting one, and those
    /// after it while all fit in [`UPDATE_FRAME_MAX_BYTES`]. One that `sendable` refuses is thrown
    /// away.
    pub fn take(&mut self, sendable: impl Fn(&Update) -> bool) -> (Vec<DaemonMessage>, usize) {
        self.retain(sendable);
        let mut total = 0;
        let mut count = 0;
        for (_, bytes) in &self.waiting {
            if total + bytes > UPDATE_FRAME_MAX_BYTES {
                break;
            }
            total += bytes;
            count += 1;
        }
        let messages = self
            .waiting
            .drain(..count)
            .filter_map(|(update, _)| update.message())
            .collect();
        (messages, total)
    }
}
