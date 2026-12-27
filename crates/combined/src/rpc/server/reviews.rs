//! The view beside a watched space's local changes: when it runs, what its watchers are told and
//! who may ask about it.

use std::collections::BTreeSet;

use combine_protocol::{ChangesReviews, ErrorCode};

use super::{ConnState, Server};
use crate::core::{ChangesKey, ConnectionId, Layouts, Scheduler};
use crate::model::{HostSettings, SpaceId};

/// The revision of the space's view for a connection that watches the space.
pub(super) fn reviews_target(
    scheduler: &Scheduler,
    layouts: &Layouts,
    conn: ConnectionId,
    space: &SpaceId,
) -> Result<u64, (ErrorCode, String)> {
    if layouts.watched(conn) != Some(space) {
        return Err((
            ErrorCode::InvalidRequest,
            "the connection isn't watching that space".to_owned(),
        ));
    }
    scheduler.reviews_revision(space).ok_or_else(|| {
        (
            ErrorCode::UnknownPanel,
            "the space has no reviews view".to_owned(),
        )
    })
}

/// What `conn` has yet to be told about the view of the space it watches.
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
        .map(|space| ChangesReviews {
            space: space.0.clone(),
            view: scheduler.reviews_view(space, settings),
            error: scheduler.reviews_error(space),
        })
        .filter(shows_something);
    match current {
        Some(current) => (sent != Some(&current)).then_some(current),
        None => sent
            .filter(|sent| shows_something(sent))
            .map(|sent| ChangesReviews {
                space: sent.space.clone(),
                view: None,
                error: None,
            }),
    }
}

fn shows_something(message: &ChangesReviews) -> bool {
    message.view.is_some() || message.error.is_some()
}

impl Server {
    /// Runs a view while a local changes panel of its space's own folder is watched. True when a
    /// view was made or dropped.
    pub(super) fn sync_reviews(&mut self) -> bool {
        let watched: BTreeSet<SpaceId> = self
            .scheduler
            .changes_panels()
            .filter(|(space, panel, _)| {
                !self.scheduler.shows_another_worktree(space, panel)
                    && self.changes_watched(&ChangesKey {
                        space: (*space).clone(),
                        panel: (*panel).to_owned(),
                    })
            })
            .map(|(space, _, _)| space.clone())
            .collect();
        self.scheduler
            .sync_reviews(&watched, self.clock.now(), self.wall.now_unix_ms())
    }
}
