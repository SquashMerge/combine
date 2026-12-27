//! Bounded retention for dependent results. The caller supplies canonical inputs, completed
//! results and their IDs; the cache knows nothing about which view a result was computed for.

use std::collections::BTreeMap;

use crate::model::{Millis, SpaceId};

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 256;
const ENTRY_OVERHEAD: usize = 256;

/// Per-cache caps, which may be lowered from the production defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependentCacheLimits {
    pub max_bytes: usize,
    pub max_entries: usize,
}

impl Default for DependentCacheLimits {
    fn default() -> Self {
        Self {
            max_bytes: MAX_BYTES,
            max_entries: MAX_ENTRIES,
        }
    }
}

/// Only results that can be drawn are retained, not failed attempts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetainedOutcome {
    Ok,
    Partial,
}

pub struct RetainedResult<T> {
    pub result_id: u64,
    pub finished_at: Millis,
    pub outcome: RetainedOutcome,
    /// The caller's result.
    pub value: T,
}

struct Entry<T> {
    space: SpaceId,
    panel: String,
    canonical_input: String,
    result: RetainedResult<T>,
    bytes: usize,
}

impl<T> Entry<T> {
    fn at_panel(&self, space: &SpaceId, panel: &str) -> bool {
        self.space == *space && self.panel == panel
    }
}

pub struct DependentCache<T> {
    limits: DependentCacheLimits,
    accounted_bytes: usize,
    // IDs are unique for the caller's lifetime. Full-input searches scan at most MAX_ENTRIES
    // entries, so they don't need a second copy of the keys.
    by_id: BTreeMap<u64, Entry<T>>,
}

impl<T: AsRef<str>> DependentCache<T> {
    pub fn new(limits: DependentCacheLimits) -> Self {
        Self {
            limits: DependentCacheLimits {
                max_bytes: limits.max_bytes.min(MAX_BYTES),
                max_entries: limits.max_entries.min(MAX_ENTRIES),
            },
            accounted_bytes: 0,
            by_id: BTreeMap::new(),
        }
    }

    pub(super) fn limits(&self) -> DependentCacheLimits {
        self.limits
    }

    /// What an entry is charged against the byte limit: its result, its key and a fixed
    /// overhead. `None` when the sum overflows.
    pub(super) fn charge(
        space: &SpaceId,
        panel: &str,
        canonical_input: &str,
        retained_bytes: usize,
    ) -> Option<usize> {
        retained_bytes
            .checked_add(canonical_input.len())?
            .checked_add(space.0.len())?
            .checked_add(panel.len())?
            .checked_add(ENTRY_OVERHEAD)
    }

    /// Looks up an exact retained result. The input must be the full canonical effective input.
    pub fn get(
        &self,
        space: &SpaceId,
        panel: &str,
        canonical_input: &str,
        result_id: u64,
    ) -> Option<&RetainedResult<T>> {
        self.by_id
            .get(&result_id)
            .filter(|entry| {
                entry.at_panel(space, panel) && entry.canonical_input == canonical_input
            })
            .map(|entry| &entry.result)
    }

    /// Reads an ID in this panel without matching the input. The caller must first check that
    /// the current live view names the ID; it can still draw a result from its previous input.
    pub fn get_by_id(
        &self,
        space: &SpaceId,
        panel: &str,
        result_id: u64,
    ) -> Option<&RetainedResult<T>> {
        self.by_id
            .get(&result_id)
            .filter(|entry| entry.at_panel(space, panel))
            .map(|entry| &entry.result)
    }

    /// Every result kept for a space.
    pub fn of_space<'a>(&'a self, space: &'a SpaceId) -> impl Iterator<Item = &'a T> {
        self.by_id
            .values()
            .filter(move |entry| entry.space == *space)
            .map(|entry| &entry.result.value)
    }

    /// Newest completion for an exact input, then highest ID. A read does not change eviction
    /// order or freshness.
    pub fn newest(
        &self,
        space: &SpaceId,
        panel: &str,
        canonical_input: &str,
    ) -> Option<&RetainedResult<T>> {
        self.by_id
            .values()
            .filter(|entry| {
                entry.at_panel(space, panel) && entry.canonical_input == canonical_input
            })
            .map(|entry| &entry.result)
            .max_by_key(|result| (result.finished_at, result.result_id))
    }

    /// Drops the panel's retained results, returning their IDs so the caller can withdraw views.
    pub fn purge_panel(&mut self, space: &SpaceId, panel: &str) -> Vec<u64> {
        let mut purged = Vec::new();
        self.by_id.retain(|&id, entry| {
            if entry.at_panel(space, panel) {
                self.accounted_bytes = self.accounted_bytes.saturating_sub(entry.bytes);
                purged.push(id);
                false
            } else {
                true
            }
        });
        purged
    }

    /// Drops the listed IDs held at this panel and lowers the accounted bytes. IDs held elsewhere
    /// or not held at all are left alone.
    pub(super) fn remove(&mut self, space: &SpaceId, panel: &str, ids: &[u64]) {
        for id in ids {
            if self
                .by_id
                .get(id)
                .is_some_and(|entry| entry.at_panel(space, panel))
            {
                if let Some(entry) = self.by_id.remove(id) {
                    self.accounted_bytes = self.accounted_bytes.saturating_sub(entry.bytes);
                }
            }
        }
    }

    /// The IDs held at this panel, ascending.
    #[cfg(feature = "test-support")]
    pub fn ids_at(&self, space: &SpaceId, panel: &str) -> Vec<u64> {
        self.by_id
            .iter()
            .filter(|(_, entry)| entry.at_panel(space, panel))
            .map(|(&id, _)| id)
            .collect()
    }

    /// Plans admission without changing the cache. The exclusive borrow keeps the plan valid
    /// until commit, and dropping it preserves all held results.
    #[cfg(feature = "test-support")]
    pub fn prepare(
        &mut self,
        space: SpaceId,
        panel: String,
        canonical_input: String,
        result: RetainedResult<T>,
    ) -> Option<PreparedDependentResult<'_, T>> {
        let output_bytes = result.value.as_ref().len();
        self.prepare_sized(space, panel, canonical_input, result, output_bytes)
    }

    /// Exercises the same admission path with a size too large to allocate.
    #[cfg(feature = "test-support")]
    pub fn prepare_with_size_for_test(
        &mut self,
        space: SpaceId,
        panel: String,
        canonical_input: String,
        result: RetainedResult<T>,
        output_bytes: usize,
    ) -> Option<PreparedDependentResult<'_, T>> {
        self.prepare_sized(space, panel, canonical_input, result, output_bytes)
    }

    pub(super) fn prepare_sized(
        &mut self,
        space: SpaceId,
        panel: String,
        canonical_input: String,
        result: RetainedResult<T>,
        retained_bytes: usize,
    ) -> Option<PreparedDependentResult<'_, T>> {
        self.prepare_replacing(space, panel, canonical_input, result, retained_bytes, &[])
    }

    /// Plans admission of a result that replaces `superseded`, the IDs it takes the place of at
    /// this panel: they leave the cache only when the plan commits, and the plan counts them as
    /// gone, so they never make room by evicting anything else. IDs held elsewhere or not held at
    /// all are ignored. Dropping the plan keeps them.
    pub(super) fn prepare_replacing(
        &mut self,
        space: SpaceId,
        panel: String,
        canonical_input: String,
        result: RetainedResult<T>,
        retained_bytes: usize,
        superseded: &[u64],
    ) -> Option<PreparedDependentResult<'_, T>> {
        let bytes = Self::charge(&space, &panel, &canonical_input, retained_bytes)?;
        let remaining_bytes = self.limits.max_bytes.checked_sub(bytes)?;
        let remaining_entries = self.limits.max_entries.checked_sub(1)?;
        if self.by_id.contains_key(&result.result_id) {
            return None;
        }

        let mut replaced = Vec::new();
        let mut kept_bytes = self.accounted_bytes;
        for id in superseded {
            if let Some(entry) = self
                .by_id
                .get(id)
                .filter(|entry| entry.at_panel(&space, &panel) && !replaced.contains(id))
            {
                kept_bytes = kept_bytes.saturating_sub(entry.bytes);
                replaced.push(*id);
            }
        }
        let held = self.by_id.len() - replaced.len();
        let mut evicted = Vec::new();
        if kept_bytes > remaining_bytes || held > remaining_entries {
            let mut oldest: Vec<_> = self
                .by_id
                .iter()
                .filter(|(id, _)| !replaced.contains(*id))
                .map(|(&id, entry)| (entry.result.finished_at, id, entry.bytes))
                .collect();
            oldest.sort_unstable();
            for (_, id, bytes) in oldest {
                kept_bytes = kept_bytes.saturating_sub(bytes);
                evicted.push(id);
                if kept_bytes <= remaining_bytes && held - evicted.len() <= remaining_entries {
                    break;
                }
            }
        }

        let accounted_bytes = kept_bytes.checked_add(bytes)?;
        Some(PreparedDependentResult {
            cache: self,
            entry: Entry {
                space,
                panel,
                canonical_input,
                result,
                bytes,
            },
            evicted,
            replaced,
            accounted_bytes,
        })
    }
}

pub struct PreparedDependentResult<'a, T> {
    cache: &'a mut DependentCache<T>,
    entry: Entry<T>,
    evicted: Vec<u64>,
    /// The superseded IDs the result replaces, removed on commit and not reported as evicted.
    replaced: Vec<u64>,
    accounted_bytes: usize,
}

impl<T> PreparedDependentResult<'_, T> {
    /// Keeps the prepared result, drops the results it replaces, and returns the IDs evicted,
    /// oldest first.
    pub fn commit(self) -> Vec<u64> {
        for id in self.evicted.iter().chain(&self.replaced) {
            self.cache.by_id.remove(id);
        }
        self.cache
            .by_id
            .insert(self.entry.result.result_id, self.entry);
        self.cache.accounted_bytes = self.accounted_bytes;
        self.evicted
    }
}
