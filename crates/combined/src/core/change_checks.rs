//! The git jobs of local changes panels: the checks of the watched folders and the reads the
//! scheduler orders, and between them the looks at single files that clients ask for. Pure: the
//! caller runs git, cancels it, and passes the time in. The counts of the worktree menu run
//! while nothing else is waiting.
//!
//! One job runs at a time, and it holds its place until the caller says its git has ended,
//! cancelled or not. What a panel shows changes only when a read of it ends, so a change seen by
//! a check stays unseen, and is found again, until a read has shown it. Panels of one space with
//! one worktree and one base share their checks, spaces take turns, and a read that keeps failing on an untouched
//! folder is asked for less and less often.

use std::collections::{BTreeMap, VecDeque};

use super::scheduler::RunTicket;
use crate::model::{ChangesError, ChangesTarget, Fingerprint, Millis, SpaceId};

/// The wait after a job that took under [`QUICK_MS`].
const PAUSE_MS: u64 = 2_000;
const QUICK_MS: u64 = 200;
/// A slower job is waited for this many times over, so a folder costs a share of one core.
const COST_TIMES: u64 = 30;
const PAUSE_MAX_MS: u64 = 5 * 60 * 1_000;
/// After this many reads have gone ahead of a folder's due check, the check is not to be
/// cancelled, and goes ahead of any other check and of the next waiting read.
const PUT_OFF_MAX: u32 = 3;

/// A local changes panel.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ChangesKey {
    pub space: SpaceId,
    pub panel: String,
}

/// What a check looks at.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Folder {
    space: SpaceId,
    target: ChangesTarget,
}

impl Folder {
    fn new(space: &SpaceId, target: &ChangesTarget) -> Folder {
        Folder {
            space: space.clone(),
            target: target.clone(),
        }
    }
}

#[derive(Debug)]
struct Watch {
    due: Millis,
    /// Why the last check failed.
    failure: Option<ChangesError>,
    /// The reads started while its check was due, since a check of it last ended.
    put_off: u32,
}

/// How long a failed read is left alone while the folder stays as it was.
#[derive(Debug, Default)]
struct Retry {
    seen: Option<Fingerprint>,
    wait: u64,
    until: Millis,
}

/// Names a job to [`ChangeJobs::finished`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobTicket(u64);

/// Names a client's request for a file as the base has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct BaseTicket(pub u64);

/// Names a client's request for the number of files that differ in a worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CountTicket(pub u64);

/// What becomes of an ended count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountFate {
    /// Its number answers the request.
    Answer(CountTicket),
    /// Other work took its place: it is made again.
    Again,
    /// Nobody waits for it, or it isn't the running job.
    Drop,
}

/// What the caller does next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeJob {
    /// Look at the folder and answer with [`ChangeJobs::finished`].
    Check {
        ticket: JobTicket,
        space: SpaceId,
        target: ChangesTarget,
    },
    /// Read for the ordered run and answer with [`ChangeJobs::finished`].
    Read { ticket: JobTicket, run: RunTicket },
    /// Look at one file and answer with [`ChangeJobs::base_finished`].
    Base { ticket: JobTicket, base: BaseTicket },
    /// Count the files of one worktree and answer with [`ChangeJobs::count_finished`].
    Count {
        ticket: JobTicket,
        count: CountTicket,
    },
    /// An ordered read that is not to start.
    Abandon { run: RunTicket, fate: ReadFate },
}

/// What becomes of an ordered read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadFate {
    /// Its result is the panel's.
    Publish,
    /// Nothing comes of it; the scheduler queues it again if its panel still waits for it.
    Skip,
    /// Its last client left: nothing comes of it and it isn't queued again.
    Drop,
}

/// What an ended job asks of the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// Not the running job's ticket.
    Stale,
    Checked {
        /// The panels to read again.
        stale: Vec<ChangesKey>,
        /// The check failed, and not as the one before it did.
        news: bool,
    },
    Read {
        run: RunTicket,
        fate: ReadFate,
        /// The read failed, and not as the panel's last one did.
        news: bool,
    },
}

#[derive(Debug)]
struct Panel {
    target: ChangesTarget,
    watched: bool,
    /// What the last read that ended for it came to.
    shown: Option<Result<Fingerprint, ChangesError>>,
    /// What the last check of its folder saw.
    found: Option<Fingerprint>,
    /// Set while what it shows is a failure.
    retry: Option<Retry>,
}

#[derive(Debug)]
struct Read {
    run: RunTicket,
    key: ChangesKey,
    target: ChangesTarget,
    /// The user or an agent waits for it; no check asked for it.
    asked: bool,
    /// A client has watched the panel since the read was ordered. An agent's read with no
    /// client there goes on.
    watched: bool,
    withdrawn: bool,
}

#[derive(Debug)]
enum Work {
    Check(Folder),
    Read(Read),
    Base(BaseTicket),
    Count(Waiting),
}

/// A count, and how many times it was stopped for something else.
#[derive(Debug, Clone, Copy)]
struct Waiting {
    count: CountTicket,
    put_off: u32,
}

#[derive(Debug)]
struct Running {
    ticket: JobTicket,
    work: Work,
    started: Millis,
    cancelled: bool,
    /// A check that goes ahead of a waiting read; only an asked one cancels it.
    in_turn: bool,
}

#[derive(Debug, Default)]
pub struct ChangeJobs {
    panels: BTreeMap<ChangesKey, Panel>,
    /// The folders some client watches.
    folders: BTreeMap<Folder, Watch>,
    reads: VecDeque<Read>,
    /// The looks at single files that wait, in the order they were asked for.
    bases: VecDeque<BaseTicket>,
    /// The counts that wait. One starts only while nothing else is waiting, and makes way for what
    /// comes: they are for a menu, and the rest is for what a panel shows.
    counts: VecDeque<Waiting>,
    /// The last job was one of `bases`.
    base_last: bool,
    running: Option<Running>,
    next_ticket: u64,
    /// The ticket of each space's last check.
    turns: BTreeMap<SpaceId, u64>,
    /// The space of the read that ended last, until one job has started since.
    read_last: Option<SpaceId>,
    /// A read someone waits for is queued behind the ordered one.
    asked_behind: bool,
}

fn pause(took_ms: u64) -> u64 {
    if took_ms < QUICK_MS {
        PAUSE_MS
    } else {
        took_ms.saturating_mul(COST_TIMES).min(PAUSE_MAX_MS)
    }
}

impl Read {
    /// Why the read is not to go on, if it isn't.
    fn unwanted(&self, watched_now: bool) -> Option<ReadFate> {
        if self.withdrawn {
            Some(ReadFate::Skip)
        } else if self.watched && !watched_now {
            Some(ReadFate::Drop)
        } else {
            None
        }
    }
}

impl Panel {
    /// Whether a check that found `found` calls for a read.
    fn stale(&mut self, found: &Result<Fingerprint, ChangesError>, now: Millis) -> bool {
        let Ok(print) = found else {
            return self.shown.as_ref() != Some(found);
        };
        self.found = Some(print.clone());
        let Some(retry) = &mut self.retry else {
            return self.shown.as_ref() != Some(found);
        };
        match &retry.seen {
            Some(seen) if seen != print => {
                retry.seen = Some(print.clone());
                retry.wait = 0;
                retry.until = now;
                true
            }
            _ => {
                retry.seen = Some(print.clone());
                now >= retry.until
            }
        }
    }

    /// Takes what a read came to. True if it failed in a new way.
    fn show(&mut self, result: Result<Fingerprint, ChangesError>, now: Millis) -> bool {
        let news = result.is_err() && self.shown.as_ref() != Some(&result);
        self.retry = result.is_err().then(|| {
            let prior = self.retry.take().filter(|_| !news).unwrap_or_default();
            let wait = prior.wait.saturating_mul(2).clamp(PAUSE_MS, PAUSE_MAX_MS);
            Retry {
                seen: self.found.clone(),
                wait,
                until: Millis(now.0.saturating_add(wait)),
            }
        });
        self.shown = Some(result);
        news
    }
}

impl ChangeJobs {
    /// Every panel that can be read, with what it compares and whether a client watches it. What is left
    /// out is forgotten.
    pub fn panels(
        &mut self,
        panels: impl IntoIterator<Item = (ChangesKey, ChangesTarget, bool)>,
        now: Millis,
    ) {
        let mut kept = BTreeMap::new();
        let mut folders = BTreeMap::new();
        for (key, target, watched) in panels {
            let prior = self
                .panels
                .remove(&key)
                .filter(|prior| prior.target == target);
            let arrived = watched && !prior.as_ref().is_some_and(|prior| prior.watched);
            if watched {
                let folder = Folder::new(&key.space, &target);
                let prior_watch = self.folders.get(&folder);
                let due = prior_watch.map_or(now, |watch| watch.due);
                let watch = folders.entry(folder).or_insert_with(|| Watch {
                    due,
                    failure: prior_watch.and_then(|watch| watch.failure.clone()),
                    put_off: prior_watch.map_or(0, |watch| watch.put_off),
                });
                if arrived {
                    watch.due = watch.due.min(now);
                }
            }
            let mut panel = prior.unwrap_or(Panel {
                target,
                watched,
                shown: None,
                found: None,
                retry: None,
            });
            panel.watched = watched;
            // Someone has come to look: a failure is tried again at once.
            if let Some(retry) = panel.retry.as_mut().filter(|_| arrived) {
                retry.until = now;
            }
            kept.insert(key, panel);
        }
        self.panels = kept;
        self.folders = folders;
        self.turns
            .retain(|space, _| self.folders.keys().any(|folder| folder.space == *space));

        let panels = &self.panels;
        let watched = |key: &ChangesKey| panels.get(key).is_some_and(|panel| panel.watched);
        for read in &mut self.reads {
            read.watched |= watched(&read.key);
        }
        if let Some(running) = &mut self.running {
            running.cancelled |= match &mut running.work {
                Work::Check(folder) => !self.folders.contains_key(folder),
                Work::Read(read) => {
                    let now = watched(&read.key);
                    read.watched |= now;
                    read.unwanted(now).is_some()
                }
                Work::Base(_) | Work::Count(_) => false,
            };
        }
    }

    /// The scheduler ordered a read, `asked` for by the user or an agent or else by a check. A
    /// check in its way is cancelled, unless it has been put off too often, or it has its turn
    /// and nobody waits for the read.
    pub fn order_read(
        &mut self,
        run: RunTicket,
        key: ChangesKey,
        target: ChangesTarget,
        asked: bool,
    ) {
        let watched = self.watched(&key);
        self.reads.push_back(Read {
            run,
            key,
            target,
            asked,
            watched,
            withdrawn: false,
        });
        self.put_off_count(false);
        if asked
            || self
                .running
                .as_ref()
                .is_some_and(|running| !running.in_turn)
        {
            self.cancel_check();
        }
    }

    /// Whether a read the user or an agent waits for is queued at the scheduler. An ordered
    /// read holds the one place before it, so no check is to hold that one up.
    pub fn asked_behind(&mut self, waiting: bool) {
        self.asked_behind = waiting;
        if waiting && !self.reads.is_empty() {
            self.cancel_check();
        }
    }

    fn cancel_check(&mut self) {
        let Some(running) = &mut self.running else {
            return;
        };
        if let Work::Check(folder) = &running.work {
            let starved = self
                .folders
                .get(folder)
                .is_some_and(|watch| watch.put_off >= PUT_OFF_MAX);
            running.cancelled |= !starved;
        }
    }

    /// Nobody waits for `run` as it was ordered: its panel closed or moved to another worktree or base, a
    /// newer run overtook it, or its space's files are being read again.
    pub fn withdraw(&mut self, run: RunTicket) {
        for read in &mut self.reads {
            read.withdrawn |= read.run == run;
        }
        if let Some(running) = &mut self.running {
            if let Work::Read(read) = &mut running.work {
                if read.run == run {
                    read.withdrawn = true;
                    running.cancelled = true;
                }
            }
        }
    }

    /// A client asks for a file as the base has it. It waits for the running job, and then
    /// goes ahead of what else is waiting, but never twice in a row.
    pub fn order_base(&mut self, base: BaseTicket) {
        self.bases.push_back(base);
        self.put_off_count(true);
    }

    /// A client asks how many files differ in a worktree.
    pub fn order_count(&mut self, count: CountTicket) {
        self.counts.push_back(Waiting { count, put_off: 0 });
    }

    /// Nobody waits for `count` any more.
    pub fn withdraw_count(&mut self, count: CountTicket) {
        self.counts.retain(|waiting| waiting.count != count);
        if let Some(running) = &mut self.running {
            running.cancelled |=
                matches!(running.work, Work::Count(looked) if looked.count == count);
        }
    }

    /// Stops a running count, which then waits behind the others, so that a slow one holds up
    /// none. For a look, one put off too often is left to end: menus ask for their lists at a
    /// steady pace.
    fn put_off_count(&mut self, for_look: bool) {
        let Some(running) = &mut self.running else {
            return;
        };
        if let Work::Count(Waiting { count, put_off }) = running.work {
            if !running.cancelled && !(for_look && put_off >= PUT_OFF_MAX) {
                running.cancelled = true;
                let put_off = put_off.saturating_add(1);
                self.counts.push_back(Waiting { count, put_off });
            }
        }
    }

    /// The git of the count `ticket` has ended.
    pub fn count_finished(&mut self, ticket: JobTicket) -> CountFate {
        let ended = self
            .running
            .take_if(|running| running.ticket == ticket && matches!(running.work, Work::Count(_)));
        match ended.map(|running| (running.work, running.cancelled)) {
            Some((Work::Count(Waiting { count, .. }), false)) => CountFate::Answer(count),
            Some((Work::Count(Waiting { count, .. }), true))
                if self.counts.iter().any(|waiting| waiting.count == count) =>
            {
                CountFate::Again
            }
            _ => CountFate::Drop,
        }
    }

    /// Nobody waits for `base` any more.
    pub fn withdraw_base(&mut self, base: BaseTicket) {
        self.bases.retain(|waiting| *waiting != base);
        if let Some(running) = &mut self.running {
            running.cancelled |= matches!(running.work, Work::Base(looked) if looked == base);
        }
    }

    /// The git of the look `ticket` has ended: the request it was for, if that is still wanted.
    pub fn base_finished(&mut self, ticket: JobTicket) -> Option<BaseTicket> {
        let running = self
            .running
            .take_if(|running| running.ticket == ticket && matches!(running.work, Work::Base(_)))?;
        match running.work {
            Work::Base(base) if !running.cancelled => Some(base),
            _ => None,
        }
    }

    /// The ordered reads that haven't ended.
    pub fn reads(&self) -> impl Iterator<Item = RunTicket> + '_ {
        let running = self
            .running
            .iter()
            .filter_map(|running| match &running.work {
                Work::Read(read) => Some(read),
                Work::Check(_) | Work::Base(_) | Work::Count(_) => None,
            });
        running.chain(&self.reads).map(|read| read.run)
    }

    /// The running job, if the caller is to stop its git.
    pub fn cancelled(&self) -> Option<JobTicket> {
        self.running
            .as_ref()
            .filter(|running| running.cancelled)
            .map(|running| running.ticket)
    }

    /// The folder to check: of the due ones that are `wanted`, one put off too often, and else
    /// the space waiting longest.
    fn due_folder(&self, now: Millis, wanted: impl Fn(&Folder, &Watch) -> bool) -> Option<Folder> {
        self.folders
            .iter()
            .filter(|(folder, watch)| watch.due <= now && wanted(folder, watch))
            .min_by_key(|(folder, watch)| {
                (
                    watch.put_off < PUT_OFF_MAX,
                    self.turns.get(&folder.space),
                    watch.due,
                )
            })
            .map(|(folder, _)| folder.clone())
    }

    /// The next thing to do, if anything: an abandoned read, or, while no job runs, an ordered
    /// read or else a due check. A check put off too often goes before the next read, and
    /// between two reads another space's goes before one nobody asked for.
    pub fn next(&mut self, now: Millis) -> Option<ChangeJob> {
        let panels = &self.panels;
        let unwanted = self.reads.iter().enumerate().find_map(|(at, read)| {
            let watched = panels.get(&read.key).is_some_and(|panel| panel.watched);
            Some((at, read.unwanted(watched)?))
        });
        if let Some((at, fate)) = unwanted {
            let run = self.reads.remove(at)?.run;
            return Some(ChangeJob::Abandon { run, fate });
        }
        if self.running.is_some() {
            return None;
        }
        let others_wait = !self.reads.is_empty() || self.due_folder(now, |_, _| true).is_some();
        if !(self.base_last && others_wait) {
            if let Some(base) = self.bases.pop_front() {
                self.next_ticket += 1;
                let ticket = JobTicket(self.next_ticket);
                self.running = Some(Running {
                    ticket,
                    work: Work::Base(base),
                    started: now,
                    cancelled: false,
                    in_turn: false,
                });
                self.base_last = true;
                return Some(ChangeJob::Base { ticket, base });
            }
        }
        if !others_wait {
            // Nothing waits but counts, if they do.
            let waiting = self.counts.pop_front()?;
            self.next_ticket += 1;
            let ticket = JobTicket(self.next_ticket);
            self.running = Some(Running {
                ticket,
                work: Work::Count(waiting),
                started: now,
                cancelled: false,
                in_turn: false,
            });
            self.base_last = false;
            let count = waiting.count;
            return Some(ChangeJob::Count { ticket, count });
        }
        let owed = self.read_last.take();
        let turn = self.reads.front().and_then(|read| {
            let asked = self.asked_behind || read.asked;
            self.due_folder(now, |_, watch| watch.put_off >= PUT_OFF_MAX)
                .or_else(|| {
                    let space = owed.filter(|_| !asked)?;
                    self.due_folder(now, |folder, _| folder.space != space)
                })
        });
        let in_turn = turn.is_some();
        let folder = match turn {
            Some(folder) => Some(folder),
            None if self.reads.is_empty() => Some(self.due_folder(now, |_, _| true)?),
            None => None,
        };
        self.next_ticket += 1;
        let ticket = JobTicket(self.next_ticket);
        let (work, job) = match folder {
            Some(folder) => {
                self.turns.insert(folder.space.clone(), ticket.0);
                let job = ChangeJob::Check {
                    ticket,
                    space: folder.space.clone(),
                    target: folder.target.clone(),
                };
                (Work::Check(folder), job)
            }
            None => {
                let read = self.reads.pop_front()?;
                for watch in self.folders.values_mut().filter(|watch| watch.due <= now) {
                    watch.put_off = watch.put_off.saturating_add(1);
                }
                let job = ChangeJob::Read {
                    ticket,
                    run: read.run,
                };
                (Work::Read(read), job)
            }
        };
        self.base_last = false;
        self.running = Some(Running {
            ticket,
            work,
            started: now,
            cancelled: false,
            in_turn,
        });
        Some(job)
    }

    /// The git of the job `ticket` has ended: with what it saw (a read, as it began), or why it
    /// failed.
    pub fn finished(
        &mut self,
        ticket: JobTicket,
        result: Result<Fingerprint, ChangesError>,
        now: Millis,
    ) -> Ended {
        let Some(running) = self.running.take_if(|running| running.ticket == ticket) else {
            return Ended::Stale;
        };
        let next = Millis(
            now.0
                .saturating_add(pause(now.0.saturating_sub(running.started.0))),
        );
        match running.work {
            Work::Base(_) | Work::Count(_) => Ended::Stale,
            Work::Check(folder) => {
                let mut stale = Vec::new();
                let mut news = false;
                if !running.cancelled {
                    if let Some(watch) = self.folders.get_mut(&folder) {
                        watch.due = next;
                        watch.put_off = 0;
                        let failure = result.as_ref().err().cloned();
                        news = failure.is_some() && watch.failure != failure;
                        watch.failure = failure;
                    }
                    for (key, panel) in &mut self.panels {
                        if panel.watched
                            && Folder::new(&key.space, &panel.target) == folder
                            && panel.stale(&result, now)
                        {
                            stale.push(key.clone());
                        }
                    }
                }
                Ended::Checked { stale, news }
            }
            Work::Read(read) => {
                let watched = self.watched(&read.key);
                let fate = match read.unwanted(watched) {
                    Some(fate) => fate,
                    // Cancelled when its client left, which has come back since.
                    None if running.cancelled => ReadFate::Skip,
                    None => ReadFate::Publish,
                };
                if let Some(watch) = self
                    .folders
                    .get_mut(&Folder::new(&read.key.space, &read.target))
                {
                    watch.due = next;
                    watch.put_off = 0;
                }
                let panel = self
                    .panels
                    .get_mut(&read.key)
                    .filter(|panel| panel.target == read.target);
                let news = panel
                    .filter(|_| fate == ReadFate::Publish)
                    .is_some_and(|panel| panel.show(result, now));
                self.read_last = Some(read.key.space);
                Ended::Read {
                    run: read.run,
                    fate,
                    news,
                }
            }
        }
    }

    /// The panel's result can't be paged any more, so the next check finds it out of date.
    pub fn forget(&mut self, key: &ChangesKey, now: Millis) {
        let Some(panel) = self.panels.get_mut(key) else {
            return;
        };
        panel.shown = None;
        panel.retry = None;
        let folder = Folder::new(&key.space, &panel.target);
        if let Some(watch) = self.folders.get_mut(&folder) {
            watch.due = now;
        }
    }

    pub fn watched(&self, key: &ChangesKey) -> bool {
        self.panels.get(key).is_some_and(|panel| panel.watched)
    }

    /// When [`ChangeJobs::next`] next has something to do, unless the running job must end
    /// first.
    pub fn next_deadline(&self) -> Option<Millis> {
        if self.running.is_some() {
            return None;
        }
        if !self.reads.is_empty() || !self.bases.is_empty() || !self.counts.is_empty() {
            return Some(Millis(0));
        }
        self.folders.values().map(|watch| watch.due).min()
    }
}
