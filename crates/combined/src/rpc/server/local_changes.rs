//! Local changes panels: the checks of the watched ones, the reads the scheduler asks for, and
//! the newest read of each, kept for its later pages. Git runs off the server loop, one job at a
//! time with the looks at single files (`file_base.rs`).

use std::collections::BTreeMap;
use std::sync::Arc;

use tokio::sync::mpsc;
use tokio::time::Instant;

use super::file_base::{BaseCall, BaseLook};
use super::snippet::{PanelLinksKept, SnippetCall, SnippetFetch, SnippetLook};
use super::worktrees::{CountCall, Found, WorktreeCall};
use super::Server;
use crate::core::{
    BaseTicket, ChangeJob, ChangeJobs, ChangesKey, ChangesOrder, ChangesSummary, CountTicket,
    Ended, JobTicket, ReadFate, RecordTypeRegistry, RunTicket, ValidatedScheduledCompletion,
    WorktreeTimes,
};
use crate::model::{Changes, ChangesCount, ChangesError, Fingerprint, Millis, PanelId, SpaceId};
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
        ticket: JobTicket,
        space: SpaceId,
        result: Result<Fingerprint, ChangesError>,
    },
    Read {
        ticket: JobTicket,
        order: Box<ChangesOrder>,
        result: Result<Changes, ChangesError>,
    },
    /// A later page, answered from the kept read.
    Page {
        order: Box<ChangesOrder>,
    },
    /// The list of worktrees, or whether one can be shown.
    Worktrees {
        ticket: JobTicket,
        found: Found,
    },
    Counted {
        ticket: JobTicket,
        result: Result<ChangesCount, ChangesError>,
    },
    /// A file as the base has it.
    Base(Box<BaseLook>),
    Snippet(Box<SnippetLook>),
    Github(Box<SnippetFetch>),
}

/// The git running for the job `ticket`.
struct Git {
    ticket: JobTicket,
    cancel: Cancel,
    started: Millis,
}

/// One read's records as they are sent, and what its pages say beside them.
struct Kept {
    number: u64,
    records: Vec<String>,
    truncated: bool,
    bytes: usize,
    summary: ChangesSummary,
}

impl Kept {
    fn new(number: u64, changes: Changes) -> Kept {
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
    pub(super) port: Arc<dyn LocalChanges>,
    pub(super) jobs: ChangeJobs,
    git: Option<Git>,
    /// The reads the scheduler ordered that haven't ended.
    orders: BTreeMap<RunTicket, Box<ChangesOrder>>,
    kept: BTreeMap<ChangesKey, Kept>,
    next_read: u64,
    /// The `get_file_base` requests git hasn't answered.
    pub(super) bases: BTreeMap<BaseTicket, BaseCall>,
    pub(super) next_base: u64,
    /// The `get_snippet` requests git hasn't answered. Their looks take turns with the bases'
    /// under one kind of ticket.
    pub(super) snippets: BTreeMap<BaseTicket, SnippetCall>,
    /// The `list_worktrees` and `choose_worktree` requests git hasn't answered, under the same
    /// kind of ticket.
    pub(super) worktrees: BTreeMap<BaseTicket, WorktreeCall>,
    pub(super) counts: BTreeMap<CountTicket, CountCall>,
    pub(super) times: WorktreeTimes,
    pub(super) links: PanelLinksKept,
    /// The last failure of a snippet's look in each space, while it lasts.
    pub(super) snippet_failures: BTreeMap<SpaceId, ChangesError>,
    /// The ones git couldn't answer, while the file source is asked. They hold no turn of git's.
    pub(super) fetching: BTreeMap<BaseTicket, SnippetCall>,
    /// The ones that wait for their space's settings.json to be read, in the order they came.
    pub(super) unsettled_bases: Vec<BaseCall>,
    /// How the last look at a file of each watched space failed.
    pub(super) base_failures: BTreeMap<SpaceId, ChangesError>,
    pub(super) done: mpsc::UnboundedSender<LocalDone>,
}

impl LocalLane {
    pub(super) fn new(
        port: Arc<dyn LocalChanges>,
        done: mpsc::UnboundedSender<LocalDone>,
    ) -> LocalLane {
        LocalLane {
            port,
            jobs: ChangeJobs::default(),
            git: None,
            orders: BTreeMap::new(),
            kept: BTreeMap::new(),
            next_read: 0,
            bases: BTreeMap::new(),
            next_base: 0,
            snippets: BTreeMap::new(),
            worktrees: BTreeMap::new(),
            counts: BTreeMap::new(),
            times: WorktreeTimes::default(),
            links: PanelLinksKept::default(),
            snippet_failures: BTreeMap::new(),
            fetching: BTreeMap::new(),
            unsettled_bases: Vec::new(),
            base_failures: BTreeMap::new(),
            done,
        }
    }

    /// The handle that stops the git of the job `ticket`.
    pub(super) fn started(&mut self, ticket: JobTicket, now: Millis) -> Cancel {
        let cancel = Cancel::default();
        self.git = Some(Git {
            ticket,
            cancel: cancel.clone(),
            started: now,
        });
        cancel
    }

    /// The git of the job `ticket` has ended; how long it took.
    pub(super) fn ended(&mut self, ticket: JobTicket, now: Millis) -> u64 {
        self.git
            .take_if(|git| git.ticket == ticket)
            .map_or(0, |git| now.0.saturating_sub(git.started.0))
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
pub(super) fn log_failure(space: &SpaceId, error: &ChangesError, took_ms: u64) {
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
    pub(super) fn changes_watched(&self, key: &ChangesKey) -> bool {
        PanelId::new(key.panel.clone()).is_ok_and(|panel| {
            !self.layouts.subscribers(&key.space).is_empty()
                && self.layouts.is_placed(&key.space, &panel)
        })
    }

    /// Brings the jobs up to date with the layouts and the scheduler, cancels the git nobody
    /// waits for and starts what is next. True when a run was given back to the scheduler, so
    /// it may have another to dispatch.
    pub(super) fn sync_local_changes(&mut self) -> bool {
        let now = self.clock.now();
        let panels: Vec<_> = self
            .scheduler
            .changes_panels()
            .map(|(space, panel, target)| {
                let key = ChangesKey {
                    space: space.clone(),
                    panel: panel.to_owned(),
                };
                let watched = self.changes_watched(&key);
                (key, target.clone(), watched)
            })
            .collect();
        self.local.jobs.panels(panels, now);
        // A read overtaken is stopped. One only held while the space's files are read again
        // goes on, as a loader already going does.
        let overtaken: Vec<RunTicket> = self
            .local
            .jobs
            .reads()
            .filter(|run| !self.scheduler.run_is_current(*run))
            .collect();
        for run in overtaken {
            self.local.jobs.withdraw(run);
        }

        self.local
            .jobs
            .asked_behind(self.scheduler.asked_read_waits());

        self.sort_bases(now);
        self.sort_snippets();
        self.sort_worktrees();

        let mut gave_back = false;
        while let Some(job) = self.local.jobs.next(now) {
            match job {
                ChangeJob::Check {
                    ticket,
                    space,
                    target,
                } => {
                    let cancel = self.local.started(ticket, now);
                    let port = Arc::clone(&self.local.port);
                    let done = self.local.done.clone();
                    tokio::task::spawn_blocking(move || {
                        let result = port.check(&space.0, &target, &cancel);
                        let _ = done.send(LocalDone::Checked {
                            ticket,
                            space,
                            result,
                        });
                    });
                }
                ChangeJob::Read { ticket, run } => {
                    let Some(order) = self.local.orders.remove(&run) else {
                        continue;
                    };
                    let cancel = self.local.started(ticket, now);
                    let port = Arc::clone(&self.local.port);
                    let done = self.local.done.clone();
                    tokio::task::spawn_blocking(move || {
                        let result = port.read(&order.space.0, &order.target, &cancel);
                        let _ = done.send(LocalDone::Read {
                            ticket,
                            order,
                            result,
                        });
                    });
                }
                ChangeJob::Base { ticket, base } => self.look_at_base(ticket, base, now),
                ChangeJob::Count { ticket, count } => self.count_files(ticket, count, now),
                ChangeJob::Abandon { run, fate } => {
                    self.local.orders.remove(&run);
                    self.give_back(run, fate, now);
                    gave_back = true;
                    // The scheduler's place is free: what it orders next goes before any check.
                    break;
                }
            }
        }
        if let Some(git) = &self.local.git {
            if self.local.jobs.cancelled() == Some(git.ticket) {
                git.cancel.cancel();
            }
        }

        let Server {
            scheduler, local, ..
        } = self;
        local
            .kept
            .retain(|key, _| scheduler.last_good_id(&key.space, &key.panel).is_some());
        gave_back
    }

    fn give_back(&mut self, run: RunTicket, fate: ReadFate, now: Millis) {
        match fate {
            ReadFate::Drop => self.scheduler.drop_read(run, now),
            ReadFate::Skip | ReadFate::Publish => self.scheduler.apply_skipped(run, now),
        }
    }

    pub(super) fn arm_local_changes(&mut self) {
        let jobs = self.local.jobs.next_deadline();
        match jobs.into_iter().chain(self.unsettled_until()).min() {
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
        self.local
            .jobs
            .order_read(order.ticket, key, order.target.clone(), order.asked);
        self.local.orders.insert(order.ticket, order);
    }

    pub(super) fn local_done(&mut self, done: LocalDone) {
        let now = self.clock.now();
        match done {
            LocalDone::Checked {
                ticket,
                space,
                result,
            } => {
                let took = self.local.ended(ticket, now);
                let failure = result.as_ref().err().cloned();
                if let Ended::Checked { stale, news } =
                    self.local.jobs.finished(ticket, result, now)
                {
                    if let Some(error) = failure.filter(|_| news) {
                        log_failure(&space, &error, took);
                    }
                    // One that can't be queued now is found out of date again.
                    for key in stale {
                        self.scheduler.refresh_changed(&key.space, &key.panel, now);
                    }
                }
            }
            LocalDone::Read {
                ticket,
                order,
                result,
            } => self.changes_read(ticket, *order, result, now),
            LocalDone::Page { order } => self.changes_page(*order, now),
            LocalDone::Worktrees { ticket, found } => self.worktrees_looked(ticket, found, now),
            LocalDone::Counted { ticket, result } => self.files_counted(ticket, result, now),
            LocalDone::Base(look) => self.base_looked(*look, now),
            LocalDone::Snippet(look) => self.snippet_looked(*look, now),
            LocalDone::Github(fetch) => self.snippet_fetched(*fetch),
        }
    }

    fn changes_read(
        &mut self,
        ticket: JobTicket,
        order: ChangesOrder,
        result: Result<Changes, ChangesError>,
        now: Millis,
    ) {
        let took = self.local.ended(ticket, now);
        if !self.scheduler.run_is_current(order.ticket) {
            self.local.jobs.withdraw(order.ticket);
        }
        let seen = match &result {
            Ok(changes) => Ok(changes.fingerprint.clone()),
            Err(error) => Err(error.clone()),
        };
        let Ended::Read { run, fate, news } = self.local.jobs.finished(ticket, seen, now) else {
            return;
        };
        if fate != ReadFate::Publish {
            self.give_back(run, fate, now);
            return;
        }
        let key = ChangesKey {
            space: order.space.clone(),
            panel: order.panel.clone(),
        };
        let completion = match result {
            Ok(changes) => {
                self.local.next_read += 1;
                let kept = Kept::new(self.local.next_read, changes);
                let completion = self.changes_completion(&order, &kept, 0);
                self.local.keep(key, kept);
                completion
            }
            Err(error) => {
                if news {
                    log_failure(&order.space, &error, took);
                }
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
        if gone {
            self.local.jobs.forget(&key, now);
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
