//! Streaming loaders: which streams run, when their lines become records, and what a client
//! has been told (SPEC.md, Streaming loaders). The state machine is pure: it reads no clock
//! (every call is handed the monotonic `Millis`), starts no process and runs no loader. It
//! asks for those as [`StreamEffect`]s, and the server answers with `ended`, `lines_waiting`
//! and `mapped`. Nothing is persisted.
//!
//! A log's lines are appended. A chart's points and a table's rows come from the loader's `onLines`
//! alone, and [`super::stream_data`] keeps them.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use combine_protocol::ResultStream;
use serde_json::{json, Value};

use super::event_bus::TokenBucket;
use super::event_projection::log_text;
use super::records::{
    finish_lines_run, finish_update_run, format_rfc3339_ms, Descriptor, RecordTypeRegistry,
    RunReport, RESULT_MAX_BYTES,
};
use super::stream_data::{PointLimits, Points, Replaced};
use super::stream_updates::{result_stream, Change, StreamReport, Update};
use crate::model::{Millis, PanelId, SpaceId, TIME_LIMIT_DEFAULT_SECS};
use crate::ports::{
    read_cut, LineReading, LoaderEngineError, LoaderEvents, LoaderOutput, LoaderRequest, LoaderRun,
    McpAccess, StreamCommand, StreamEnd, StreamMode, StreamRequest, StreamSpec, LINES_PLACES,
    UPDATE_RECORDS_MAX,
};

const CUT: &str = "\u{2026}";

const RESULT_HEAD: &str = "{\"type\":\"combine/log@1\",\"records\":[";
const AS_OF_KEY: &str = "],\"as_of\":";
const ERRORS_KEY: &str = ",\"errors\":";

/// A stream's identity: the panel in its space.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamKey {
    pub space: SpaceId,
    pub panel: PanelId,
}

/// Every number the streams keep to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamLimits {
    /// Lines a stream may read per second (a token bucket's refill).
    pub lines_per_sec: u32,
    /// The bucket's burst.
    pub lines_burst: u32,
    /// Lines waiting for a batch; a line past it is dropped.
    pub inbox_lines: usize,
    /// Lines in one batch, and records in one append message.
    pub batch_lines: usize,
    /// How long the oldest waiting line waits for company before its batch is cut.
    pub batch_window_ms: u64,
    /// Records a stream's result keeps.
    pub retention_lines: usize,
    /// Bytes of result text a stream's result keeps.
    pub retention_bytes: usize,
    /// Streams that run at once on a host, counting restart backoff and the watch grace.
    pub streams_max: usize,
    /// The wait before the first restart; it doubles up to `restart_max_ms`.
    pub restart_first_ms: u64,
    pub restart_max_ms: u64,
    /// A run this long makes the next restart wait `restart_first_ms` again.
    pub restart_reset_ms: u64,
    /// How long a stream outlives the panel being watched.
    pub watch_grace_ms: u64,
    /// Records one connection queues for one log panel before it is told to re-pull.
    pub queue_records: usize,
    /// Lines a chart's or a table's stream may read per second, and the burst.
    pub data_lines_per_sec: u32,
    pub data_lines_burst: u32,
    /// Lines of such a stream that wait, and the bytes of their JSON text. The oldest are dropped
    /// for a line past either.
    pub data_inbox_lines: usize,
    pub data_inbox_bytes: usize,
    /// The least time between two batches of such a stream, and between two reports of where it
    /// stands.
    pub data_gap_ms: u64,
    /// Lines runs that have started and not answered, on the whole host.
    pub runs_max: usize,
    /// Bytes of chart and table updates one connection is sent per second.
    pub update_bytes_per_sec: u64,
}

impl StreamLimits {
    /// The numbers SPEC.md gives.
    pub fn production() -> StreamLimits {
        StreamLimits {
            lines_per_sec: 200,
            lines_burst: 400,
            inbox_lines: 400,
            batch_lines: 100,
            batch_window_ms: 100,
            retention_lines: 5_000,
            retention_bytes: RESULT_MAX_BYTES,
            streams_max: 16,
            restart_first_ms: 1_000,
            restart_max_ms: 60_000,
            restart_reset_ms: 60_000,
            watch_grace_ms: 10_000,
            queue_records: 400,
            data_lines_per_sec: 20,
            data_lines_burst: 40,
            data_inbox_lines: 40,
            data_inbox_bytes: 524_288,
            data_gap_ms: 500,
            runs_max: LINES_PLACES,
            update_bytes_per_sec: 524_288,
        }
    }
}

/// One line read from a stream's process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The wall clock when it was read, for the record's `at`.
    pub at_wall_ms: u64,
    /// The monotonic time when it was read, for the batch window and the rate.
    pub read_ms: Millis,
    /// A log's: already escaped and cut by [`line_text`]. A chart's or a table's: as read.
    pub text: String,
}

/// A line's text: lossy UTF-8 (U+FFFD for what isn't), control characters escaped and the
/// text cut to the log line bound. A line the runner cut (`cut`) ends with the cut mark, once.
pub fn line_text(bytes: &[u8], cut: bool) -> String {
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    if cut {
        text.push_str(CUT);
    }
    log_text(&text)
}

/// A stream's inbox: the lines its process read and no batch has taken. The reader thread
/// pushes and the loop takes, so it is shared.
#[derive(Debug)]
pub struct StreamInbox {
    state: Mutex<InboxState>,
    inbox_lines: usize,
    batch_lines: usize,
    /// Set for a chart or a table: the bytes that may wait. Such an inbox drops its oldest lines
    /// for a new one, where a log's drops the new one.
    data_bytes: Option<usize>,
}

/// Which lines a table's base has overtaken: those read before `as_of_ms` by the wall clock. The
/// base landed at `landed`, and no line read after that is overtaken, whatever the wall clock says.
#[derive(Debug, Clone, Copy)]
struct Stale {
    as_of_ms: u64,
    landed: Millis,
}

impl Stale {
    fn covers(self, line: &Line) -> bool {
        self.covers_at(Stamp::of(line))
    }

    fn covers_at(self, stamp: Stamp) -> bool {
        stamp.at_wall_ms < self.as_of_ms && stamp.read_ms <= self.landed
    }
}

/// When a line was read, by the wall clock and by the monotonic one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Stamp {
    at_wall_ms: u64,
    read_ms: Millis,
}

impl Stamp {
    fn of(line: &Line) -> Stamp {
        Stamp {
            at_wall_ms: line.at_wall_ms,
            read_ms: line.read_ms,
        }
    }
}

#[derive(Debug)]
struct InboxState {
    /// The process generation whose lines are kept; 0 is none.
    gen: u64,
    lines: VecDeque<Line>,
    /// The bytes of the lines' JSON text. Counted for a chart or a table only.
    bytes: usize,
    /// When the inbox last stopped being empty. A line dropped for a newer one doesn't move it.
    since: Option<Millis>,
    bucket: TokenBucket,
    dropped: u64,
    /// A table's only.
    stale: Option<Stale>,
}

impl StreamInbox {
    /// A log's inbox.
    pub fn new(limits: &StreamLimits) -> StreamInbox {
        StreamInbox::with(
            TokenBucket::full(limits.lines_per_sec, limits.lines_burst, Millis(0)),
            limits.inbox_lines,
            limits.batch_lines,
            None,
        )
    }

    /// A chart's or a table's inbox.
    pub fn for_data(limits: &StreamLimits) -> StreamInbox {
        StreamInbox::with(
            TokenBucket::full(
                limits.data_lines_per_sec,
                limits.data_lines_burst,
                Millis(0),
            ),
            limits.data_inbox_lines,
            limits.data_inbox_lines,
            Some(limits.data_inbox_bytes),
        )
    }

    fn with(
        bucket: TokenBucket,
        inbox_lines: usize,
        batch_lines: usize,
        data_bytes: Option<usize>,
    ) -> StreamInbox {
        StreamInbox {
            state: Mutex::new(InboxState {
                gen: 0,
                lines: VecDeque::new(),
                bytes: 0,
                since: None,
                bucket,
                dropped: 0,
                stale: None,
            }),
            inbox_lines,
            batch_lines,
            data_bytes,
        }
    }

    /// How the process's lines are read.
    pub fn reading(&self) -> LineReading {
        match self.data_bytes {
            Some(_) => LineReading::Data,
            None => LineReading::Log,
        }
    }

    fn lock(&self) -> MutexGuard<'_, InboxState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new process generation starts: only its lines are kept from now on. Lines already
    /// waiting stay. All it reads is newer than the base it started after.
    pub fn begin(&self, gen: u64) {
        let mut state = self.lock();
        state.gen = gen;
        state.stale = None;
    }

    /// Whether `gen` is the process generation the inbox keeps lines of: false once a stop
    /// cleared it or a newer process began.
    pub fn is_current(&self, gen: u64) -> bool {
        self.lock().gen == gen
    }

    /// Keeps the line if the rate bucket has a token and the inbox has room, else counts it
    /// dropped. A line of another generation is ignored. True when the loop should be woken:
    /// the inbox went from empty to non-empty, or reached a batch.
    pub fn push(&self, gen: u64, line: Line) -> bool {
        let mut state = self.lock();
        if state.gen != gen {
            return false;
        }
        if let Some(most) = self.data_bytes {
            // The base has overtaken it: out of date, not lost.
            if state.stale.is_some_and(|stale| stale.covers(&line)) {
                return false;
            }
            return self.push_data(&mut state, line, most);
        }
        if state.lines.len() >= self.inbox_lines || !state.bucket.take(line.read_ms) {
            state.dropped = state.dropped.saturating_add(1);
            return false;
        }
        state.lines.push_back(line);
        let waiting = state.lines.len();
        waiting == 1 || waiting == self.batch_lines
    }

    /// Keeps the line if the rate bucket has a token, dropping the oldest ones for its room. A
    /// line the bucket refuses never pushes another out.
    fn push_data(&self, state: &mut InboxState, line: Line, most: usize) -> bool {
        if !state.bucket.take(line.read_ms) {
            state.dropped = state.dropped.saturating_add(1);
            return false;
        }
        let bytes = line_bytes(&line);
        while state.lines.len() >= self.inbox_lines || state.bytes + bytes > most {
            let Some(oldest) = state.lines.pop_front() else {
                break;
            };
            state.bytes -= line_bytes(&oldest);
            state.dropped = state.dropped.saturating_add(1);
        }
        state.bytes += bytes;
        let first = state.since.is_none();
        state.since.get_or_insert(line.read_ms);
        state.lines.push_back(line);
        first
    }

    /// A line too long to be read whole: it counts as dropped.
    pub fn too_long(&self, gen: u64) {
        let mut state = self.lock();
        if state.gen == gen {
            state.dropped = state.dropped.saturating_add(1);
        }
    }

    /// Throws away the lines a newer base has overtaken, also those the reader has read and not
    /// yet pushed. They aren't counted: they are out of date, not lost.
    fn forget(&self, stale: Stale) {
        let mut state = self.lock();
        state.stale = Some(stale);
        state.lines.retain(|line| !stale.covers(line));
        state.bytes = state.lines.iter().map(line_bytes).sum();
        if state.lines.is_empty() {
            state.since = None;
        }
    }

    /// Up to `max` lines, oldest first, and how many lines were dropped since the last take.
    pub fn take(&self, max: usize) -> (Vec<Line>, u64) {
        let mut state = self.lock();
        let count = max.min(state.lines.len());
        let lines: Vec<Line> = state.lines.drain(..count).collect();
        if self.data_bytes.is_some() && count > 0 {
            state.bytes = state.lines.iter().map(line_bytes).sum();
            state.since = state.lines.front().map(|line| line.read_ms);
        }
        (lines, std::mem::take(&mut state.dropped))
    }

    /// How many lines wait, and when the oldest was read; for a chart or a table, since when any
    /// has waited.
    pub fn waiting(&self) -> (usize, Option<Millis>) {
        let state = self.lock();
        let since = match self.data_bytes {
            Some(_) => state.since,
            None => state.lines.front().map(|line| line.read_ms),
        };
        (state.lines.len(), since)
    }

    /// Discards every waiting line and ignores the stopped process's generation from now on.
    /// Gives how many lines were dropped since the last take.
    pub fn clear(&self) -> u64 {
        let mut state = self.lock();
        state.gen = 0;
        state.lines.clear();
        state.bytes = 0;
        state.since = None;
        std::mem::take(&mut state.dropped)
    }
}

/// What a lines run needs of the run that made the base result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunInputs {
    pub source: Arc<str>,
    pub params: Arc<str>,
    pub descriptor: Descriptor,
}

/// A stream's result as a client pulls it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamResult {
    pub text: String,
    pub appended: u64,
    pub lines_dropped: u64,
    /// Where the stream of a chart or a table stands; `None` for a log.
    pub stream: Option<ResultStream>,
}

/// Where a panel's stream stands, as `panel_status` shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamState {
    /// The daemon asked the runner to start the process, which hasn't spawned it yet: the folder
    /// check and the last approval check come first.
    Starting,
    /// The process was spawned and hasn't exited.
    Running,
    /// The process exited; the daemon reads what it already wrote, for up to 1 s, before it
    /// counts the end.
    Ending,
    /// The process ended; it starts again when its restart backoff is over.
    Restarting,
    /// Stopped; the fresh `load` it asked for isn't answered yet. It holds a place.
    ReloadPending,
    /// Stopped; its last reload failed, and it asks again when the backoff is over. It holds no
    /// place meanwhile.
    ReloadBackoff,
    /// Stopped, and could start again, but every place is held.
    WaitingForPlace,
    /// Stopped: its panel isn't watched, or its entry isn't approved as a stream entry.
    Stopped,
}

impl StreamState {
    /// The stable snake_case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            StreamState::Starting => "starting",
            StreamState::Running => "running",
            StreamState::Ending => "ending",
            StreamState::Restarting => "restarting",
            StreamState::ReloadPending => "reload_pending",
            StreamState::ReloadBackoff => "reload_backoff",
            StreamState::WaitingForPlace => "waiting_for_place",
            StreamState::Stopped => "stopped",
        }
    }
}

/// A panel's stream as `panel_status` shows it: daemon facts only, never a line or a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamStatus {
    pub state: StreamState,
    /// The stream entry's label.
    pub label: String,
    /// When the runner reported the process spawned, in Unix milliseconds, as stamped then;
    /// `None` unless it is `Running` or `Ending`.
    pub started_ms: Option<u64>,
    /// How long until the restart or the next reload is asked for, for `Restarting` and
    /// `ReloadBackoff`.
    pub retry_in_ms: Option<u64>,
    /// Records appended to the base result since it began; 0 while the stream holds no place.
    pub appended: u64,
    /// Lines that became no record since the base result began.
    pub lines_dropped: u64,
    /// Points of a chart left out since the base result began; 0 for a log and a table.
    pub points_skipped: u64,
}

/// Records appended to a base result, for every client watching the space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Append {
    pub key: StreamKey,
    pub result_id: u64,
    /// The appended count before these records.
    pub from_seq: u64,
    pub records: Vec<Arc<str>>,
    /// Lines dropped since the base result began, as of this append.
    pub lines_dropped: u64,
}

/// What the streams ask of the rest of the daemon.
pub trait StreamWorld {
    /// The panel is placed in a layout a client watches.
    fn watched(&self, key: &StreamKey) -> bool;
    /// The panel's last good result.
    fn last_good(&self, key: &StreamKey) -> Option<u64>;
    /// The settings approve this entry as it is now, in stream mode.
    fn approves(&self, spec: &StreamSpec) -> bool;
    /// The settings approve an entry with this spec's label in stream mode, under whatever
    /// definition hash: a fresh `load` would resolve it again. True whenever `approves` is.
    fn approves_label(&self, spec: &StreamSpec) -> bool;
}

/// What the server does for the streams.
#[derive(Debug)]
pub enum StreamEffect {
    /// Starts the process; `inbox.begin(gen)` first. `spec` is the entry the stream's run
    /// resolved, for the approval check just before the spawn.
    Start {
        key: StreamKey,
        gen: u64,
        spec: StreamSpec,
        command: StreamCommand,
        inbox: Arc<StreamInbox>,
    },
    /// Cancels the process of this generation.
    Stop { key: StreamKey, gen: u64 },
    /// Runs one lines run and answers with `mapped`.
    Map {
        key: StreamKey,
        batch: u64,
        request: LoaderRequest,
        lines_json: String,
    },
    /// Tells every client watching the space.
    Append(Arc<Append>),
    /// Tells every client watching the space of a chart's or a table's new records.
    Update(Arc<Update>),
    /// Tells every client watching the space where a chart's or a table's stream stands. One
    /// that isn't live has no more updates: what waits for the panel is thrown away.
    Report(StreamReport),
    /// Re-runs the panel's `load`, as a refresh does, and answers with `reload_asked` (the
    /// scheduler's generation for it) or `reload_refused`.
    Reload { key: StreamKey },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
    /// No process, and nothing waiting to start it but a reload.
    Down,
    /// The process was asked for at `since`. `started_ms` is the wall clock the runner's spawn
    /// was acknowledged at, once it is; `exited` is set when the runner saw the process exit
    /// and is reading what it left before it reports the end.
    Running {
        since: Millis,
        started_ms: Option<u64>,
        exited: bool,
    },
    /// The process exited; it starts again at `until`.
    Backoff { until: Millis },
}

/// Where a stopped stream's way back stands: the fresh `load` it asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reload {
    /// None asked for.
    Idle,
    /// Asked for and not yet answered; it holds one of the host's places. `generation` is the
    /// panel's scheduler generation the refresh was given, once the server has asked: a run of
    /// an older generation doesn't answer it.
    Pending { generation: Option<u64> },
    /// The last one failed or was refused; the next may be asked for at `until`. It holds no
    /// place meanwhile.
    Waiting { until: Millis },
}

/// A stream's result so far: the base's records and the appended ones, newest last.
#[derive(Debug)]
struct Ring {
    records: VecDeque<Arc<str>>,
    /// The bytes of every record's text.
    bytes: usize,
    as_of: Option<String>,
    errors: Option<String>,
    appended: u64,
}

impl Ring {
    /// Reads a base result once: an envelope or a bare array of records.
    fn parse(base: &str, limits: &StreamLimits) -> Ring {
        let mut ring = Ring {
            records: VecDeque::new(),
            bytes: 0,
            as_of: None,
            errors: None,
            appended: 0,
        };
        let records = match serde_json::from_str::<Value>(base) {
            Ok(Value::Array(records)) => records,
            Ok(Value::Object(mut envelope)) => {
                ring.as_of = envelope.remove("as_of").map(|v| v.to_string());
                ring.errors = envelope.remove("errors").map(|v| v.to_string());
                match envelope.remove("records") {
                    Some(Value::Array(records)) => records,
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        };
        for record in records {
            let text: Arc<str> = Arc::from(record.to_string());
            ring.bytes += text.len();
            ring.records.push_back(text);
        }
        ring.trim(limits);
        ring
    }

    /// The bytes of the result text.
    fn text_len(&self) -> usize {
        let mut len = RESULT_HEAD.len() + 2;
        len += self.bytes + self.records.len().saturating_sub(1);
        if let Some(as_of) = &self.as_of {
            len += AS_OF_KEY.len() + as_of.len() - 1;
        }
        if let Some(errors) = &self.errors {
            len += ERRORS_KEY.len() + errors.len();
        }
        len
    }

    fn trim(&mut self, limits: &StreamLimits) {
        while !self.records.is_empty()
            && (self.records.len() > limits.retention_lines
                || self.text_len() > limits.retention_bytes)
        {
            if let Some(oldest) = self.records.pop_front() {
                self.bytes -= oldest.len();
            }
        }
    }

    fn push(&mut self, record: Arc<str>, limits: &StreamLimits) {
        self.bytes += record.len();
        self.records.push_back(record);
        self.appended = self.appended.saturating_add(1);
        self.trim(limits);
    }

    fn text(&self) -> String {
        let mut text = String::with_capacity(self.text_len());
        text.push_str(RESULT_HEAD);
        for (index, record) in self.records.iter().enumerate() {
            if index > 0 {
                text.push(',');
            }
            text.push_str(record);
        }
        match &self.as_of {
            Some(as_of) => {
                text.push_str(AS_OF_KEY);
                text.push_str(as_of);
            }
            None => text.push(']'),
        }
        if let Some(errors) = &self.errors {
            text.push_str(ERRORS_KEY);
            text.push_str(errors);
        }
        text.push('}');
        text
    }
}

/// A lines run in flight: its id and how many lines it holds.
#[derive(Debug)]
struct InFlight {
    batch: u64,
    count: u64,
    /// The lines themselves, kept for a chart or a table: a new base maps them again.
    lines: Vec<Line>,
}

/// The records of a stream that holds a place.
#[derive(Debug)]
enum Held {
    Log(Ring),
    Points(Points),
    Replaced(Replaced),
}

impl Held {
    fn new(entry: &Entry, base: &str, limits: &StreamLimits) -> Held {
        let name = entry.inputs.descriptor.record_type.name();
        match entry.mode {
            StreamMode::Points => Held::Points(Points::new(
                name,
                base,
                PointLimits {
                    window_ms: entry.window_secs.map(|secs| i64::from(secs) * 1_000),
                    points: UPDATE_RECORDS_MAX,
                    bytes: RESULT_MAX_BYTES,
                },
            )),
            StreamMode::Replace => Held::Replaced(Replaced::new(name, base)),
            StreamMode::Log | StreamMode::Off => Held::Log(Ring::parse(base, limits)),
        }
    }

    fn text(&self) -> String {
        match self {
            Held::Log(ring) => ring.text(),
            Held::Points(points) => points.text(),
            Held::Replaced(replaced) => replaced.text(),
        }
    }

    fn appended(&self) -> u64 {
        match self {
            Held::Log(ring) => ring.appended,
            Held::Points(points) => points.taken(),
            Held::Replaced(replaced) => replaced.seq(),
        }
    }
}

#[derive(Debug)]
struct Entry {
    /// Which stream is older, for who gets a free place first.
    seq: u64,
    spec: StreamSpec,
    on_lines: bool,
    mode: StreamMode,
    window_secs: Option<u32>,
    inputs: RunInputs,
    base_id: u64,
    /// The base's records and what was added while the stream holds a place; `None` for a stream
    /// that is down.
    held: Option<Held>,
    inbox: Arc<StreamInbox>,
    /// The generation of the process that runs or ran last.
    gen: u64,
    run: Run,
    /// How long the next restart waits.
    delay_ms: u64,
    unwatched_since: Option<Millis>,
    reload: Reload,
    /// How long the next reload waits after one fails.
    reload_delay_ms: u64,
    in_flight: Option<InFlight>,
    lines_dropped: u64,
    /// The `lines_dropped` the last append carried.
    reported_dropped: u64,
    /// Since when a due batch has waited for the lane.
    lane_since: Option<Millis>,
    /// The batches a new base has to take over, oldest first: each is mapped again, alone and
    /// before anything else. At most two: a table's last applied one, and the one whose run the
    /// base overtook.
    replay: VecDeque<Vec<Line>>,
    /// The batch behind a table's records. A newer base may be as of a time before it was read.
    applied: Vec<Line>,
    /// When the last batch of a chart or a table was cut.
    last_cut: Option<Millis>,
    /// Points left out: older than the chart's newest, or in another unit.
    points_skipped: u64,
    /// When the newest line of the last accepted update was read. `None` while the base shows.
    newest: Option<Stamp>,
    /// What clients were last told of a chart's or a table's stream, and when.
    reported: Told,
}

impl Entry {
    fn is_data(&self) -> bool {
        matches!(self.mode, StreamMode::Points | StreamMode::Replace)
    }

    fn standing(&self) -> Standing {
        Standing {
            live: self.run != Run::Down,
            lines_dropped: self.lines_dropped,
            points_skipped: self.points_skipped,
        }
    }

    /// When the next batch of a chart or a table is due. `None` with nothing to map, or while its
    /// run is out or waits for the lane.
    fn data_due(&self, limits: &StreamLimits) -> Option<Millis> {
        if self.in_flight.is_some() {
            return None;
        }
        if !self.replay.is_empty() {
            return Some(Millis(0));
        }
        let window = self
            .inbox
            .waiting()
            .1?
            .saturating_add(Millis(limits.batch_window_ms));
        let gap = self
            .last_cut
            .map(|cut| cut.saturating_add(Millis(limits.data_gap_ms)));
        Some(gap.map_or(window, |gap| gap.max(window)))
    }
}

/// Where a chart's or a table's stream stands, as clients are told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Standing {
    live: bool,
    lines_dropped: u64,
    points_skipped: u64,
}

#[derive(Debug, Clone, Copy)]
struct Told {
    standing: Standing,
    /// `None` until the first report: a pulled result says it before that.
    at: Option<Millis>,
}

/// Every stream a host runs, from the run that asked for it to the stop that ends it.
#[derive(Debug)]
pub struct Streams {
    limits: StreamLimits,
    entries: BTreeMap<StreamKey, Entry>,
    effects: Vec<StreamEffect>,
    next_gen: u64,
    next_batch: u64,
    next_seq: u64,
    /// The lines runs that have started and not answered, also those of a stream that has since
    /// stopped, left or been replaced: each still takes its place on the lane.
    runs: BTreeMap<u64, StreamKey>,
}

impl Streams {
    pub fn new(limits: StreamLimits) -> Streams {
        Streams {
            limits,
            entries: BTreeMap::new(),
            effects: Vec::new(),
            next_gen: 1,
            next_batch: 1,
            next_seq: 0,
            runs: BTreeMap::new(),
        }
    }

    /// The panel's last good result became `base_id` from a run that asked for `request`
    /// (`None`: a run that asked for no stream). `as_of_ms` is what the result is as of.
    #[allow(clippy::too_many_arguments)]
    pub fn result_landed(
        &mut self,
        key: StreamKey,
        base_id: u64,
        base_text: Arc<str>,
        as_of_ms: u64,
        request: Option<StreamRequest>,
        inputs: RunInputs,
        now: Millis,
        world: &dyn StreamWorld,
    ) {
        let Some(request) = request else {
            self.forget(&key);
            return;
        };
        // The records of a table that are newer than this base, with when they were read.
        let mut newer = None;
        let mut entry = match self.entries.remove(&key) {
            Some(mut entry) if entry.spec == request.spec && entry.mode == request.mode => {
                // The run under way was for the old base: its answer is ignored, and a chart's or
                // a table's lines are mapped again.
                if let Some(flight) = entry.in_flight.take() {
                    entry.replay.push_front(flight.lines);
                }
                if entry.mode == StreamMode::Replace {
                    // What was read before `as_of` never takes the base's place; what was read
                    // from then on is newer than the base, applied or not.
                    let stale = Stale {
                        as_of_ms,
                        landed: now,
                    };
                    entry.replay.push_front(std::mem::take(&mut entry.applied));
                    for lines in &mut entry.replay {
                        lines.retain(|line| !stale.covers(line));
                    }
                    entry.inbox.forget(stale);
                    // The replay takes a moment, and a pull meanwhile must not show the table as
                    // it was before: the records stay until the replay has mapped them again.
                    // Under another descriptor they can't, and the base shows until then.
                    if let (Some(Held::Replaced(replaced)), Some(newest)) =
                        (entry.held.take(), entry.newest)
                    {
                        let same = entry.inputs.descriptor == inputs.descriptor;
                        if same && !stale.covers_at(newest) {
                            newer = Some((replaced.into_records(), newest));
                        }
                    }
                }
                entry.replay.retain(|lines| !lines.is_empty());
                entry.on_lines = request.on_lines;
                entry.window_secs = request.window_secs;
                entry.inputs = inputs;
                entry.base_id = base_id;
                entry.held = None;
                entry.lines_dropped = 0;
                entry.reported_dropped = 0;
                entry.points_skipped = 0;
                entry.newest = None;
                entry
            }
            old => {
                if let Some(old) = old {
                    self.release(&key, old);
                }
                let seq = self.next_seq;
                self.next_seq += 1;
                Entry {
                    seq,
                    spec: request.spec,
                    on_lines: request.on_lines,
                    mode: request.mode,
                    window_secs: request.window_secs,
                    inputs,
                    base_id,
                    held: None,
                    inbox: Arc::new(match request.mode {
                        StreamMode::Points | StreamMode::Replace => {
                            StreamInbox::for_data(&self.limits)
                        }
                        StreamMode::Log | StreamMode::Off => StreamInbox::new(&self.limits),
                    }),
                    gen: 0,
                    run: Run::Down,
                    delay_ms: self.limits.restart_first_ms,
                    unwatched_since: None,
                    reload: Reload::Idle,
                    reload_delay_ms: self.limits.restart_first_ms,
                    in_flight: None,
                    lines_dropped: 0,
                    reported_dropped: 0,
                    lane_since: None,
                    replay: VecDeque::new(),
                    applied: Vec::new(),
                    last_cut: None,
                    points_skipped: 0,
                    newest: None,
                    reported: Told {
                        standing: Standing {
                            live: true,
                            lines_dropped: 0,
                            points_skipped: 0,
                        },
                        at: None,
                    },
                }
            }
        };
        // A landed result answers the reload the stream asked for, whatever comes of it.
        entry.reload = Reload::Idle;
        if entry.run == Run::Down && world.watched(&key) {
            if world.approves(&entry.spec) {
                if self.holding() < self.limits.streams_max {
                    entry.reload_delay_ms = self.limits.restart_first_ms;
                    self.start(&key, &mut entry, now);
                }
            } else if world.approves_label(&entry.spec) {
                // The run resolved an entry the settings have since changed: asking again at
                // once could go on without end, so the next reload waits as after a failure.
                self.wait_for_reload(&mut entry, now);
            }
        }
        // Only a stream holding a place keeps the base's records, so a stream that waits holds
        // its base once, in the scheduler's last good result.
        if entry.run != Run::Down {
            let mut held = Held::new(&entry, &base_text, &self.limits);
            if let (Held::Replaced(replaced), Some((records, newest))) = (&mut held, newer) {
                replaced.replace(records);
                entry.newest = Some(newest);
            }
            entry.held = Some(held);
        }
        // A client pulls the new result, which says where the stream stands now.
        entry.reported = Told {
            standing: entry.standing(),
            at: None,
        };
        self.entries.insert(key, entry);
    }

    /// The scheduler took the reload `key` asked for: the run that answers it is of
    /// `generation` or newer.
    pub fn reload_asked(&mut self, key: &StreamKey, generation: u64) {
        if let Some(entry) = self.entries.get_mut(key) {
            if entry.run == Run::Down && entry.reload == (Reload::Pending { generation: None }) {
                entry.reload = Reload::Pending {
                    generation: Some(generation),
                };
            }
        }
    }

    /// The scheduler refused the reload `key` asked for: it asks again after the restart
    /// backoff, and gives its place back meanwhile.
    pub fn reload_refused(&mut self, key: &StreamKey, now: Millis) {
        self.fail_reload(key, now, |asked| asked.is_none());
    }

    /// The panel's newest run, of `generation`, ended with no new result. If it answers the
    /// reload `key` waits on (its generation is the reload's or newer), the reload failed: the
    /// stream asks again after the restart backoff, and gives its place back meanwhile. An older
    /// run, one started before the reload was asked for, changes nothing.
    pub fn reload_failed(&mut self, key: &StreamKey, generation: u64, now: Millis) {
        self.fail_reload(key, now, |asked| {
            asked.is_some_and(|asked| generation >= asked)
        });
    }

    fn fail_reload(&mut self, key: &StreamKey, now: Millis, answers: impl Fn(Option<u64>) -> bool) {
        let Some(mut entry) = self.entries.remove(key) else {
            return;
        };
        if let (Run::Down, Reload::Pending { generation }) = (entry.run, entry.reload) {
            if answers(generation) {
                self.wait_for_reload(&mut entry, now);
            }
        }
        self.entries.insert(key.clone(), entry);
    }

    /// The next reload waits the reload backoff, which doubles up to `restart_max_ms`.
    fn wait_for_reload(&self, entry: &mut Entry, now: Millis) {
        let delay = entry.reload_delay_ms.max(1);
        entry.reload = Reload::Waiting {
            until: now.saturating_add(Millis(delay)),
        };
        entry.reload_delay_ms = delay.saturating_mul(2).min(self.limits.restart_max_ms);
    }

    /// Checks every stream against the world: stops what lost its base, its approval or its
    /// watchers, restarts what waited out its backoff, cuts due batches and asks for a reload
    /// of each stopped stream that can start again.
    pub fn sync(&mut self, now: Millis, world: &dyn StreamWorld) {
        self.step(now, world);
    }

    /// Lines wait in the inbox of the process of generation `gen`.
    pub fn lines_waiting(&mut self, key: &StreamKey, gen: u64, now: Millis) {
        if self.entries.get(key).is_some_and(|entry| entry.gen == gen) {
            self.pump(key, now);
        }
    }

    /// The process of generation `gen` ended.
    pub fn ended(
        &mut self,
        key: &StreamKey,
        gen: u64,
        end: StreamEnd,
        now: Millis,
        world: &dyn StreamWorld,
    ) {
        let limits = &self.limits;
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        let Run::Running { since, .. } = entry.run else {
            return;
        };
        if entry.gen != gen {
            return;
        }
        if end == StreamEnd::Stopped {
            self.discard(key, now);
            self.step(now, world);
            return;
        }
        if now.0.saturating_sub(since.0) >= limits.restart_reset_ms {
            entry.delay_ms = limits.restart_first_ms;
        }
        entry.run = Run::Backoff {
            until: now.saturating_add(Millis(entry.delay_ms)),
        };
        entry.delay_ms = entry.delay_ms.saturating_mul(2).min(limits.restart_max_ms);
        self.pump(key, now);
    }

    /// The lines run of `batch` answered.
    pub fn mapped(
        &mut self,
        key: &StreamKey,
        batch: u64,
        run: Result<LoaderRun, LoaderEngineError>,
        now: Millis,
    ) {
        let answered = self.runs.remove(&batch).is_some();
        if let Some(entry) = self.entries.get_mut(key) {
            if let Some(flight) = entry.in_flight.take_if(|flight| flight.batch == batch) {
                let run = run.ok();
                if entry.is_data() {
                    apply(key, entry, run.as_ref(), flight, &mut self.effects);
                } else {
                    let records =
                        run.and_then(|run| mapped_records(&entry.inputs.descriptor, &run));
                    if records.is_none() {
                        entry.lines_dropped = entry.lines_dropped.saturating_add(flight.count);
                    }
                    let records = records.unwrap_or_default();
                    emit(key, entry, records, &self.limits, &mut self.effects);
                }
            }
        }
        if !answered {
            return;
        }
        // A place on the lane is free: the batch that has waited longest goes first.
        let mut waiting: Vec<(Millis, u64, StreamKey)> = self
            .entries
            .iter()
            .filter_map(|(key, entry)| Some((entry.lane_since?, entry.seq, key.clone())))
            .collect();
        waiting.sort();
        for (_, _, key) in &waiting {
            self.pump(key, now);
        }
        self.pump(key, now);
    }

    /// The time has come that [`Streams::next_deadline`] named, or any other: does what is due.
    pub fn tick(&mut self, now: Millis, world: &dyn StreamWorld) {
        self.step(now, world);
    }

    /// When [`Streams::tick`] next has something to do.
    pub fn next_deadline(&self) -> Option<Millis> {
        let limits = &self.limits;
        self.entries
            .values()
            .flat_map(|entry| {
                let backoff = match (entry.run, entry.reload) {
                    (Run::Backoff { until }, _) => Some(until),
                    (Run::Down, Reload::Waiting { until }) => Some(until),
                    _ => None,
                };
                let grace = match (entry.run, entry.unwatched_since) {
                    (Run::Down, _) | (_, None) => None,
                    (_, Some(since)) => Some(since.saturating_add(Millis(limits.watch_grace_ms))),
                };
                // A batch that waits for the lane goes when a run answers.
                let window = if entry.held.is_none() || entry.lane_since.is_some() {
                    None
                } else if entry.is_data() {
                    entry.data_due(limits)
                } else if !(entry.on_lines && entry.in_flight.is_some()) {
                    entry
                        .inbox
                        .waiting()
                        .1
                        .map(|oldest| oldest.saturating_add(Millis(limits.batch_window_ms)))
                } else {
                    None
                };
                [backoff, grace, window]
            })
            .flatten()
            .min()
    }

    /// What the server has to do, oldest first.
    pub fn take_effects(&mut self) -> Vec<StreamEffect> {
        std::mem::take(&mut self.effects)
    }

    /// The result of `key`'s stream if it extends `result_id`.
    pub fn result(&self, key: &StreamKey, result_id: u64) -> Option<StreamResult> {
        let entry = self.entries.get(key).filter(|e| e.base_id == result_id)?;
        let held = entry.held.as_ref()?;
        Some(StreamResult {
            text: held.text(),
            appended: held.appended(),
            lines_dropped: entry.lines_dropped,
            stream: entry.is_data().then(|| {
                result_stream(
                    entry.run != Run::Down,
                    entry.points_skipped,
                    entry.newest.map(|newest| newest.at_wall_ms),
                )
            }),
        })
    }

    /// The same, and for a chart or a table whose stream holds no place, `base` with the word
    /// that it isn't live. A stream whose entry `approved` refuses gives none of its records: its
    /// stop may still be on the way.
    pub fn result_or_base(
        &self,
        key: &StreamKey,
        result_id: u64,
        base: &str,
        approved: impl Fn(&StreamSpec) -> bool,
    ) -> Option<StreamResult> {
        let held = self
            .live(key, result_id)
            .filter(|spec| approved(spec))
            .and_then(|_| self.result(key, result_id));
        held.or_else(|| {
            let entry = self
                .entries
                .get(key)
                .filter(|entry| entry.base_id == result_id && entry.is_data())?;
            Some(StreamResult {
                text: base.to_owned(),
                appended: 0,
                lines_dropped: entry.lines_dropped,
                stream: Some(result_stream(false, entry.points_skipped, None)),
            })
        })
    }

    /// The entry of `key`'s stream while it extends `result_id` and holds a place: only then may
    /// an update of it be sent.
    pub fn live(&self, key: &StreamKey, result_id: u64) -> Option<&StreamSpec> {
        self.entries
            .get(key)
            .filter(|entry| entry.base_id == result_id && entry.run != Run::Down)
            .map(|entry| &entry.spec)
    }

    /// The runner spawned the process of generation `gen`, at `at_wall_ms` by the wall clock.
    /// The first acknowledgement of a generation is kept; nothing reads the clock again.
    pub fn spawned(&mut self, key: &StreamKey, gen: u64, at_wall_ms: u64) {
        if let Some(entry) = self.entries.get_mut(key).filter(|entry| entry.gen == gen) {
            if let Run::Running {
                started_ms: started @ None,
                ..
            } = &mut entry.run
            {
                *started = Some(at_wall_ms);
            }
        }
    }

    /// The process of generation `gen` exited; its end comes once the runner has read what it
    /// left.
    pub fn exited(&mut self, key: &StreamKey, gen: u64) {
        if let Some(entry) = self.entries.get_mut(key).filter(|entry| entry.gen == gen) {
            if let Run::Running { exited, .. } = &mut entry.run {
                *exited = true;
            }
        }
    }

    /// Where `key`'s stream stands at `now` (monotonic): `None` when the panel's last good
    /// result asked for no stream. Reads only.
    pub fn status(
        &self,
        key: &StreamKey,
        now: Millis,
        world: &dyn StreamWorld,
    ) -> Option<StreamStatus> {
        let entry = self
            .entries
            .get(key)
            .filter(|entry| world.last_good(key) == Some(entry.base_id))?;
        let left = |until: Millis| Some(until.0.saturating_sub(now.0));
        let (state, started_ms, retry_in_ms) = match (entry.run, entry.reload) {
            (
                Run::Running {
                    started_ms: None, ..
                },
                _,
            ) => (StreamState::Starting, None, None),
            (
                Run::Running {
                    started_ms: Some(started),
                    exited,
                    ..
                },
                _,
            ) => {
                let state = if exited {
                    StreamState::Ending
                } else {
                    StreamState::Running
                };
                (state, Some(started), None)
            }
            (Run::Backoff { until }, _) => (StreamState::Restarting, None, left(until)),
            (Run::Down, Reload::Pending { .. }) => (StreamState::ReloadPending, None, None),
            (Run::Down, Reload::Waiting { until }) => {
                (StreamState::ReloadBackoff, None, left(until))
            }
            (Run::Down, Reload::Idle) => {
                if world.watched(key) && world.approves_label(&entry.spec) {
                    (StreamState::WaitingForPlace, None, None)
                } else {
                    (StreamState::Stopped, None, None)
                }
            }
        };
        Some(StreamStatus {
            state,
            label: entry.spec.label.clone(),
            started_ms,
            retry_in_ms,
            appended: entry.held.as_ref().map_or(0, Held::appended),
            lines_dropped: entry.lines_dropped,
            points_skipped: entry.points_skipped,
        })
    }

    /// How many streams are kept, running or not.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// No stream is kept.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Stops every stream and forgets them all.
    pub fn stop_all(&mut self) {
        for (key, entry) in std::mem::take(&mut self.entries) {
            self.release(&key, entry);
        }
    }

    /// How many streams hold one of the host's places: those with a process, running or waiting
    /// out its restart, and those whose reload is asked for and not yet answered.
    fn holding(&self) -> usize {
        self.entries
            .values()
            .filter(|entry| {
                entry.run != Run::Down || matches!(entry.reload, Reload::Pending { .. })
            })
            .count()
    }

    /// Stops a stream that leaves: its process, its inbox.
    fn release(&mut self, key: &StreamKey, entry: Entry) {
        if matches!(entry.run, Run::Running { .. }) {
            self.effects.push(StreamEffect::Stop {
                key: key.clone(),
                gen: entry.gen,
            });
        }
        entry.inbox.clear();
        self.unsent(key);
    }

    /// Takes back a lines run that was asked for and not yet started, as of a stream that stops.
    fn unsent(&mut self, key: &StreamKey) {
        let runs = &mut self.runs;
        self.effects.retain(|effect| match effect {
            StreamEffect::Map { key: of, batch, .. } if of == key => {
                runs.remove(batch);
                false
            }
            _ => true,
        });
    }

    fn forget(&mut self, key: &StreamKey) {
        if let Some(entry) = self.entries.remove(key) {
            self.release(key, entry);
        }
    }

    /// Stops the process and discards the appends and the inbox; the stream stays, down.
    fn discard(&mut self, key: &StreamKey, now: Millis) {
        self.unsent(key);
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        if matches!(entry.run, Run::Running { .. }) {
            self.effects.push(StreamEffect::Stop {
                key: key.clone(),
                gen: entry.gen,
            });
        }
        let dropped = entry.inbox.clear();
        entry.lines_dropped = entry.lines_dropped.saturating_add(dropped);
        entry.run = Run::Down;
        entry.held = None;
        entry.in_flight = None;
        entry.lane_since = None;
        entry.replay.clear();
        entry.applied.clear();
        entry.last_cut = None;
        entry.newest = None;
        if entry.is_data() {
            // The counts stay: they never start again under one result.
            tell(key, entry, now, 0, &mut self.effects);
        } else {
            entry.lines_dropped = 0;
        }
        entry.reported_dropped = 0;
        entry.unwatched_since = None;
        entry.reload = Reload::Idle;
        entry.reload_delay_ms = self.limits.restart_first_ms;
    }

    /// Starts the process of `entry`, which is out of the map or a map entry's twin. The watch
    /// grace is the stream's, not the process's: a restart while unwatched keeps its deadline.
    fn start(&mut self, key: &StreamKey, entry: &mut Entry, now: Millis) {
        let gen = self.next_gen;
        self.next_gen += 1;
        entry.gen = gen;
        entry.run = Run::Running {
            since: now,
            started_ms: None,
            exited: false,
        };
        self.effects.push(StreamEffect::Start {
            key: key.clone(),
            gen,
            spec: entry.spec.clone(),
            command: StreamCommand {
                program: entry.spec.program.clone(),
                args: entry.spec.args.clone(),
                env: entry.spec.env.clone(),
                cwd: key.space.0.clone(),
                reading: entry.inbox.reading(),
            },
            inbox: Arc::clone(&entry.inbox),
        });
    }

    fn step(&mut self, now: Millis, world: &dyn StreamWorld) {
        let mut order: Vec<(u64, StreamKey)> = self
            .entries
            .iter()
            .map(|(key, entry)| (entry.seq, key.clone()))
            .collect();
        order.sort();
        for (_, key) in &order {
            self.check(key, now, world);
        }
        // A pending reload already holds its place, so the free places go, oldest first, to the
        // stopped streams that can start and have no reload asked for or waiting.
        let mut free = self.limits.streams_max.saturating_sub(self.holding());
        let first_ms = self.limits.restart_first_ms;
        for (_, key) in &order {
            let Some(entry) = self.entries.get_mut(key) else {
                continue;
            };
            if entry.run != Run::Down {
                continue;
            }
            // Approved under another hash counts: the entry was edited and approved again, and a
            // fresh `load` resolves it anew.
            let startable = world.watched(key) && world.approves_label(&entry.spec);
            if !startable {
                entry.reload = Reload::Idle;
                entry.reload_delay_ms = first_ms;
                continue;
            }
            let due = match entry.reload {
                Reload::Idle => true,
                Reload::Pending { .. } => false,
                Reload::Waiting { until } => now >= until,
            };
            if !due {
                continue;
            }
            if free > 0 {
                free -= 1;
                entry.reload = Reload::Pending { generation: None };
                self.effects.push(StreamEffect::Reload { key: key.clone() });
            } else {
                // Its wait is over: it waits for a place like any other.
                entry.reload = Reload::Idle;
            }
        }
    }

    /// One stream against the world.
    fn check(&mut self, key: &StreamKey, now: Millis, world: &dyn StreamWorld) {
        let Some(entry) = self.entries.get(key) else {
            return;
        };
        if world.last_good(key) != Some(entry.base_id) {
            self.forget(key);
            return;
        }
        if entry.run != Run::Down {
            let watched = world.watched(key);
            let grace = Millis(self.limits.watch_grace_ms);
            let unwatched_since = if watched {
                None
            } else {
                Some(entry.unwatched_since.unwrap_or(now))
            };
            let expired = unwatched_since.is_some_and(|since| now >= since.saturating_add(grace));
            if !world.approves(&entry.spec) || expired {
                self.discard(key, now);
                return;
            }
            if let Some(entry) = self.entries.get_mut(key) {
                entry.unwatched_since = unwatched_since;
            }
        }
        let restart = match self.entries.get(key).map(|entry| entry.run) {
            Some(Run::Backoff { until }) => now >= until,
            _ => false,
        };
        if restart {
            if let Some(mut entry) = self.entries.remove(key) {
                self.start(key, &mut entry, now);
                self.entries.insert(key.clone(), entry);
            }
        }
        self.pump(key, now);
    }

    /// Cuts every batch of `key`'s inbox that is due at `now`: the oldest line has waited its
    /// window, or a whole batch waits. A stream that maps lines itself has one batch in
    /// flight, and cuts the next when its answer lands. A batch also waits
    /// for a place on the lane. With no line waiting, or a map in flight, it announces the lines
    /// dropped since the last append.
    fn pump(&mut self, key: &StreamKey, now: Millis) {
        // One run a panel, also when the one under way is an old base's.
        let lane_free = self.runs.len() < self.limits.runs_max
            && !self.runs.values().any(|running| running == key);
        let limits = &self.limits;
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        if entry.held.is_none() {
            return;
        }
        let lane_since = entry.lane_since.take();
        if entry.is_data() {
            let (_, dropped) = entry.inbox.take(0);
            entry.lines_dropped = entry.lines_dropped.saturating_add(dropped);
            tell(key, entry, now, limits.data_gap_ms, &mut self.effects);
            if entry.data_due(limits).is_none_or(|due| now < due) {
                return;
            }
            if !lane_free {
                entry.lane_since = lane_since.or(Some(now));
                return;
            }
            let lines = entry.replay.pop_front().unwrap_or_else(|| {
                // Its drops were taken above, or are taken next time.
                let (lines, dropped) = entry.inbox.take(usize::MAX);
                entry.lines_dropped = entry.lines_dropped.saturating_add(dropped);
                lines
            });
            entry.last_cut = Some(now);
            self.map(key, lines);
            return;
        }
        loop {
            let (waiting, oldest) = entry.inbox.waiting();
            // With no line waiting, or a batch's map in flight however long it takes, no batch
            // carries lines dropped meanwhile soon: they go out now, in an append with no records,
            // on whatever pass finds them (at the latest the housekeeping tick). It appends
            // nothing, so the map's append still continues at the same `from_seq`.
            let blocked = entry.on_lines && entry.in_flight.is_some();
            let due = |oldest: Millis| {
                waiting >= limits.batch_lines
                    || now >= oldest.saturating_add(Millis(limits.batch_window_ms))
            };
            if entry.on_lines && !lane_free && !blocked && oldest.is_some_and(due) {
                entry.lane_since = lane_since.or(Some(now));
            }
            let oldest = match oldest {
                Some(oldest) if !blocked && entry.lane_since.is_none() => oldest,
                _ => {
                    let (_, dropped) = entry.inbox.take(0);
                    entry.lines_dropped = entry.lines_dropped.saturating_add(dropped);
                    emit(key, entry, Vec::new(), limits, &mut self.effects);
                    return;
                }
            };
            if !due(oldest) {
                return;
            }
            let (lines, dropped) = entry.inbox.take(limits.batch_lines);
            entry.lines_dropped = entry.lines_dropped.saturating_add(dropped);
            if lines.is_empty() {
                return;
            }
            if entry.on_lines {
                self.map(key, lines);
                return;
            }
            let records = lines
                .iter()
                .map(|line| Arc::from(line_json(line).to_string()))
                .collect();
            emit(key, entry, records, limits, &mut self.effects);
        }
    }

    /// Starts the lines run of a batch.
    fn map(&mut self, key: &StreamKey, lines: Vec<Line>) {
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        let batch = self.next_batch;
        self.next_batch += 1;
        self.runs.insert(batch, key.clone());
        entry.lane_since = None;
        self.effects.push(StreamEffect::Map {
            key: key.clone(),
            batch,
            request: LoaderRequest {
                checkout: None,
                page: None,
                source: entry.inputs.source.to_string(),
                params: entry.inputs.params.to_string(),
                selection: None,
                allowed_cli: Some(Vec::new()),
                mcp_access: McpAccess::Denied,
                events: LoaderEvents::default(),
                stream_mode: StreamMode::Off,
                time_limit_secs: TIME_LIMIT_DEFAULT_SECS,
                record_schema: None,
            },
            lines_json: Value::Array(lines.iter().map(line_json).collect()).to_string(),
        });
        entry.in_flight = Some(InFlight {
            batch,
            count: lines.len() as u64,
            lines: if entry.is_data() { lines } else { Vec::new() },
        });
    }
}

/// Tells clients where a chart's or a table's stream stands, if that changed and the last word is
/// at least `gap_ms` old. What waits is told on a later pass, at the latest the housekeeping one.
fn tell(
    key: &StreamKey,
    entry: &mut Entry,
    now: Millis,
    gap_ms: u64,
    effects: &mut Vec<StreamEffect>,
) {
    let standing = entry.standing();
    let early = |at: Millis| now < at.saturating_add(Millis(gap_ms));
    if standing == entry.reported.standing || entry.reported.at.is_some_and(early) {
        return;
    }
    entry.reported = Told {
        standing,
        at: Some(now),
    };
    effects.push(StreamEffect::Report(StreamReport {
        key: key.clone(),
        result_id: entry.base_id,
        live: standing.live,
        lines_dropped: standing.lines_dropped,
        points_skipped: standing.points_skipped,
    }));
}

/// Puts what a lines run of a chart or a table returned into its records and announces it. The
/// update is encoded before anything changes: one that can't be sent, and a run that failed or
/// returned something else, only counts its lines as dropped.
fn apply(
    key: &StreamKey,
    entry: &mut Entry,
    run: Option<&LoaderRun>,
    flight: InFlight,
    effects: &mut Vec<StreamEffect>,
) {
    if matches!(run, Some(run) if run.output == LoaderOutput::NoValue) {
        return;
    }
    let records = run.and_then(|run| update_records(&entry.inputs.descriptor, run));
    let newest = flight.lines.iter().map(Stamp::of).max();
    let update = |change| {
        let update = Update {
            key: key.clone(),
            result_id: entry.base_id,
            change,
            updated_ms: newest.map(|newest| newest.at_wall_ms).unwrap_or_default(),
            lines_dropped: entry.lines_dropped,
        };
        update.frame_bytes().is_some().then_some(update)
    };
    let next = records.and_then(|records| match entry.held.as_ref()? {
        Held::Points(points) => {
            let mut points = points.clone();
            let admitted = points.admit(&records);
            let skipped = admitted.skipped();
            if admitted.is_empty() {
                return Some((None, skipped));
            }
            let records = admitted.records().cloned().collect();
            let committed = points.commit(admitted);
            let update = update(Change::Points {
                from_seq: committed.from_seq,
                records,
                kept: committed.kept,
            })?;
            Some((Some((Held::Points(points), update)), skipped))
        }
        Held::Replaced(replaced) => {
            let mut replaced = replaced.clone();
            let records: Vec<Arc<str>> = records.iter().map(|r| Arc::from(r.to_string())).collect();
            let seq = replaced.replace(records.clone());
            let update = update(Change::Replace { seq, records })?;
            Some((Some((Held::Replaced(replaced), update)), 0))
        }
        Held::Log(_) => None,
    });
    let Some((next, skipped)) = next else {
        entry.lines_dropped = entry.lines_dropped.saturating_add(flight.count);
        return;
    };
    entry.points_skipped = entry.points_skipped.saturating_add(skipped);
    if let Some((held, update)) = next {
        entry.held = Some(held);
        entry.newest = newest;
        if entry.mode == StreamMode::Replace {
            entry.applied = flight.lines;
        }
        effects.push(StreamEffect::Update(Arc::new(update)));
    }
}

/// The records a lines run of a chart or a table returned, if they pass [`finish_update_run`].
fn update_records(descriptor: &Descriptor, run: &LoaderRun) -> Option<Vec<Value>> {
    let registry = RecordTypeRegistry::shipped().ok()?;
    match finish_update_run(registry, descriptor, run) {
        RunReport::Valid(valid) => Some(valid.records),
        RunReport::Failed(_) => None,
    }
}

/// The bytes a line takes in the JSON text of its batch.
fn line_bytes(line: &Line) -> usize {
    line_json(line).to_string().len() + 1
}

fn line_json(line: &Line) -> Value {
    json!({"at": format_rfc3339_ms(line.at_wall_ms), "text": line.text})
}

/// Adds `records` to the ring and announces them, or announces only a grown drop count. Nothing
/// is announced when neither happened.
fn emit(
    key: &StreamKey,
    entry: &mut Entry,
    records: Vec<Arc<str>>,
    limits: &StreamLimits,
    effects: &mut Vec<StreamEffect>,
) {
    let Some(Held::Log(ring)) = entry.held.as_mut() else {
        return;
    };
    if records.is_empty() && entry.lines_dropped == entry.reported_dropped {
        return;
    }
    let from_seq = ring.appended;
    for record in &records {
        ring.push(Arc::clone(record), limits);
    }
    entry.reported_dropped = entry.lines_dropped;
    effects.push(StreamEffect::Append(Arc::new(Append {
        key: key.clone(),
        result_id: entry.base_id,
        from_seq,
        records,
        lines_dropped: entry.lines_dropped,
    })));
}

/// The records a lines run returned, if they pass [`finish_lines_run`]: none for no value, and
/// `None` for a run that failed, returned something else or returned too many.
fn mapped_records(descriptor: &Descriptor, run: &LoaderRun) -> Option<Vec<Arc<str>>> {
    let registry = RecordTypeRegistry::shipped().ok()?;
    match finish_lines_run(registry, descriptor, run) {
        RunReport::Valid(valid) => Some(
            valid
                .records
                .iter()
                .map(|record| Arc::from(record.to_string()))
                .collect(),
        ),
        RunReport::Failed(_) => None,
    }
}

/// The `lines` an `onLines` run of `run_loader` is given for sample `texts`: each text made a
/// line as a stream makes one, the runner's cut on read ([`read_cut`]) then [`line_text`], read
/// at `at_wall_ms`.
pub fn sample_lines_json(texts: &[String], at_wall_ms: u64) -> String {
    let lines: Vec<Value> = texts
        .iter()
        .map(|text| {
            let (kept, cut) = read_cut(text.as_bytes());
            line_json(&Line {
                at_wall_ms,
                read_ms: Millis(0),
                text: line_text(kept, cut),
            })
        })
        .collect();
    Value::Array(lines).to_string()
}

/// The same for a chart's or a table's `onLines`: each text as it is.
pub fn sample_data_lines_json(texts: &[String], at_wall_ms: u64) -> String {
    let lines: Vec<Value> = texts
        .iter()
        .map(|text| {
            line_json(&Line {
                at_wall_ms,
                read_ms: Millis(0),
                text: text.clone(),
            })
        })
        .collect();
    Value::Array(lines).to_string()
}

/// One message of a connection's append queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppendMessage {
    pub result_id: u64,
    pub from_seq: u64,
    pub records: Vec<Arc<str>>,
    pub lines_dropped: u64,
}

/// One connection's append queue for one panel: the contiguous appends of its current result
/// that wait for the next flush. A batch that doesn't fit replaces the queue, and the client
/// sees a gap and pulls the result again.
#[derive(Debug, Default)]
pub struct PendingAppends {
    messages: VecDeque<AppendMessage>,
    records: usize,
}

impl PendingAppends {
    pub fn push(&mut self, append: &Append, limits: &StreamLimits) {
        let count = append.records.len();
        let joins = self.messages.back().is_some_and(|last| {
            last.result_id == append.result_id
                && last.from_seq + last.records.len() as u64 == append.from_seq
                && self.records + count <= limits.queue_records
        });
        if !joins {
            self.messages.clear();
            self.records = 0;
        }
        match self.messages.back_mut() {
            Some(last) if last.records.len() + count <= limits.batch_lines => {
                last.records.extend(append.records.iter().cloned());
                last.lines_dropped = append.lines_dropped;
            }
            _ => self.messages.push_back(AppendMessage {
                result_id: append.result_id,
                from_seq: append.from_seq,
                records: append.records.clone(),
                lines_dropped: append.lines_dropped,
            }),
        }
        self.records += count;
        if let Some(last) = self.messages.back_mut() {
            last.lines_dropped = append.lines_dropped;
        }
    }

    /// Every queued message in order; the queue is empty after.
    pub fn drain(&mut self) -> Vec<AppendMessage> {
        self.records = 0;
        self.messages.drain(..).collect()
    }
}
