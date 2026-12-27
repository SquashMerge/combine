//! Later pages of a paged panel (SPEC.md, Loader runs, Later pages): the cursor a target may ask
//! for, the page run that follows, and the kept pages. A later page takes a generation of its own
//! and leaves the target's, so the first page's announcements and interval timer stay as they
//! were. A background refresh of a target with later pages also catches up: it stages its first
//! page, runs the later pages again and publishes them all in one step. Pure: no I/O.

use std::sync::Arc;

use super::{
    attach_changes, checked_id, effective_input, failed_completion, last_good, Audience, Cause,
    DependentCache, LastGood, LastRun, Millis, PagingMode, Priority, PublicationContext,
    RefreshRefusal, Refreshed, ResultPage, RetainedOutcome, RetainedResult, RunOutcome, RunSlot,
    ScheduledResult, Scheduler, SelectionReadRefusal, SpaceId, TargetKey, TargetState,
    TriggerEvent, ValidatedScheduledCompletion,
};
use crate::core::records::paging_of;

/// The most later pages an append target keeps.
pub const PAGES_MAX: usize = 64;
/// The most later pages a background refresh loads again.
pub const RESTORE_PAGES_MAX: usize = 16;
/// The code of a background refresh that published nothing because a later page failed. Its
/// record leaves the draw's mark as it was.
pub(super) const LATER_PAGE_FAILED: &str = "later_page_failed";

/// The later-page run a target has admitted and not finished.
#[derive(Debug, Clone)]
pub(super) struct PendingPage {
    pub(super) cursor: Arc<str>,
    /// The page's effective input: the first page's with the cursor in place of `null`.
    pub(super) input: Arc<str>,
    pub(super) generation: u64,
    /// The target's generation and input when the page was admitted.
    pub(super) target_generation: u64,
    pub(super) target_input: Arc<str>,
}

/// A kept later page: its cursor and the ID of its result in the page cache.
pub(super) struct KeptEntry {
    pub(super) cursor: Arc<str>,
    pub(super) result_id: u64,
    /// The generation of the run that produced the page. It never reaches a frame.
    pub(super) generation: u64,
}

/// The message of a refresh whose pages can't be held until it publishes.
const NO_ROOM: &str = "there is no room to keep the refreshed pages";

/// A run of a background refresh, held until the whole refresh publishes.
struct StagedRun {
    slot: RunSlot,
    completion: ValidatedScheduledCompletion,
    /// What the result would be charged in the page cache.
    bytes: usize,
}

impl StagedRun {
    fn new(slot: RunSlot, completion: ValidatedScheduledCompletion) -> StagedRun {
        let mut good = last_good(&slot.ran(), &completion.result, Millis(0));
        good.row_refs.clone_from(&completion.row_refs);
        good.row_titles.clone_from(&completion.row_titles);
        attach_changes(&mut good, completion.changes.clone());
        let (space, panel) = &slot.key.panel;
        let input = slot.effective_input.as_deref().unwrap_or_default();
        let bytes = DependentCache::<LastGood>::charge(space, panel, input, good.retained_bytes())
            .unwrap_or(usize::MAX);
        StagedRun {
            slot,
            completion,
            bytes,
        }
    }
}

/// A background refresh catching up: its first page and the later pages loaded so far.
struct Restore {
    first: StagedRun,
    /// Every page an append target loaded; only the latest of a snapshot target.
    pages: Vec<StagedRun>,
    /// How many later pages a chain from the first page may load, and how many it has.
    want: usize,
    taken: usize,
    /// Whether the run out is a snapshot's one jump to the cursor of its kept page.
    jump: bool,
}

impl Restore {
    fn bytes(&self) -> usize {
        self.pages
            .iter()
            .fold(self.first.bytes, |sum, run| sum.saturating_add(run.bytes))
    }
}

/// What a target holds beyond its first page. The results live in the scheduler's page cache.
#[derive(Default)]
pub(super) struct TargetPages {
    /// The effective input of the first page the pages belong to.
    base: Option<Arc<str>>,
    offer: Option<Arc<str>>,
    kept: Vec<KeptEntry>,
    pub(super) pending: Option<PendingPage>,
    last: Option<LastRun>,
    /// The later pages loaded since the first page, evicted and replaced ones too.
    depth: usize,
    /// Set exactly while a catch-up run is queued or running.
    restore: Option<Box<Restore>>,
}

impl TargetPages {
    /// A first page published under `base`: the later pages go, and its own `page` is the offer.
    /// Returns the IDs of the pages dropped.
    pub(super) fn first_page(
        &mut self,
        base: Option<Arc<str>>,
        page: Option<&ResultPage>,
    ) -> Vec<u64> {
        self.base = base;
        self.offer = page.and_then(ResultPage::offer).cloned();
        self.last = None;
        self.depth = 0;
        self.restore = None;
        self.drain()
    }

    /// Forgets everything and returns the IDs of the kept pages.
    pub(super) fn clear(&mut self) -> Vec<u64> {
        self.base = None;
        self.offer = None;
        self.pending = None;
        self.last = None;
        self.depth = 0;
        self.restore = None;
        self.drain()
    }

    /// The IDs of every kept page, whatever first page they belong to.
    pub(super) fn kept_ids(&self) -> Vec<u64> {
        self.kept.iter().map(|entry| entry.result_id).collect()
    }

    fn drain(&mut self) -> Vec<u64> {
        self.kept.drain(..).map(|entry| entry.result_id).collect()
    }

    pub(super) fn check(
        &self,
        base: Option<&Arc<str>>,
        mode: PagingMode,
        cursor: &str,
    ) -> Result<(), PageRefusal> {
        if self.base.as_ref() != base || self.offer.as_deref() != Some(cursor) {
            return Err(PageRefusal::NotOffered);
        }
        if mode == PagingMode::Append && self.kept.len() >= PAGES_MAX {
            return Err(PageRefusal::Full);
        }
        Ok(())
    }

    pub(super) fn admit(&mut self, page: PendingPage) {
        self.pending = Some(page);
    }

    /// Drops the pending page, and a catch-up with it. Returns whether there was one.
    pub(super) fn cancel_pending(&mut self) -> bool {
        self.restore = None;
        self.pending.take().is_some()
    }

    fn staged_bytes(&self) -> usize {
        self.restore.as_ref().map_or(0, |restore| restore.bytes())
    }

    /// Whether the pending page is a background refresh's.
    pub(super) fn restoring(&self) -> bool {
        self.restore.is_some()
    }

    /// The event the refresh now catching up was admitted for.
    pub(super) fn restore_trigger(&self) -> Option<&TriggerEvent> {
        self.restore.as_ref()?.first.slot.trigger.as_ref()
    }

    pub(super) fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// The pending page, while the target is still where it was when the page was admitted.
    pub(super) fn live(&self, generation: u64, input: Option<&Arc<str>>) -> Option<&PendingPage> {
        self.pending.as_ref().filter(|page| {
            page.target_generation == generation && Some(&page.target_input) == input
        })
    }

    /// A later page published: append keeps it after the others, snapshot replaces them. Returns
    /// the IDs of the pages replaced.
    pub(super) fn later_page(
        &mut self,
        mode: PagingMode,
        cursor: Arc<str>,
        result_id: u64,
        generation: u64,
        page: Option<&ResultPage>,
    ) -> Vec<u64> {
        let replaced = match mode {
            PagingMode::Append => Vec::new(),
            PagingMode::Snapshot => self.drain(),
        };
        self.kept.push(KeptEntry {
            cursor,
            result_id,
            generation,
        });
        self.offer = page.and_then(ResultPage::offer).cloned();
        self.depth += 1;
        replaced
    }

    /// A page run ended: nothing is pending, and this is its record.
    pub(super) fn finish(&mut self, last: LastRun) {
        self.pending = None;
        self.last = Some(last);
    }

    pub(super) fn offer(&self, base: Option<&Arc<str>>) -> Option<&str> {
        if self.base.as_ref() == base {
            self.offer.as_deref()
        } else {
            None
        }
    }

    pub(super) fn kept(&self, base: Option<&Arc<str>>) -> &[KeptEntry] {
        if self.base.as_ref() == base {
            &self.kept
        } else {
            &[]
        }
    }

    pub(super) fn last(&self) -> Option<&LastRun> {
        self.last.as_ref()
    }
}

/// Where a page run that a client asked for stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageRunState {
    /// The run is still queued or running.
    Pending,
    /// The run published the page with this result ID.
    Published(u64),
    /// The run failed, with the code and message of its record.
    Failed { code: String, message: String },
    /// The target moved on before the run finished, or the run was dropped.
    Superseded,
}

/// Why a request for a later page was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageRefusal {
    Evaluation(RefreshRefusal),
    Input(SelectionReadRefusal),
    /// The panel declares no paging.
    NotPaged,
    /// The target has a run queued, deferred or running.
    Busy,
    /// The cursor isn't the one the target's latest page offered.
    NotOffered,
    /// An append target already keeps [`PAGES_MAX`] later pages.
    Full,
    Exhausted,
}

/// A kept later page. `result` is `None` once the page cache has evicted it.
pub struct KeptPage<'a> {
    pub cursor: &'a str,
    pub result_id: u64,
    pub result: Option<&'a LastGood>,
}

impl Scheduler {
    /// Asks for the later page at `cursor`, which must be the target's offer. The run is a jump
    /// with the target's own selection; the answer carries the page's generation.
    pub fn request_page(
        &mut self,
        space: &SpaceId,
        panel: &str,
        audience: Audience,
        cursor: &str,
        now: Millis,
    ) -> Result<Refreshed, PageRefusal> {
        let key = (space.clone(), panel.to_owned());
        let entry = self.refreshable(&key).map_err(PageRefusal::Evaluation)?;
        let launch = entry
            .eval
            .as_ref()
            .and_then(|eval| eval.launch.as_ref())
            .filter(|launch| launch.on_request())
            .ok_or(PageRefusal::NotPaged)?;
        let mode = paging_of(&launch.descriptor)
            .ok_or(PageRefusal::NotPaged)?
            .mode;
        let audience = match (entry.dependent, audience) {
            (false, Audience::Shared | Audience::Client(_)) => Audience::Shared,
            (false, Audience::Explicit) => {
                return Err(PageRefusal::Input(SelectionReadRefusal::InvalidInput))
            }
            (true, Audience::Shared) => {
                return Err(PageRefusal::Evaluation(
                    RefreshRefusal::FollowedInputRequired,
                ))
            }
            (true, Audience::Client(connection)) => {
                self.current_client_target(space, panel, connection)
                    .map_err(PageRefusal::Input)?;
                Audience::Client(connection)
            }
            (true, Audience::Explicit) => {
                if self.selection_bindings(space).is_none() {
                    return Err(PageRefusal::Input(SelectionReadRefusal::NotReady));
                }
                if !entry
                    .explicit
                    .as_ref()
                    .is_some_and(|target| target.eligible)
                {
                    return Err(PageRefusal::Input(SelectionReadRefusal::Gone));
                }
                Audience::Explicit
            }
        };
        let target = entry
            .target(audience)
            .ok_or(PageRefusal::Input(SelectionReadRefusal::Gone))?;
        if !target.idle() {
            return Err(PageRefusal::Busy);
        }
        let eval = entry
            .eval
            .as_ref()
            .ok_or(PageRefusal::Input(SelectionReadRefusal::NotReady))?;
        let base = target
            .effective_input
            .clone()
            .ok_or(PageRefusal::Input(SelectionReadRefusal::InvalidInput))?;
        let first = effective_input(eval, entry.revision, target.selection.as_ref(), None);
        if first.as_ref() != Some(&base) {
            return Err(PageRefusal::Input(SelectionReadRefusal::NotReady));
        }
        target.pages.check(Some(&base), mode, cursor)?;
        let input = effective_input(
            eval,
            entry.revision,
            target.selection.as_ref(),
            Some(cursor),
        )
        .ok_or(PageRefusal::Input(SelectionReadRefusal::NotReady))?;
        let revision = entry.revision;
        let target_key = TargetKey {
            panel: key,
            audience,
        };
        let generation =
            self.admit_page(&target_key, Arc::from(cursor), input, Priority::Jump, false)?;
        self.pump(now);
        Ok(Refreshed {
            panel: target_key.panel.1,
            revision,
            generation,
        })
    }

    /// Queues the page run at `priority`. It leaves the target's generation, interval deadline,
    /// draw and trigger alone.
    fn admit_page(
        &mut self,
        key: &TargetKey,
        cursor: Arc<str>,
        input: Arc<str>,
        priority: Priority,
        automatic: bool,
    ) -> Result<u64, PageRefusal> {
        let Some(stamp) = checked_id(&mut self.next_stamp) else {
            self.exhausted("queue stamp");
            return Err(PageRefusal::Exhausted);
        };
        let generation = self.allocate_generation().ok_or(PageRefusal::Exhausted)?;
        let target = self
            .target_mut(key)
            .ok_or(PageRefusal::Input(SelectionReadRefusal::Gone))?;
        let target_input = target
            .effective_input
            .clone()
            .ok_or(PageRefusal::Input(SelectionReadRefusal::InvalidInput))?;
        let target_generation = target.generation;
        target.pages.admit(PendingPage {
            cursor,
            input,
            generation,
            target_generation,
            target_input,
        });
        target.queued = Some(priority);
        target.deferred = None;
        target.stamp = stamp;
        target.automatic = automatic;
        self.queue[priority.index()].insert(stamp, key.clone());
        self.overflow();
        self.note_target(key);
        Ok(generation)
    }

    /// Takes a first page that a background refresh of a target with later pages came to, and
    /// starts loading those pages again. Gives the reply back when it publishes as it is.
    pub(super) fn start_restore(
        &mut self,
        slot: RunSlot,
        completion: ValidatedScheduledCompletion,
        replied_at: Millis,
    ) -> Option<(RunSlot, ValidatedScheduledCompletion)> {
        if !slot.automatic
            || slot.page.is_some()
            || slot.key.audience == Audience::Explicit
            || completion.result.outcome == RunOutcome::Failed
            || self.details.entries.contains_key(&slot.key.panel)
            || !self.app_connected()
        {
            return Some((slot, completion));
        }
        let pages = self.target(&slot.key).map(|target| &target.pages);
        let (Some(pages), Some(mode), Some(offer)) = (
            pages.filter(|pages| pages.depth > 0 && pages.base == slot.effective_input),
            paging_of(&slot.descriptor).map(|paging| paging.mode),
            completion.page.as_ref().and_then(ResultPage::offer),
        ) else {
            return Some((slot, completion));
        };
        let jump = match mode {
            PagingMode::Append => None,
            PagingMode::Snapshot => pages.kept.last().map(|entry| Arc::clone(&entry.cursor)),
        };
        let want = pages.depth.min(RESTORE_PAGES_MAX);
        let is_jump = jump.is_some();
        let cursor = jump.unwrap_or_else(|| Arc::clone(offer));
        let first = StagedRun::new(slot, completion);
        if !self.has_staging_room(first.bytes) {
            let mut result = first.completion.result;
            result.message = Some(NO_ROOM.to_owned());
            self.fail_restore(&first.slot, result, replied_at);
            return None;
        }
        let restore = Box::new(Restore {
            first,
            pages: Vec::new(),
            want,
            taken: 0,
            jump: is_jump,
        });
        self.continue_restore(restore, cursor, replied_at);
        None
    }

    /// A catch-up run's reply: stages its page, then runs the next one or publishes them all.
    pub(super) fn step_restore(
        &mut self,
        slot: RunSlot,
        completion: ValidatedScheduledCompletion,
        replied_at: Millis,
        now: Millis,
        publication: Option<&mut PublicationContext<'_>>,
    ) {
        let Some(mut restore) = self
            .target_mut(&slot.key)
            .and_then(|target| target.pages.restore.take())
        else {
            return;
        };
        if completion.result.outcome == RunOutcome::Failed {
            // A snapshot's cursor may not outlive a refresh, so a refused jump follows the
            // new first page's own chain.
            let chain = restore
                .first
                .completion
                .page
                .as_ref()
                .and_then(ResultPage::offer)
                .filter(|offer| restore.jump && slot.page.as_ref() != Some(*offer))
                .map(Arc::clone);
            match chain {
                Some(cursor) => {
                    restore.jump = false;
                    self.continue_restore(restore, cursor, replied_at);
                }
                None => self.fail_restore(&restore.first.slot, completion.result, replied_at),
            }
            return;
        }
        let next = completion
            .page
            .as_ref()
            .and_then(ResultPage::offer)
            .filter(|_| !restore.jump && restore.taken + 1 < restore.want)
            .map(Arc::clone);
        restore.taken += 1;
        if paging_of(&slot.descriptor).is_some_and(|paging| paging.mode == PagingMode::Snapshot) {
            restore.pages.clear();
        }
        let run = StagedRun::new(slot, completion);
        if restore.pages.len() >= self.selection.pages.limits().max_entries
            || !self.has_staging_room(restore.bytes().saturating_add(run.bytes))
        {
            let mut result = run.completion.result;
            result.message = Some(NO_ROOM.to_owned());
            self.fail_restore(&restore.first.slot, result, replied_at);
            return;
        }
        restore.pages.push(run);
        match next {
            Some(cursor) => self.continue_restore(restore, cursor, replied_at),
            None => self.publish_restore(*restore, now, publication),
        }
    }

    /// What every target's catch-up holds. It is read off the targets, so whatever drops a
    /// catch-up frees its share.
    fn staged_bytes(&self) -> usize {
        self.spaces
            .values()
            .flat_map(|space| space.panels.values())
            .flat_map(|panel| {
                std::iter::once(&panel.shared)
                    .chain(panel.clients.values())
                    .chain(&panel.explicit)
            })
            .fold(0, |sum, target| {
                sum.saturating_add(target.pages.staged_bytes())
            })
    }

    /// Whether `bytes` more fit beside the other targets' staged results, within the page
    /// cache's byte limit. So what one refresh stages also fits in that cache whole.
    fn has_staging_room(&self, bytes: usize) -> bool {
        self.staged_bytes()
            .checked_add(bytes)
            .is_some_and(|total| total <= self.selection.pages.limits().max_bytes)
    }

    /// Queues the catch-up run at `cursor`, at the first page's priority and as automatic work.
    fn continue_restore(&mut self, restore: Box<Restore>, cursor: Arc<str>, at: Millis) {
        let key = restore.first.slot.key.clone();
        let priority = restore.first.slot.priority;
        let input = self.panel(&key.panel).and_then(|panel| {
            effective_input(
                panel.eval.as_ref()?,
                panel.revision,
                panel.target(key.audience)?.selection.as_ref(),
                Some(&cursor),
            )
        });
        let Some(target) = self.target_mut(&key) else {
            return;
        };
        target.pages.restore = Some(restore);
        if input
            .and_then(|input| self.admit_page(&key, cursor, input, priority, true).ok())
            .is_some()
        {
            return;
        }
        let Some(restore) = self
            .target_mut(&key)
            .and_then(|target| target.pages.restore.take())
        else {
            return;
        };
        let first = restore.first;
        let mut result = first.completion.result;
        result.message = Some("the next page could not be queued".to_owned());
        self.fail_restore(&first.slot, result, at);
    }

    /// Records the refresh as failed over the old pages, which stay as they are.
    fn fail_restore(&mut self, first: &RunSlot, page: ScheduledResult, at: Millis) {
        if let Some(target) = self.target_mut(&first.key) {
            target.pages.cancel_pending();
        }
        let result = failed_completion(
            page.finished_unix_ms,
            LATER_PAGE_FAILED,
            page.message.as_deref().unwrap_or_default(),
        );
        self.finish_validated_reply(first, result, at);
    }

    /// Installs a staged refresh: the first page, then each later page, with one finish time.
    fn publish_restore(
        &mut self,
        restore: Restore,
        now: Millis,
        mut publication: Option<&mut PublicationContext<'_>>,
    ) {
        let Restore {
            first,
            pages,
            taken,
            jump,
            ..
        } = restore;
        let key = first.slot.key.clone();
        let Some(target) = self.target_mut(&key) else {
            return;
        };
        // A jump stands for every page loaded before it.
        let depth = if jump { target.pages.depth } else { taken };
        target.pages.cancel_pending();
        let StagedRun {
            slot, completion, ..
        } = first;
        let headroom = self
            .next_result_id
            .checked_add(1 + pages.len() as u64)
            .is_some();
        if !headroom {
            self.exhausted("result ID");
        }
        let published =
            headroom && self.publish_staged(&slot, &completion, now, publication.as_deref_mut());
        if !published {
            let result = failed_completion(
                completion.result.finished_unix_ms,
                "result_unavailable",
                "the scheduled result could not be retained and published",
            );
            self.finish_validated_reply(&slot, result, now);
            return;
        }
        // Staging held no more than the page cache keeps at once, so it takes every page and
        // none of them evicts another.
        for page in pages {
            self.publish_staged(
                &page.slot,
                &page.completion,
                now,
                publication.as_deref_mut(),
            );
        }
        if let Some(target) = self.target_mut(&key) {
            target.pages.depth = depth;
        }
        self.finish_validated_reply(&slot, completion.result, now);
    }

    fn publish_staged(
        &mut self,
        slot: &RunSlot,
        completion: &ValidatedScheduledCompletion,
        now: Millis,
        publication: Option<&mut PublicationContext<'_>>,
    ) -> bool {
        let mut good = last_good(&slot.ran(), &completion.result, now);
        good.row_refs = completion.row_refs.clone();
        good.row_titles = completion.row_titles.clone();
        attach_changes(&mut good, completion.changes.clone());
        self.publish_validated(
            slot,
            good,
            &completion.result,
            completion.refreshed.as_ref(),
            completion.page.as_ref(),
            now,
            publication,
        )
    }

    /// A catch-up whose space nothing uses any more starts over from its first page, with its
    /// trigger, once the space is used again.
    pub(super) fn restart_restore(&mut self, key: &TargetKey) {
        let Some(restore) = self
            .target(key)
            .and_then(|target| target.pages.restore.as_ref())
        else {
            return;
        };
        let priority = restore.first.slot.priority;
        let trigger = restore.first.slot.trigger.clone();
        self.admit(key, priority, Cause::Automatic);
        if let Some(target) = self.target_mut(key) {
            target.trigger = trigger;
        }
    }

    /// Keeps a later page's result in the page cache and in its target's list. Returns whether
    /// the cache took it; the caller records `result_unavailable` otherwise.
    pub(super) fn publish_page(
        &mut self,
        slot: &super::RunSlot,
        cursor: &Arc<str>,
        good: LastGood,
        result: &ScheduledResult,
        page: Option<&ResultPage>,
        next: u64,
    ) -> bool {
        let (space, panel) = &slot.key.panel;
        let Some(input) = slot.effective_input.as_ref() else {
            return false;
        };
        let id = good.result_id;
        let generation = good.generation;
        let finished_at = good.finished_at;
        let retained_bytes = good.retained_bytes();
        let mode = paging_of(&slot.descriptor).map_or(PagingMode::Append, |paging| paging.mode);
        // A snapshot takes its predecessor's place: the plan counts that page as gone, so making
        // room never evicts another target's page for it, and a refused page keeps it.
        let superseded = match mode {
            PagingMode::Append => Vec::new(),
            PagingMode::Snapshot => self
                .target(&slot.key)
                .map(|target| target.pages.kept_ids())
                .unwrap_or_default(),
        };
        let Some(admission) = self.selection.pages.prepare_replacing(
            space.clone(),
            panel.clone(),
            input.to_string(),
            RetainedResult {
                result_id: id,
                finished_at,
                outcome: if result.outcome == super::RunOutcome::Partial {
                    RetainedOutcome::Partial
                } else {
                    RetainedOutcome::Ok
                },
                value: good,
            },
            retained_bytes,
            &superseded,
        ) else {
            return false;
        };
        // No view draws a later page, so what the cache evicts withdraws nothing: a kept entry
        // whose result is gone reads as gone.
        admission.commit();
        self.next_result_id = next;
        let replaced = self
            .target_mut(&slot.key)
            .map(|target| {
                target
                    .pages
                    .later_page(mode, Arc::clone(cursor), id, generation, page)
            })
            .unwrap_or_default();
        self.selection.pages.remove(space, panel, &replaced);
        true
    }

    /// A first page published under `base`: drops the target's later pages and their results.
    pub(super) fn discard_pages(
        &mut self,
        key: &TargetKey,
        base: Option<Arc<str>>,
        page: Option<&ResultPage>,
    ) {
        let ids = self
            .target_mut(key)
            .map(|target| target.pages.first_page(base, page))
            .unwrap_or_default();
        self.selection
            .pages
            .remove(&key.panel.0, &key.panel.1, &ids);
    }

    /// Forgets a target's pages, kept and pending; a missing target changes nothing. A dropped
    /// pending page is a page end, and dropped kept pages change what the target announces.
    pub(super) fn drop_pages(&mut self, key: &TargetKey) {
        let (ids, pending) = self
            .target_mut(key)
            .map(|target| {
                let pending = target.pages.has_pending();
                (target.pages.clear(), pending)
            })
            .unwrap_or_default();
        self.selection
            .pages
            .remove(&key.panel.0, &key.panel.1, &ids);
        if pending {
            self.page_ends.insert(key.panel.0.clone());
        }
        if pending || !ids.is_empty() {
            self.note_target(key);
        }
    }

    /// The target a read of `audience` means: an independent panel's is its shared one.
    fn paged_target(
        &self,
        space: &SpaceId,
        panel: &str,
        audience: Audience,
    ) -> Option<&TargetState> {
        let key = (space.clone(), panel.to_owned());
        if let Some(detail) = self.details.entries.get(&key) {
            if audience != Audience::Client(detail.owner) {
                return None;
            }
            return detail.panel.target(audience);
        }
        let entry = self.spaces.get(space)?.panels.get(panel)?;
        if entry.dependent {
            match audience {
                Audience::Shared => None,
                audience => entry.target(audience),
            }
        } else {
            Some(&entry.shared)
        }
    }

    /// The cursor the target may ask for next.
    pub fn page_offer(&self, space: &SpaceId, panel: &str, audience: Audience) -> Option<&str> {
        let target = self.paged_target(space, panel, audience)?;
        target.pages.offer(target.effective_input.as_ref())
    }

    /// The target's kept later pages, in order.
    pub fn kept_pages(
        &self,
        space: &SpaceId,
        panel: &str,
        audience: Audience,
    ) -> Vec<KeptPage<'_>> {
        let Some(target) = self.paged_target(space, panel, audience) else {
            return Vec::new();
        };
        target
            .pages
            .kept(target.effective_input.as_ref())
            .iter()
            .map(|entry| KeptPage {
                cursor: &entry.cursor,
                result_id: entry.result_id,
                result: self
                    .selection
                    .pages
                    .get_by_id(space, panel, entry.result_id)
                    .map(|hit| &hit.value),
            })
            .collect()
    }

    /// The kept page with this result ID, if the page cache still holds it.
    pub fn kept_page(
        &self,
        space: &SpaceId,
        panel: &str,
        audience: Audience,
        result_id: u64,
    ) -> Option<&LastGood> {
        self.kept_pages(space, panel, audience)
            .into_iter()
            .find(|page| page.result_id == result_id)
            .and_then(|page| page.result)
    }

    /// Where the page run admitted with `generation` stands, for the target `audience` reads.
    /// The order matters: a kept entry with the generation reads `Published` before the target's
    /// last page run is checked, so a page this ask published still reads so after another
    /// connection's run on the same shared target has ended.
    pub fn page_run(
        &self,
        space: &SpaceId,
        panel: &str,
        audience: Audience,
        generation: u64,
    ) -> PageRunState {
        let Some(target) = self.paged_target(space, panel, audience) else {
            return PageRunState::Superseded;
        };
        if let Some(pending) = target
            .pages
            .pending
            .as_ref()
            .filter(|pending| pending.generation == generation)
        {
            let live = target
                .live_page()
                .is_some_and(|live| live.generation == pending.generation);
            return if live {
                PageRunState::Pending
            } else {
                PageRunState::Superseded
            };
        }
        if let Some(entry) = target
            .pages
            .kept(target.effective_input.as_ref())
            .iter()
            .find(|entry| entry.generation == generation)
        {
            return PageRunState::Published(entry.result_id);
        }
        match target.pages.last() {
            Some(last) if last.generation == generation && last.outcome == RunOutcome::Failed => {
                PageRunState::Failed {
                    code: last.code.clone().unwrap_or_else(|| "failed".to_owned()),
                    message: last.message.clone().unwrap_or_default(),
                }
            }
            _ => PageRunState::Superseded,
        }
    }

    /// How the target's last later-page run ended.
    pub fn last_page_run(
        &self,
        space: &SpaceId,
        panel: &str,
        audience: Audience,
    ) -> Option<&LastRun> {
        self.paged_target(space, panel, audience)?.pages.last()
    }

    #[cfg(feature = "test-support")]
    pub fn run_input(&self, ticket: super::RunTicket) -> Option<Arc<str>> {
        self.running.get(&ticket)?.effective_input.clone()
    }

    #[cfg(feature = "test-support")]
    pub fn staged_page_bytes(&self) -> usize {
        self.staged_bytes()
    }

    #[cfg(feature = "test-support")]
    pub fn page_cache_ids(&self, space: &SpaceId, panel: &str) -> Vec<u64> {
        self.selection.pages.ids_at(space, panel)
    }
}
