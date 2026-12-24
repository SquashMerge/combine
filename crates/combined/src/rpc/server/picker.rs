//! The panel picker's requests: `create_and_place` and `save_setting`. The server loop owns the
//! state they touch; this module holds their handlers, and `server.rs` only the hooks that call
//! them.

use std::collections::BTreeMap;

use combine_protocol::{
    CreateAndPlace, CreatedBy, DaemonMessage, ErrorCode, ErrorMessage, PanelCreated, RequestId,
    SaveSetting, SettingSaved,
};
use serde_json::Value;

use super::{ConnectionId, Deferred, PanelOut, PendingCreate, Server, SETTING_SAVES_MAX};
use crate::core::SaveRefusal;
use crate::core::{check_setting, CreateLanding, PanelApiError, PanelCreate};
use crate::model::{
    valid_param_name, Lifetime, PanelBody, PluginPanelFile, PluginRef, SpaceId, TileId,
};
use crate::rpc::layout_lane::{LayoutQueued, SaveJob, SavedSetting};

/// A `create_and_place` that passed its arrival checks.
pub(super) struct ClientCreateCall {
    conn: ConnectionId,
    request: RequestId,
    space: SpaceId,
    reference: PluginRef,
    params: BTreeMap<String, Value>,
    title: Option<String>,
    tile: Option<String>,
}

/// A client create the store has taken, answered at the next idle point, once its file work is
/// done.
pub(super) struct ClientCreateAnswer {
    pub(super) conn: ConnectionId,
    request: RequestId,
    space: SpaceId,
    /// The new panel's ID and the revision the create made it at, or the code and text the
    /// create was refused with.
    result: Result<(String, u64), (ErrorCode, String)>,
}

impl ClientCreateCall {
    pub(super) fn conn(&self) -> ConnectionId {
        self.conn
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
        self.create_for_user(ClientCreateCall {
            conn,
            request: RequestId(901),
            space,
            reference: file.reference,
            params: file.params,
            title: None,
            tile: Some("main".to_owned()),
        })
    }

    /// Queues an error for a panel request.
    fn refuse_request(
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

    /// Creates a persistent plugin panel for the user and places it. A connection may hold
    /// `watch_answer_limit` panel replies at once, and a request past that disconnects it. What
    /// the request names is checked on arrival; the rest is checked when it runs, which is now
    /// when the panel lane is idle and no create is parked, and otherwise once it is.
    pub(super) fn create_and_place(&mut self, conn: ConnectionId, message: CreateAndPlace) {
        if self.client_replies_held(conn) >= self.options.watch_answer_limit {
            eprintln!(
                "combined: connection {} has more than {} panel replies unread or waiting; disconnecting",
                conn.0, self.options.watch_answer_limit
            );
            self.driver.core_mut().disconnect(conn, self.clock.now());
            self.remove(conn);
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
        if let Some(Err(why)) = tile.as_deref().map(TileId::new) {
            let why = format!("the tile ID isn't valid: {why}");
            return self.refuse_request(conn, request, ErrorCode::InvalidRequest, why);
        }
        let call = ClientCreateCall {
            conn,
            request,
            space: SpaceId(space),
            reference,
            params: params
                .0
                .into_iter()
                .map(|(name, value)| (name, Value::from(value)))
                .collect(),
            title,
            tile,
        };
        if self.panel_lane_idle() && self.parked_create.is_none() {
            self.run_client_create(call);
        } else {
            self.panel_deferred.push_back(Deferred::ClientCreate(call));
        }
    }

    /// Runs a create whose turn has come: the lane is idle. The answer waits in
    /// `client_creates` until the create's file work has ended.
    pub(super) fn run_client_create(&mut self, call: ClientCreateCall) {
        let (conn, request, space) = (call.conn, call.request, call.space.clone());
        let result = self.create_for_user(call);
        self.client_creates.push(ClientCreateAnswer {
            conn,
            request,
            space,
            result,
        });
        self.pump_panels();
    }

    /// The checks of a create and then the create itself. Each refusal is one of the three codes
    /// a `create_and_place` answers with.
    fn create_for_user(
        &mut self,
        call: ClientCreateCall,
    ) -> Result<(String, u64), (ErrorCode, String)> {
        let ClientCreateCall {
            conn,
            space,
            reference,
            params,
            title,
            tile,
            ..
        } = call;
        if let Err(error @ PanelApiError::UnknownSpace) = self.panels.list(&space) {
            return Err(refusal_of(&error));
        }
        if self.layouts.watched(conn) != Some(&space) {
            return Err((
                ErrorCode::InvalidRequest,
                "the connection isn't watching that space".to_owned(),
            ));
        }
        if let Err(error) = self.panels.list(&space) {
            return Err(refusal_of(&error));
        }
        self.sync_scheduler_space(&space);
        let file = PluginPanelFile { reference, params };
        let plugin_hash = self
            .scheduler
            .check_place(&space, &file)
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
                &space,
                create,
                now,
                wall_ms,
                self.driver.core_mut(),
                || Ok(()),
                |file| selections.check_create(&space, file, scheduler),
            )
            .map_err(|error| refusal_of(&error))?;
        let view = outcome.view;
        if outcome.created {
            self.place(&space, &view, false, now);
            self.pending_creates.insert(
                (space.clone(), view.id.clone()),
                PendingCreate {
                    revision: view.revision,
                    agent_plugin_hash: None,
                    user_plugin_hash: Some(plugin_hash),
                },
            );
            self.removals.push((space, view.id.clone()));
        }
        Ok((view.id, view.revision))
    }

    /// Settles the creates the store has taken and answers those whose client is still
    /// connected. It runs at an idle point, when each create's file work has finished. A create
    /// whose first write failed is withdrawn whether or not its client is still there, and one
    /// that landed keeps its panel.
    pub(super) fn answer_client_creates(&mut self) {
        for answer in std::mem::take(&mut self.client_creates) {
            let ClientCreateAnswer {
                conn,
                request,
                space,
                result,
            } = answer;
            let result = result.and_then(|(panel, revision)| {
                match self.panels.create_landing(&space, &panel, revision) {
                    CreateLanding::Landed => Ok(panel),
                    CreateLanding::Lost => Err(not_created()),
                    CreateLanding::Writing => {
                        // The write failed and waits to be retried: the create is withdrawn, so
                        // the panel doesn't appear, or take an approval, after the refusal.
                        self.pending_creates.remove(&(space.clone(), panel.clone()));
                        let now = self.clock.now();
                        let _ = self.panels.remove(&space, &panel, now);
                        self.unplace(&space, &panel);
                        Err(not_created())
                    }
                }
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
            let why = "the connection isn't watching that space".to_owned();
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

/// How a `create_and_place` answers a refusal of the store: `panel_limit` and `unknown_space`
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
