//! The views beside a watched space's local changes: when they run, what the space's watchers are
//! told and who may ask about them.

use std::collections::BTreeMap;

use combine_protocol::{ChangesReviews, ErrorCode};

use super::{ConnState, Server};
use crate::core::{ChangesKey, ConnectionId, Layouts, Scheduler};
use crate::model::{HostSettings, SpaceId};

/// The revision of the view `panel` for a connection that watches the space.
pub(super) fn reviews_target(
    scheduler: &Scheduler,
    layouts: &Layouts,
    conn: ConnectionId,
    space: &SpaceId,
    panel: &str,
) -> Result<u64, (ErrorCode, String)> {
    if layouts.watched(conn) != Some(space) {
        return Err((
            ErrorCode::InvalidRequest,
            "the connection isn't watching that space".to_owned(),
        ));
    }
    scheduler.reviews_revision(space, panel).ok_or_else(|| {
        (
            ErrorCode::UnknownPanel,
            "the space has no such reviews view".to_owned(),
        )
    })
}

/// What `conn` has yet to be told about the views of the space it watches.
pub(super) fn reviews_owed(
    scheduler: &Scheduler,
    layouts: &Layouts,
    settings: Option<&HostSettings>,
    conn: ConnectionId,
    state: &ConnState,
) -> Option<ChangesReviews> {
    if state.watch_unanswered.is_some() {
        return None;
    }
    let sent = state
        .reviews_sent
        .as_ref()
        .filter(|(watch, _)| *watch == state.selected_watch_generation)
        .map(|(_, sent)| sent);
    let current = layouts
        .watched(conn)
        .map(|space| scheduler.reviews(space, settings))
        .filter(shows_something);
    match current {
        Some(current) => (sent != Some(&current)).then_some(current),
        None => sent
            .filter(|sent| shows_something(sent))
            .map(|sent| ChangesReviews {
                space: sent.space.clone(),
                branch: None,
                view: None,
                error: None,
                worktrees: Vec::new(),
            }),
    }
}

fn shows_something(message: &ChangesReviews) -> bool {
    message.view.is_some() || message.error.is_some() || !message.worktrees.is_empty()
}

impl Server {
    /// Runs the views that the watched local changes panels want. True when one was made or
    /// dropped.
    pub(super) fn sync_reviews(&mut self) -> bool {
        let mut watched: BTreeMap<SpaceId, Vec<String>> = BTreeMap::new();
        for (space, panel, _) in self.scheduler.changes_panels() {
            let key = ChangesKey {
                space: space.clone(),
                panel: panel.to_owned(),
            };
            if self.changes_watched(&key) {
                watched.entry(key.space).or_default().push(key.panel);
            }
        }
        self.scheduler
            .sync_reviews(&watched, self.clock.now(), self.wall.now_unix_ms())
    }
}
