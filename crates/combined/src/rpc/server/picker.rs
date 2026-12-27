//! The requests of the panel picker and the file picker: `create_and_place`, `open_file`,
//! `list_files` and `save_setting`. The server loop owns the state they touch; this module holds
//! their handlers, and `server.rs` only the hooks that call them.

use std::collections::BTreeMap;
use std::sync::Arc;

use combine_protocol::{
    CreateAndPlace, CreatedBy, DaemonMessage, ErrorCode, ErrorMessage, Files, ListFiles, OpenFile,
    PanelCreated, RequestId, SaveSetting, SettingSaved,
};
use serde_json::Value;

use super::same_file::TurnedCreate;
use super::{ConnectionId, Deferred, PanelOut, PendingCreate, Server, SETTING_SAVES_MAX};
use crate::core::SaveRefusal;
use crate::core::{
    check_setting, followed_path, CreateLanding, OpenLanding, PanelApiError, PanelCreate,
};
use crate::model::{
    valid_param_name, FollowedPath, Lifetime, PanelBody, PluginPanelFile, PluginRef, SpaceId,
    TileId,
};
use crate::ports::FileList;
use crate::rpc::layout_lane::{LayoutQueued, SaveJob, SavedSetting};

/// A `create_and_place` or `open_file` that passed its arrival checks.
pub(super) struct ClientCreateCall {
    conn: ConnectionId,
    request: RequestId,
    space: SpaceId,
    what: Wanted,
    tile: Option<String>,
}

/// What a client asked a panel for.
enum Wanted {
    Plugin {
        file: PluginPanelFile,
        title: Option<String>,
    },
    File(FollowedPath),
}

/// A client create the store has taken, answered at the next idle point, once its file work is
/// done.
pub(super) struct ClientCreateAnswer {
    pub(super) conn: ConnectionId,
    request: RequestId,
    space: SpaceId,
    /// The code and text of a refusal the store gave at once.
    result: Result<ClientPanel, (ErrorCode, String)>,
}

/// The panel a client's request was given.
struct ClientPanel {
    id: String,
    got: Got,
}

enum Got {
    /// A new plugin panel, and the revision the create made it at.
    Plugin { revision: u64 },
    /// The panel of this file: `made` by the request, or there before it.
    File { path: FollowedPath, made: bool },
}

/// A `list_files` whose listing has ended.
pub(super) struct FilesListed {
    conn: ConnectionId,
    request: RequestId,
    space: SpaceId,
    result: Result<FileList, String>,
}

impl ClientCreateCall {
    pub(super) fn conn(&self) -> ConnectionId {
        self.conn
    }

    /// The space and the project file the client opens, if it opens one.
    pub(super) fn file(&mut self) -> Option<(&SpaceId, &mut FollowedPath)> {
        match &mut self.what {
            Wanted::File(path) => Some((&self.space, path)),
            Wanted::Plugin { .. } => None,
        }
    }
}

impl Server {
    #[cfg(all(test, feature = "test-support"))]
    pub(super) fn test_create_for_user(
        &mut self,
        conn: ConnectionId,
        space: SpaceId,
        file: PluginPanelFile,
    ) -> Result<(String, u64), (ErrorCode, String)> {
        self.create_for_user(conn, &space, file, None, Some("main".to_owned()))
    }

    /// Queues an error for a panel request.
    pub(super) fn refuse_request(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        code: ErrorCode,
        message: String,
    ) {
        let error = ErrorMessage {
            code,
            message,
            request: Some(request),
            attachment: None,
        };
        self.queue_panel_out(conn, PanelOut::Error(error));
    }

    /// Whether `conn` may ask for one more panel. A connection may hold `watch_answer_limit` panel
    /// replies at once, and a request past that disconnects it.
    fn admit_client_create(&mut self, conn: ConnectionId) -> bool {
        if self.client_replies_held(conn) >= self.options.watch_answer_limit {
            eprintln!(
                "combined: connection {} has more than {} panel replies unread or waiting; disconnecting",
                conn.0, self.options.watch_answer_limit
            );
            self.driver.core_mut().disconnect(conn, self.clock.now());
            self.remove(conn);
            return false;
        }
        true
    }

    /// Creates a persistent plugin panel for the user and places it. What the request names is
    /// checked on arrival; the rest is checked when it runs.
    pub(super) fn create_and_place(&mut self, conn: ConnectionId, message: CreateAndPlace) {
        if !self.admit_client_create(conn) {
            return;
        }
        let CreateAndPlace {
            request,
            space,
            plugin,
            params,
            title,
            tile,
        } = message;
        let reference = match PluginRef::parse(&plugin) {
            Ok(reference) => reference,
            Err(why) => return self.refuse_request(conn, request, ErrorCode::InvalidRequest, why),
        };
        if params.0.keys().any(|name| !valid_param_name(name)) {
            let why = "params has a name that isn't a parameter name".to_owned();
            return self.refuse_request(conn, request, ErrorCode::InvalidRequest, why);
        }
        let params: BTreeMap<String, Value> = params
            .0
            .into_iter()
            .map(|(name, value)| (name, Value::from(value)))
            .collect();
        self.queue_client_create(ClientCreateCall {
            conn,
            request,
            space: SpaceId(space),
            what: Wanted::Plugin {
                file: PluginPanelFile { reference, params },
                title,
            },
            tile,
        });
    }

    /// Opens a project file in its one panel, for the user, and places it: a panel already in a
    /// tile stays there.
    pub(super) fn open_file(&mut self, conn: ConnectionId, message: OpenFile) {
        if !self.admit_client_create(conn) {
            return;
        }
        let OpenFile {
            request,
            space,
            path,
            tile,
        } = message;
        let path = match followed_path(&space, &path) {
            Ok(path) => path,
            Err(why) => {
                let why = why.to_string();
                return self.refuse_request(conn, request, ErrorCode::InvalidRequest, why);
            }
        };
        self.queue_client_create(ClientCreateCall {
            conn,
            request,
            space: SpaceId(space),
            what: Wanted::File(path),
            tile,
        });
    }

    /// Runs `call` now when the panel lane is idle and no create is parked, and otherwise once
    /// it is.
    fn queue_client_create(&mut self, call: ClientCreateCall) {
        if let Some(Err(why)) = call.tile.as_deref().map(TileId::new) {
            let why = format!("the tile ID isn't valid: {why}");
            return self.refuse_request(call.conn, call.request, ErrorCode::InvalidRequest, why);
        }
        if self.panel_lane_idle() && self.parked_create.is_none() {
            self.run_client_create(call, &[]);
        } else {
            self.panel_deferred.push_back(Deferred::ClientCreate(call));
        }
    }

    /// Runs a create whose turn has come: the lane is idle. The answer waits in
    /// `client_creates` until the create's file work has ended. `known` is as
    /// [`Server::past_file_lookup`] takes it.
    pub(super) fn run_client_create(&mut self, call: ClientCreateCall, known: &[FollowedPath]) {
        let Some(TurnedCreate::Client(call)) =
            self.past_file_lookup(TurnedCreate::Client(call), known)
        else {
            return;
        };
        let ClientCreateCall {
            conn,
            request,
            space,
            what,
            tile,
        } = call;
        let result = match what {
            Wanted::Plugin { file, title } => self
                .create_for_user(conn, &space, file, title, tile)
                .map(|(id, revision)| ClientPanel {
                    id,
                    got: Got::Plugin { revision },
                }),
            Wanted::File(path) => self.open_for_user(conn, &space, path, tile),
        };
        self.client_creates.push(ClientCreateAnswer {
            conn,
            request,
            space,
            result,
        });
        self.pump_panels();
    }

    /// Checks that `conn` may make a panel in `space` now.
    fn check_client_space(
        &self,
        conn: ConnectionId,
        space: &SpaceId,
    ) -> Result<(), (ErrorCode, String)> {
        let listed = self.panels.list(space);
        if let Err(error @ PanelApiError::UnknownSpace) = &listed {
            return Err(refusal_of(error));
        }
        if self.layouts.watched(conn) != Some(space) {
            return Err((ErrorCode::InvalidRequest, NOT_WATCHED.to_owned()));
        }
        listed.map(drop).map_err(|error| refusal_of(&error))
    }

    /// Finds or makes the panel of `path`, and places it. Each refusal is one of the three codes
    /// an `open_file` answers with.
    fn open_for_user(
        &mut self,
        conn: ConnectionId,
        space: &SpaceId,
        path: FollowedPath,
        tile: Option<String>,
    ) -> Result<ClientPanel, (ErrorCode, String)> {
        self.check_client_space(conn, space)?;
        let create = PanelCreate {
            id: None,
            lifetime: Lifetime::Persistent,
            body: PanelBody::File(path.clone()),
            title: None,
            idempotency_key: None,
            created_by: Some(CreatedBy::User),
            placement: tile.clone(),
            content: String::new(),
        };
        let now = self.clock.now();
        let wall_ms = self.wall.now_unix_ms();
        let outcome = self
            .panels
            .create_guarded(
                space,
                create,
                now,
                wall_ms,
                self.driver.core_mut(),
                || Ok(()),
                |_| Ok(()),
            )
            .map_err(|error| refusal_of(&error))?;
        let made = outcome.created;
        let id = outcome.view.id.clone();
        self.place_reopened(space, &outcome.view, tile);
        if made {
            self.removals.push((space.clone(), id.clone()));
        }
        Ok(ClientPanel {
            id,
            got: Got::File { path, made },
        })
    }

    /// The checks of a create and then the create itself. Each refusal is one of the three codes
    /// a `create_and_place` answers with.
    fn create_for_user(
        &mut self,
        conn: ConnectionId,
        space: &SpaceId,
        file: PluginPanelFile,
        title: Option<String>,
        tile: Option<String>,
    ) -> Result<(String, u64), (ErrorCode, String)> {
        self.check_client_space(conn, space)?;
        self.sync_scheduler_space(space);
        let plugin_hash = self
            .scheduler
            .check_place(space, &file)
            .map_err(|refusal| (ErrorCode::InvalidRequest, refusal.message))?;
        let create = PanelCreate {
            id: None,
            lifetime: Lifetime::Persistent,
            body: PanelBody::Plugin(file),
            title,
            idempotency_key: None,
            created_by: Some(CreatedBy::User),
            placement: tile,
            content: String::new(),
        };
        let now = self.clock.now();
        let wall_ms = self.wall.now_unix_ms();
        let selections = &self.selections;
        let scheduler = &self.scheduler;
        let outcome = self
            .panels
            .create_guarded(
                space,
                create,
                now,
                wall_ms,
                self.driver.core_mut(),
                || Ok(()),
                |file| selections.check_create(space, file, scheduler),
            )
            .map_err(|error| refusal_of(&error))?;
        let view = outcome.view;
        if outcome.created {
            self.place(space, &view, false, now);
            self.pending_creates.insert(
                (space.clone(), view.id.clone()),
                PendingCreate {
                    revision: view.revision,
                    agent_plugin_hash: None,
                    user_plugin_hash: Some(plugin_hash),
                },
            );
            self.removals.push((space.clone(), view.id.clone()));
        }
        Ok((view.id, view.revision))
    }

    /// Settles the creates the store has taken and answers those whose client is still
    /// connected. It runs at an idle point, when each create's file work has finished. A create
    /// whose first write failed is withdrawn whether or not its client is still there, and one
    /// that landed keeps its panel. A panel an open found, rather than made, is never withdrawn.
    pub(super) fn answer_client_creates(&mut self) {
        for answer in std::mem::take(&mut self.client_creates) {
            let ClientCreateAnswer {
                conn,
                request,
                space,
                result,
            } = answer;
            let result = result.and_then(|ClientPanel { id, got }| {
                let withdraw = match got {
                    Got::Plugin { revision } => {
                        match self.panels.create_landing(&space, &id, revision) {
                            CreateLanding::Landed => false,
                            CreateLanding::Lost => return Err(not_created()),
                            CreateLanding::Writing => true,
                        }
                    }
                    Got::File { path, made } => {
                        match self.panels.open_landing(&space, &id, &path) {
                            OpenLanding::Landed => false,
                            OpenLanding::Gone => {
                                return Err((ErrorCode::InvalidRequest, OPEN_LOST.to_owned()))
                            }
                            OpenLanding::Writing => made,
                        }
                    }
                };
                if withdraw {
                    // The write failed and waits to be retried: the create is withdrawn, so the
                    // panel doesn't appear, or take an approval, after the refusal.
                    self.pending_creates.remove(&(space.clone(), id.clone()));
                    let now = self.clock.now();
                    let _ = self.panels.remove(&space, &id, now);
                    self.unplace(&space, &id);
                    return Err(not_created());
                }
                Ok(id)
            });
            let out = match result {
                Ok(panel) => PanelOut::Answer(DaemonMessage::PanelCreated(PanelCreated {
                    request,
                    space: space.0,
                    panel,
                })),
                Err((code, message)) => PanelOut::Error(ErrorMessage {
                    code,
                    message,
                    request: Some(request),
                    attachment: None,
                }),
            };
            self.queue_panel_out(conn, out);
        }
    }

    /// Lists the project's Markdown files on a blocking thread, one listing per connection.
    pub(super) fn list_files(&mut self, conn: ConnectionId, message: ListFiles) {
        let ListFiles { request, space } = message;
        let Some(listing) = self.conns.get(&conn).map(|state| state.listing) else {
            return;
        };
        if listing {
            let why = "the project's files are still being listed".to_owned();
            return self.refuse_request(conn, request, ErrorCode::InvalidRequest, why);
        }
        let space = SpaceId(space);
        if !self.terminals.space_listed(&space) {
            let why = PanelApiError::UnknownSpace.to_string();
            return self.refuse_request(conn, request, ErrorCode::UnknownSpace, why);
        }
        if self.layouts.watched(conn) != Some(&space) {
            let why = NOT_WATCHED.to_owned();
            return self.refuse_request(conn, request, ErrorCode::InvalidRequest, why);
        }
        if let Some(state) = self.conns.get_mut(&conn) {
            state.listing = true;
        }
        let files = Arc::clone(&self.project_files);
        let listed = space.clone();
        let task = tokio::task::spawn_blocking(move || files.list_markdown(&listed));
        self.listings.push(Box::pin(async move {
            let result = match task.await {
                Ok(result) => result,
                Err(_) => Err("the listing stopped".to_owned()),
            };
            FilesListed {
                conn,
                request,
                space,
                result,
            }
        }));
    }

    pub(super) fn files_listed(&mut self, done: FilesListed) {
        let FilesListed {
            conn,
            request,
            space,
            result,
        } = done;
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        state.listing = false;
        match result {
            Ok(list) => {
                let files = list.paths.iter().map(|path| path.as_str().to_owned());
                let answer = DaemonMessage::Files(Files {
                    request,
                    space: space.0,
                    files: files.collect(),
                    truncated: list.truncated,
                });
                self.queue_panel_out(conn, PanelOut::Answer(answer));
            }
            Err(why) => self.refuse_request(conn, request, ErrorCode::InvalidRequest, why),
        }
    }

    /// Saves one space setting on the layout lane. The key, the value, the space and the watch
    /// are checked on arrival; the file is read and written, and the value approved, by the lane.
    pub(super) fn save_setting(&mut self, conn: ConnectionId, message: SaveSetting) {
        let SaveSetting {
            request,
            space,
            key,
            value,
            expected,
        } = message;
        let Some(saves) = self.conns.get(&conn).map(|state| state.saves) else {
            return;
        };
        if saves >= SETTING_SAVES_MAX {
            let why = format!("too many setting saves in flight; the limit is {SETTING_SAVES_MAX}");
            return self.refuse_request(conn, request, ErrorCode::InvalidRequest, why);
        }
        let value = Value::from(value);
        if let Err(why) = check_setting(&key, &value) {
            return self.refuse_request(conn, request, ErrorCode::InvalidRequest, why);
        }
        let space = SpaceId(space);
        if !self.terminals.space_listed(&space) {
            let why = PanelApiError::UnknownSpace.to_string();
            return self.refuse_request(conn, request, ErrorCode::UnknownSpace, why);
        }
        if self.layouts.watched(conn) != Some(&space) {
            let why = NOT_WATCHED.to_owned();
            return self.refuse_request(conn, request, ErrorCode::InvalidRequest, why);
        }
        if let Some(state) = self.conns.get_mut(&conn) {
            state.saves += 1;
        }
        let at_ms = self.wall.now_unix_ms();
        self.layout_queue
            .push_back(LayoutQueued::SaveSetting(SaveJob {
                conn,
                request,
                space,
                key,
                value,
                expected: expected.map(Value::from),
                at_ms,
            }));
        self.start_layout_work();
    }

    /// A save ended on the lane. A save that wrote the file tells the scheduler, whether or not
    /// the connection is still there; only its answer goes with the connection.
    pub(super) fn setting_saved_outcome(
        &mut self,
        job: SaveJob,
        outcome: Result<SavedSetting, SaveRefusal>,
    ) {
        let SaveJob {
            conn,
            request,
            space,
            key,
            ..
        } = job;
        if let Some(state) = self.conns.get_mut(&conn) {
            state.saves = state.saves.saturating_sub(1);
        }
        let out = match outcome {
            Ok(saved) => {
                let SavedSetting {
                    settings,
                    hash,
                    approved,
                } = saved;
                let trust = match &approved {
                    Ok(()) => {
                        eprintln!(
                            "combined: trust space={} setting={key} origin=user",
                            space.0
                        );
                        Some(self.host_trust.current())
                    }
                    Err(error) => {
                        eprintln!(
                            "combined: couldn't record the approval of setting {key} in trust.json: {error}; the value was saved but isn't approved"
                        );
                        None
                    }
                };
                self.scheduler.setting_saved(
                    &space,
                    settings,
                    hash,
                    trust,
                    self.clock.now(),
                    self.wall.now_unix_ms(),
                );
                PanelOut::Answer(DaemonMessage::SettingSaved(SettingSaved {
                    request,
                    space: space.0,
                    key,
                    approved: approved.is_ok(),
                }))
            }
            Err(refusal) => {
                let (code, message) = refusal.wire(&key);
                PanelOut::Error(ErrorMessage {
                    code,
                    message,
                    request: Some(request),
                    attachment: None,
                })
            }
        };
        self.queue_panel_out(conn, out);
    }
}

const NOT_WATCHED: &str = "the connection isn't watching that space";
/// The refusal of an open whose panel was closed, removed or given another file meanwhile.
const OPEN_LOST: &str = "the panel was closed or changed while it was being opened";

/// How a `create_and_place` or `open_file` answers a refusal of the store: `panel_limit` and `unknown_space`
/// keep their codes, and every other refusal is an `invalid_request`.
fn refusal_of(error: &PanelApiError) -> (ErrorCode, String) {
    let code = match error {
        PanelApiError::PanelLimit { .. } => ErrorCode::PanelLimit,
        PanelApiError::UnknownSpace => ErrorCode::UnknownSpace,
        _ => ErrorCode::InvalidRequest,
    };
    (code, error.to_string())
}

/// The refusal of a create whose panel never reached its file.
fn not_created() -> (ErrorCode, String) {
    (
        ErrorCode::InvalidRequest,
        "the panel wasn't created: its file couldn't be written, or another panel took its place"
            .to_owned(),
    )
}
