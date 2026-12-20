//! Later pages of a paged panel (SPEC.md, Loader runs, Later pages): the cursor a target may ask
//! for, the page run that follows, and the kept pages. A later page takes a generation of its own
//! and leaves the target's, so the first page's announcements and interval timer stay as they
//! were. Pure: no I/O.

use std::sync::Arc;

use super::{
    checked_id, effective_input, Audience, LastGood, LastRun, LaunchKind, Millis, PagingMode,
    Priority, RefreshRefusal, Refreshed, ResultPage, RetainedOutcome, RetainedResult, RunOutcome,
    ScheduledResult, Scheduler, SelectionReadRefusal, SpaceId, TargetKey, TargetState,
};
use crate::core::records::paging_of;

/// The most later pages an append target keeps.
pub const PAGES_MAX: usize = 64;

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

/// What a target holds beyond its first page. The results live in the scheduler's page cache.
#[derive(Default)]
pub(super) struct TargetPages {
    /// The effective input of the first page the pages belong to.
    base: Option<Arc<str>>,
    offer: Option<Arc<str>>,
    kept: Vec<KeptEntry>,
    pub(super) pending: Option<PendingPage>,
    last: Option<LastRun>,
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
        self.drain()
    }

    /// Forgets everything and returns the IDs of the kept pages.
    pub(super) fn clear(&mut self) -> Vec<u64> {
        self.base = None;
        self.offer = None;
        self.pending = None;
        self.last = None;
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

    /// Drops the pending page. Returns whether there was one.
    pub(super) fn cancel_pending(&mut self) -> bool {
        self.pending.take().is_some()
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
            .filter(|launch| matches!(launch.kind, LaunchKind::Loader { .. }))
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
        let generation = self.admit_page(&target_key, Arc::from(cursor), input)?;
        self.pump(now);
        Ok(Refreshed {
            panel: target_key.panel.1,
            revision,
            generation,
        })
    }

    /// Queues the page run as a jump. It leaves the target's generation, interval deadline,
    /// draw and trigger alone.
    fn admit_page(
        &mut self,
        key: &TargetKey,
        cursor: Arc<str>,
        input: Arc<str>,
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
        target.queued = Some(Priority::Jump);
        target.deferred = None;
        target.stamp = stamp;
        target.automatic = false;
        self.queue[Priority::Jump.index()].insert(stamp, key.clone());
        self.overflow();
        self.note_target(key);
        Ok(generation)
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
    pub fn page_cache_ids(&self, space: &SpaceId, panel: &str) -> Vec<u64> {
        self.selection.pages.ids_at(space, panel)
    }
}
