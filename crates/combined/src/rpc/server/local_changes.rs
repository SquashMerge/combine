//! Local changes panels: the checks of the watched ones, the reads the scheduler asks for, and
//! the newest read of each, kept for its later pages. Git runs off the server loop.

use std::collections::BTreeMap;
use std::sync::Arc;

use tokio::sync::mpsc;
use tokio::time::Instant;

use super::Server;
use crate::core::{
    ChangeChecks, ChangesKey, ChangesOrder, ChangesSummary, CheckOrder, RecordTypeRegistry,
    RunTicket, ValidatedScheduledCompletion,
};
use crate::model::{BaseName, Changes, ChangesError, Fingerprint, Millis, PanelId, SpaceId};
use crate::ports::{Cancel, LoaderOutput, LoaderRun, LocalChanges, Trace};

const RECORD_TYPE: &str = "combine/diff@1";
const KEPT_PANEL_BYTES: usize = 12 * 1024 * 1024;
const KEPT_HOST_BYTES: usize = 48 * 1024 * 1024;
const PAGE_RECORDS: usize = 1_000;
/// Under the result cap, with room for the envelope around the records.
const PAGE_BYTES: usize = 983_040 - 256;
const GONE: &str = "The files have changed; refresh to load the first page.";

/// What a task off the loop reports back.
pub(super) enum LocalDone {
    Checked {
        order: CheckOrder,
        result: Result<Fingerprint, ChangesError>,
    },
    Read {
        order: Box<ChangesOrder>,
        result: Result<Changes, ChangesError>,
    },
    /// A later page, answered from the kept read.
    Page { order: Box<ChangesOrder> },
}

struct Check {
    key: ChangesKey,
    cancel: Cancel,
    started: Millis,
}

struct Reading {
    key: ChangesKey,
    cancel: Cancel,
    started: Millis,
    /// Whether a client has watched the panel during the read. Its leaving withdraws it; a
    /// read an agent asked for with no client there goes on.
    watched: bool,
}

/// One read's records as they are sent, and what its pages say beside them.
struct Kept {
    number: u64,
    records: Vec<String>,
    truncated: bool,
    bytes: usize,
    summary: ChangesSummary,
    base: Option<BaseName>,
    fingerprint: Fingerprint,
}

impl Kept {
    fn new(number: u64, base: Option<BaseName>, changes: Changes) -> Kept {
        let mut truncated = changes.truncated;
        let mut bytes = 0;
        let mut records = Vec::with_capacity(changes.files.len());
        for file in &changes.files {
            let Ok(record) = serde_json::to_string(file) else {
                truncated = true;
                continue;
            };
            if bytes + record.len() > KEPT_PANEL_BYTES {
                truncated = true;
                break;
            }
            bytes += record.len();
            records.push(record);
        }
        Kept {
            number,
            records,
            truncated,
            bytes,
            summary: ChangesSummary {
                head: changes.head,
                new_files_left_out: changes.omitted_new,
            },
            base,
            fingerprint: changes.fingerprint,
        }
    }

    /// The result envelope of the page that begins at record `start`.
    fn page(&self, start: usize) -> String {
        let mut end = start;
        let mut bytes = 0;
        while let Some(record) = self.records.get(end) {
            // The first record of a page always fits: a file's patch is far under the cap.
            if end > start && (end - start == PAGE_RECORDS || bytes + record.len() > PAGE_BYTES) {
                break;
            }
            bytes += record.len() + 1;
            end += 1;
        }
        let next = match self.records.len() > end {
            true => format!("\"s{}.{end}\"", self.number),
            false => "null".to_owned(),
        };
        format!(
            "{{\"type\":\"{RECORD_TYPE}\",\"records\":[{}],\"page\":{{\"next_cursor\":{next},\"truncated\":{}}}}}",
            self.records.get(start..end).unwrap_or_default().join(","),
            self.truncated,
        )
    }

    /// The record a cursor of this read begins at.
    fn start_of(&self, cursor: &str) -> Option<usize> {
        let (number, start) = cursor.strip_prefix('s')?.split_once('.')?;
        (number.parse() == Ok(self.number))
            .then(|| start.parse().ok())
            .flatten()
    }
}

/// The server's state for local changes panels.
pub(super) struct LocalLane {
    port: Arc<dyn LocalChanges>,
    checks: ChangeChecks,
    checking: Option<Check>,
    reading: BTreeMap<RunTicket, Reading>,
    kept: BTreeMap<ChangesKey, Kept>,
    next_read: u64,
    done: mpsc::UnboundedSender<LocalDone>,
}

impl LocalLane {
    pub(super) fn new(
        port: Arc<dyn LocalChanges>,
        done: mpsc::UnboundedSender<LocalDone>,
    ) -> LocalLane {
        LocalLane {
            port,
            checks: ChangeChecks::default(),
            checking: None,
            reading: BTreeMap::new(),
            kept: BTreeMap::new(),
            next_read: 0,
            done,
        }
    }

    /// Stops git for the daemon's exit.
    pub(super) fn shutdown(&self) {
        self.port.shutdown();
    }

    fn keep(&mut self, key: ChangesKey, kept: Kept) {
        let number = kept.number;
        self.kept.insert(key, kept);
        while self.kept.values().map(|kept| kept.bytes).sum::<usize>() > KEPT_HOST_BYTES {
            let oldest = self
                .kept
                .iter()
                .filter(|(_, kept)| kept.number != number)
                .min_by_key(|(_, kept)| kept.number)
                .map(|(key, _)| key.clone());
            let Some(oldest) = oldest else {
                return;
            };
            self.kept.remove(&oldest);
        }
    }
}

/// Git's own error text and the paths are never logged.
fn log_failure(space: &SpaceId, error: &ChangesError, took_ms: u64) {
    match error {
        ChangesError::Failed { command, status } => eprintln!(
            "combined: local changes space={:?} command={command} status={status:?} ms={took_ms}",
            space.0
        ),
        ChangesError::TookTooLong => eprintln!(
            "combined: local changes space={:?} timed out ms={took_ms}",
            space.0
        ),
        _ => {}
    }
}

impl Server {
    /// A panel is watched as a stream's is: it is in its space's layout, and a client watches
    /// that layout.
    fn changes_watched(&self, key: &ChangesKey) -> bool {
        PanelId::new(key.panel.clone()).is_ok_and(|panel| {
            !self.layouts.subscribers(&key.space).is_empty()
                && self.layouts.is_placed(&key.space, &panel)
        })
    }

    /// Brings the checks up to date with the layouts and the scheduler, withdraws the reads
    /// whose last client left, and starts the check that is due. True when a read was
    /// withdrawn, so the scheduler may have another run to dispatch.
    pub(super) fn sync_local_changes(&mut self) -> bool {
        let now = self.clock.now();
        let watched: Vec<_> = self
            .scheduler
            .changes_panels()
            .map(|(space, panel, base)| {
                let key = ChangesKey {
                    space: space.clone(),
                    panel: panel.to_owned(),
                };
                (key, base.cloned())
            })
            .filter(|(key, _)| self.changes_watched(key))
            .map(|(key, base)| {
                let shown = self
                    .local
                    .kept
                    .get(&key)
                    .filter(|kept| kept.base == base)
                    .map(|kept| kept.fingerprint.clone());
                (key, base, shown)
            })
            .collect();
        self.local.checks.watch(watched, now);
        if let Some(check) = &self.local.checking {
            if !self.local.checks.watches(&check.key) {
                check.cancel.cancel();
            }
        }

        let mut left = Vec::new();
        let mut arrived = Vec::new();
        for (ticket, reading) in &self.local.reading {
            // Its panel closed, its base changed or the space's files are being read again.
            if self.scheduler.run_is_withdrawn(*ticket) {
                reading.cancel.cancel();
            }
            match (reading.watched, self.changes_watched(&reading.key)) {
                (true, false) => left.push(*ticket),
                (false, true) => arrived.push(*ticket),
                _ => {}
            }
        }
        for ticket in arrived {
            if let Some(reading) = self.local.reading.get_mut(&ticket) {
                reading.watched = true;
                self.local.checks.reading(&reading.key);
            }
        }
        for ticket in &left {
            if let Some(reading) = self.local.reading.get(ticket) {
                reading.cancel.cancel();
            }
            self.scheduler.drop_read(*ticket, now);
        }

        let Server {
            scheduler, local, ..
        } = self;
        local
            .kept
            .retain(|key, _| scheduler.last_good_id(&key.space, &key.panel).is_some());

        if local.checking.is_none() {
            if let Some(order) = local.checks.start(now) {
                let cancel = Cancel::default();
                local.checking = Some(Check {
                    key: order.key.clone(),
                    cancel: cancel.clone(),
                    started: now,
                });
                let port = Arc::clone(&local.port);
                let done = local.done.clone();
                tokio::task::spawn_blocking(move || {
                    let result = port.check(&order.key.space.0, order.base.as_ref(), &cancel);
                    let _ = done.send(LocalDone::Checked { order, result });
                });
            }
        }
        !left.is_empty()
    }

    pub(super) fn arm_local_changes(&mut self) {
        match self.local.checks.next_deadline() {
            Some(due) => {
                let wait = due.0.saturating_sub(self.clock.now().0);
                self.local_timer
                    .as_mut()
                    .reset(Instant::now() + std::time::Duration::from_millis(wait));
                self.local_armed = true;
            }
            None => self.local_armed = false,
        }
    }

    pub(super) fn read_changes(&mut self, order: Box<ChangesOrder>) {
        if order.cursor.is_some() {
            let _ = self.local.done.send(LocalDone::Page { order });
            return;
        }
        let key = ChangesKey {
            space: order.space.clone(),
            panel: order.panel.clone(),
        };
        let cancel = Cancel::default();
        self.local.checks.reading(&key);
        self.local.reading.insert(
            order.ticket,
            Reading {
                watched: self.changes_watched(&key),
                key,
                cancel: cancel.clone(),
                started: self.clock.now(),
            },
        );
        let port = Arc::clone(&self.local.port);
        let done = self.local.done.clone();
        tokio::task::spawn_blocking(move || {
            let result = port.read(&order.space.0, order.base.as_ref(), &cancel);
            let _ = done.send(LocalDone::Read { order, result });
        });
    }

    pub(super) fn local_done(&mut self, done: LocalDone) {
        let now = self.clock.now();
        match done {
            LocalDone::Checked { order, result } => {
                let Some(check) = self.local.checking.take() else {
                    return;
                };
                let took = now.0.saturating_sub(check.started.0);
                if let Err(error) = &result {
                    log_failure(&order.key.space, error, took);
                }
                if self.local.checks.checked(&order, result, took, now) {
                    self.scheduler
                        .refresh_changed(&order.key.space, &order.key.panel, now);
                }
            }
            LocalDone::Read { order, result } => self.changes_read(*order, result, now),
            LocalDone::Page { order } => self.changes_page(*order, now),
        }
    }

    fn changes_read(
        &mut self,
        order: ChangesOrder,
        result: Result<Changes, ChangesError>,
        now: Millis,
    ) {
        let Some(reading) = self.local.reading.remove(&order.ticket) else {
            return;
        };
        let took = now.0.saturating_sub(reading.started.0);
        // Nobody waits for a read that was cancelled or overtaken. The scheduler queues it
        // again if its panel still does.
        if reading.cancel.is_cancelled() || !self.scheduler.run_is_current(order.ticket) {
            self.local
                .checks
                .read(&reading.key, Err(ChangesError::Cancelled), took, now);
            self.scheduler.apply_skipped(order.ticket, now);
            return;
        }
        let completion = match result {
            Ok(changes) => {
                self.local
                    .checks
                    .read(&reading.key, Ok(changes.fingerprint.clone()), took, now);
                self.local.next_read += 1;
                let kept = Kept::new(self.local.next_read, order.base.clone(), changes);
                let completion = self.changes_completion(&order, &kept, 0);
                self.local.keep(reading.key, kept);
                completion
            }
            Err(error) => {
                log_failure(&order.space, &error, took);
                self.local
                    .checks
                    .read(&reading.key, Err(error.clone()), took, now);
                order.validation.failed(
                    self.wall.now_unix_ms(),
                    "changes_failed",
                    error.to_string(),
                )
            }
        };
        self.complete_run(order.ticket, completion, now);
    }

    fn changes_page(&mut self, order: ChangesOrder, now: Millis) {
        let key = ChangesKey {
            space: order.space.clone(),
            panel: order.panel.clone(),
        };
        let cursor = order.cursor.as_deref().unwrap_or_default();
        let found = self.local.kept.get(&key).and_then(|kept| {
            let start = kept.start_of(cursor)?;
            Some(self.changes_completion(&order, kept, start))
        });
        let gone = found.is_none();
        let completion = found.unwrap_or_else(|| {
            order
                .validation
                .failed(self.wall.now_unix_ms(), "changes_gone", GONE.to_owned())
        });
        self.complete_run(order.ticket, completion, now);
        if gone && self.changes_watched(&key) {
            self.scheduler.refresh_changed(&key.space, &key.panel, now);
        }
    }

    /// The page as a completed run, its records checked as a loader's are.
    fn changes_completion(
        &self,
        order: &ChangesOrder,
        kept: &Kept,
        start: usize,
    ) -> ValidatedScheduledCompletion {
        let run = LoaderRun {
            output: LoaderOutput::Returned(kept.page(start)),
            trace: Trace::new(),
            finished_ms: self.wall.now_unix_ms(),
            stream: None,
        };
        match RecordTypeRegistry::shipped() {
            Ok(registry) => order
                .validation
                .validate(registry, &run)
                .with_changes(kept.summary.clone()),
            Err(_) => order.validation.unavailable(run.finished_ms),
        }
    }
}
