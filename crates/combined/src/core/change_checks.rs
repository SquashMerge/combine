//! When the folder of a watched local changes panel is looked at again. Pure: the caller does the
//! looking and passes the time in.

use std::collections::BTreeMap;

use crate::model::{BaseName, ChangesError, Fingerprint, Millis, SpaceId};

/// The wait after a check that took under [`QUICK_MS`].
const PAUSE_MS: u64 = 2_000;
const QUICK_MS: u64 = 200;
/// A slower check is waited for this many times over, so a folder costs a share of one core.
const COST_TIMES: u64 = 30;
const PAUSE_MAX_MS: u64 = 5 * 60 * 1_000;

/// A panel whose folder is to be looked at.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ChangesKey {
    pub space: SpaceId,
    pub panel: String,
}

/// A look to make, and to answer with [`ChangeChecks::checked`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOrder {
    pub key: ChangesKey,
    pub base: Option<BaseName>,
}

#[derive(Debug, Default)]
struct Watched {
    base: Option<BaseName>,
    /// The panel is being read, so it isn't looked at: a check that found a change then
    /// would have that read's result dropped.
    reading: bool,
    /// When the next look is due; `None` while one is running.
    due: Option<Millis>,
    /// Of the folder as the panel's result shows it. `None` before the first read and after a
    /// failed one, so the next look asks for another.
    shown: Option<Fingerprint>,
    /// The failure the panel shows.
    failure: Option<ChangesError>,
    read_failed: bool,
}

/// The checks of the watched panels. One runs at a time.
#[derive(Debug, Default)]
pub struct ChangeChecks {
    panels: BTreeMap<ChangesKey, Watched>,
    running: Option<ChangesKey>,
}

fn pause(took_ms: u64) -> u64 {
    if took_ms < QUICK_MS {
        PAUSE_MS
    } else {
        took_ms.saturating_mul(COST_TIMES).min(PAUSE_MAX_MS)
    }
}

impl ChangeChecks {
    /// The panels in a layout some client watches, with their base. One new here, or with
    /// another base, is due at once; what is left out is forgotten. A new one comes with the
    /// fingerprint of the read its result is from, when that is still known.
    pub fn watch(
        &mut self,
        panels: impl IntoIterator<Item = (ChangesKey, Option<BaseName>, Option<Fingerprint>)>,
        now: Millis,
    ) {
        let mut kept = BTreeMap::new();
        for (key, base, shown) in panels {
            let watched = self
                .panels
                .remove(&key)
                .filter(|watched| watched.base == base)
                .unwrap_or_else(|| Watched {
                    base,
                    shown,
                    due: Some(now),
                    ..Watched::default()
                });
            kept.insert(key, watched);
        }
        self.panels = kept;
    }

    /// The most overdue look, unless one is running.
    pub fn start(&mut self, now: Millis) -> Option<CheckOrder> {
        if self.running.is_some() {
            return None;
        }
        let (key, watched) = self
            .panels
            .iter_mut()
            .filter(|(_, watched)| !watched.reading && watched.due.is_some_and(|due| due <= now))
            .min_by_key(|(_, watched)| watched.due)?;
        watched.due = None;
        self.running = Some(key.clone());
        Some(CheckOrder {
            key: key.clone(),
            base: watched.base.clone(),
        })
    }

    /// The look of `order` ended after `took_ms`. Answers whether the panel is to be read again.
    pub fn checked(
        &mut self,
        order: &CheckOrder,
        result: Result<Fingerprint, ChangesError>,
        took_ms: u64,
        now: Millis,
    ) -> bool {
        self.running = None;
        let Some(watched) = self
            .panels
            .get_mut(&order.key)
            .filter(|watched| watched.base == order.base)
        else {
            return false;
        };
        let next = Millis(now.0.saturating_add(pause(took_ms)));
        if result == Err(ChangesError::Cancelled) {
            // The panel may have come back since, due at once.
            watched.due.get_or_insert(next);
            return false;
        }
        watched.due = Some(next);
        match result {
            Ok(found) => {
                // A read that failed is tried again whether or not the folder changed.
                let again = watched.read_failed || watched.shown.as_ref() != Some(&found);
                watched.failure = None;
                watched.read_failed = false;
                if again {
                    watched.shown = Some(found);
                }
                again
            }
            Err(error) => {
                let news = watched.failure.as_ref() != Some(&error);
                watched.failure = Some(error);
                watched.shown = None;
                news
            }
        }
    }

    /// A read of the panel began.
    pub fn reading(&mut self, key: &ChangesKey) {
        if let Some(watched) = self.panels.get_mut(key) {
            watched.reading = true;
        }
    }

    /// A read of the panel ended after `took_ms`: with the fingerprint of the look it began
    /// with, or why it failed. The wait before the next look counts from here.
    pub fn read(
        &mut self,
        key: &ChangesKey,
        result: Result<Fingerprint, ChangesError>,
        took_ms: u64,
        now: Millis,
    ) {
        let Some(watched) = self.panels.get_mut(key) else {
            return;
        };
        watched.reading = false;
        if watched.due.is_some() {
            watched.due = Some(Millis(now.0.saturating_add(pause(took_ms))));
        }
        match result {
            Err(ChangesError::Cancelled) => {}
            Ok(fingerprint) => {
                watched.shown = Some(fingerprint);
                watched.failure = None;
                watched.read_failed = false;
            }
            Err(error) => {
                watched.shown = None;
                watched.failure = Some(error);
                watched.read_failed = true;
            }
        }
    }

    /// Whether a client watches the panel.
    pub fn watches(&self, key: &ChangesKey) -> bool {
        self.panels.contains_key(key)
    }

    /// When [`ChangeChecks::start`] next has something.
    pub fn next_deadline(&self) -> Option<Millis> {
        if self.running.is_some() {
            return None;
        }
        self.panels
            .values()
            .filter(|watched| !watched.reading)
            .filter_map(|watched| watched.due)
            .min()
    }
}
