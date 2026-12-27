//! One panel per file: a create of a file panel whose path no panel has first asks where the
//! path leads. A path in other letters, or through a link, may name a file that a panel shows
//! already, and the create then goes on with that panel's path. The question is file work, so it
//! runs beside the server loop.

use std::sync::Arc;

use futures::FutureExt as _;

use super::picker::ClientCreateCall;
use super::{ConnectionId, Deferred, PanelCall, Server};
use crate::model::{FollowedPath, PanelBody, SpaceId};

/// A create whose turn has come, whoever asked for it.
pub(super) enum TurnedCreate {
    /// Always a [`PanelCall::Create`].
    Agent(PanelCall),
    Client(ClientCreateCall),
}

impl TurnedCreate {
    pub(super) fn conn(&self) -> Option<ConnectionId> {
        match self {
            TurnedCreate::Agent(_) => None,
            TurnedCreate::Client(call) => Some(call.conn()),
        }
    }

    fn file(&mut self) -> Option<(&SpaceId, &mut FollowedPath)> {
        match self {
            TurnedCreate::Agent(PanelCall::Create { space, create, .. }) => {
                match &mut create.body {
                    PanelBody::File(path) => Some((space, path)),
                    PanelBody::Static(_) | PanelBody::Plugin(_) | PanelBody::Web(_) => None,
                }
            }
            TurnedCreate::Agent(_) => None,
            TurnedCreate::Client(call) => call.file(),
        }
    }
}

/// A create whose file was looked for among the paths of the space's file panels.
pub(super) struct FileLookedUp {
    create: TurnedCreate,
    /// The paths it was compared with.
    known: Vec<FollowedPath>,
    /// The one that leads to the same file.
    found: Option<FollowedPath>,
}

impl FileLookedUp {
    pub(super) fn conn(&self) -> Option<ConnectionId> {
        self.create.conn()
    }
}

impl Server {
    /// Answers `create` when it can run now. Otherwise its file is being looked for among the
    /// space's file panels, and it runs afterwards. `known` are the paths it was compared with
    /// already.
    pub(super) fn past_file_lookup(
        &mut self,
        mut create: TurnedCreate,
        known: &[FollowedPath],
    ) -> Option<TurnedCreate> {
        let Some((space, path)) = create.file() else {
            return Some(create);
        };
        let paths = self.panels.file_panel_paths(space);
        if paths.contains(path) || paths.iter().all(|path| known.contains(path)) {
            return Some(create);
        }
        let (space, path) = (space.clone(), path.clone());
        if let Some(state) = create.conn().and_then(|conn| self.conns.get_mut(&conn)) {
            state.file_lookups += 1;
        }
        let files = Arc::clone(&self.project_files);
        let known = paths.clone();
        let task = tokio::task::spawn_blocking(move || files.same_file(&space, &path, &paths));
        self.file_lookups.push(
            async move {
                let found = task.await.unwrap_or_default();
                FileLookedUp {
                    create,
                    known,
                    found,
                }
            }
            .boxed(),
        );
        None
    }

    /// Goes on with a create whose lookup has ended, now or once the lane is idle.
    pub(super) fn file_looked_up(&mut self, done: FileLookedUp) {
        if let Some(conn) = done.conn() {
            // The connection may have left.
            let Some(state) = self.conns.get_mut(&conn) else {
                return;
            };
            state.file_lookups = state.file_lookups.saturating_sub(1);
        }
        if self.panel_lane_idle() && self.parked_create.is_none() {
            self.run_looked_up(done);
        } else {
            self.panel_deferred.push_back(Deferred::LookedUp(done));
        }
    }

    /// Runs a create whose file was looked for. The lane is idle. It looks again when a file
    /// panel was made in between.
    pub(super) fn run_looked_up(&mut self, done: FileLookedUp) {
        let FileLookedUp {
            mut create,
            known,
            found,
        } = done;
        if let (Some(found), Some((_, path))) = (found, create.file()) {
            *path = found;
        }
        match create {
            TurnedCreate::Agent(call) => self.run_agent_create(call, &known),
            TurnedCreate::Client(call) => self.run_client_create(call, &known),
        }
    }
}
