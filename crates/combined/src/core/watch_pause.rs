//! Which spaces' watches rest. A space nothing has used for [`WATCH_GRACE`] is paused: the file
//! store stops watching and checking it, and everything the daemon holds of it stays. Its next
//! use resumes it. This only decides; the server does the work.

use std::collections::{BTreeMap, BTreeSet};

use crate::model::{Millis, SpaceId};

/// How long a space stays watched after its last use, so a `cd` away and back changes nothing.
pub const WATCH_GRACE: Millis = Millis(10 * 60 * 1000);

/// What one [`WatchPause::update`] decided.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct WatchChanges {
    /// Watched spaces to stop watching.
    pub pause: Vec<SpaceId>,
    /// Paused spaces that are used again.
    pub resume: Vec<SpaceId>,
}

#[derive(Debug, Default)]
pub struct WatchPause {
    /// Since when each watched space nothing uses has been unused.
    unused: BTreeMap<SpaceId, Millis>,
    paused: BTreeSet<SpaceId>,
    /// When a space of this folder was closed, for [`WATCH_GRACE`] after it.
    closed: BTreeMap<SpaceId, Millis>,
}

impl WatchPause {
    pub fn new() -> WatchPause {
        WatchPause::default()
    }

    /// The spaces that rest now.
    pub fn paused(&self) -> &BTreeSet<SpaceId> {
        &self.paused
    }

    /// The user closed a space of the folder `space`, so nobody is about to come back to it: it
    /// is paused as soon as nothing uses it, if that happens within [`WATCH_GRACE`].
    pub fn closed(&mut self, space: SpaceId, now: Millis) {
        self.closed.insert(space, now);
    }

    /// Takes which spaces are watched (or their watch is being retried) and which are used, and
    /// says what to change. `ready` says whether a space can be paused now; one that can't is
    /// asked about again at the next call, its time still counting.
    pub fn update<'a>(
        &mut self,
        watched: impl IntoIterator<Item = &'a SpaceId>,
        used: &BTreeSet<SpaceId>,
        ready: impl Fn(&SpaceId) -> bool,
        now: Millis,
    ) -> WatchChanges {
        let over = |since: Millis| now >= since.saturating_add(WATCH_GRACE);
        self.closed.retain(|_, at| !over(*at));
        let resume: Vec<SpaceId> = self.paused.intersection(used).cloned().collect();
        self.paused.retain(|space| !used.contains(space));

        let unused: BTreeSet<&SpaceId> = watched
            .into_iter()
            .filter(|space| !used.contains(*space))
            .collect();
        self.unused.retain(|space, _| unused.contains(space));
        let mut pause = Vec::new();
        for space in unused {
            let since = match self.unused.get(space) {
                Some(since) => *since,
                None => {
                    // One paused can be watched again with no use of it: a panel made in it by
                    // the API. Its time starts over.
                    self.paused.remove(space);
                    self.unused.insert(space.clone(), now);
                    now
                }
            };
            if (over(since) || self.closed.contains_key(space)) && ready(space) {
                pause.push(space.clone());
            }
        }
        for space in &pause {
            self.unused.remove(space);
            self.closed.remove(space);
            self.paused.insert(space.clone());
        }
        WatchChanges { pause, resume }
    }
}
