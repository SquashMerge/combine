//! `get_file_base`: the text a file panel's file has at the base commit of its space. The git
//! that answers takes its turn with the local changes panels' (`local_changes.rs`), and nothing
//! of an answer is kept.

use std::sync::Arc;

use combine_protocol::{DaemonMessage, ErrorCode, FileBase, FileBaseResult, GetFileBase};

use super::local_changes::{log_failure, LocalDone};
use super::{ConnectionId, PanelOut, Server};
use crate::core::{
    file_base_reply, panel_error_code, BaseTicket, JobTicket, PanelApiError, FOLLOWED_MAX_BYTES,
};
use crate::model::{BaseName, ChangesError, FollowedPath, Millis, PanelBody, SpaceId};
use crate::ports::FileBase as FoundBase;

/// The most `get_file_base` requests a connection may have unanswered.
const FILE_BASES_MAX: usize = 4;

/// A `get_file_base` that waits for git.
pub(super) struct BaseCall {
    conn: ConnectionId,
    get: GetFileBase,
}

/// The file a request is about, and what it is compared with.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct BaseTarget {
    path: FollowedPath,
    base: Option<BaseName>,
}

/// An ended look at a file.
pub(super) struct BaseLook {
    ticket: JobTicket,
    target: BaseTarget,
    result: Result<FoundBase, ChangesError>,
}

/// Why git isn't asked.
enum NoLook {
    Refused(ErrorCode, String),
    /// The space's setting names nothing to compare with.
    Setting(String),
}

impl Server {
    pub(super) fn get_file_base(&mut self, conn: ConnectionId, get: GetFileBase) {
        if self.file_bases_held(conn) >= FILE_BASES_MAX {
            let why = format!("too many files asked for; the limit is {FILE_BASES_MAX}");
            return self.refuse_request(conn, get.request, ErrorCode::InvalidRequest, why);
        }
        let call = BaseCall { conn, get };
        match self.base_target(&call) {
            Ok(_) => self.order_base(call),
            Err(why) => self.answer_unlooked(&call, why),
        }
    }

    /// The `get_file_base` requests of `conn` that git hasn't answered.
    pub(super) fn file_bases_held(&self, conn: ConnectionId) -> usize {
        let calls = self.local.bases.values();
        calls.filter(|call| call.conn == conn).count()
    }

    fn order_base(&mut self, call: BaseCall) {
        self.local.next_base += 1;
        let ticket = BaseTicket(self.local.next_base);
        self.local.jobs.order_base(ticket);
        self.local.bases.insert(ticket, call);
    }

    /// What the request is about now.
    fn base_target(&self, call: &BaseCall) -> Result<BaseTarget, NoLook> {
        let refused = |why: &str| NoLook::Refused(ErrorCode::InvalidRequest, why.to_owned());
        let from_panels =
            |error: &PanelApiError| NoLook::Refused(panel_error_code(error), error.to_string());
        let space = SpaceId(call.get.space.clone());
        let agent = |state: &super::ConnState| state.mcp.is_some();
        if self.conns.get(&call.conn).is_none_or(agent) {
            return Err(refused("only the app can ask for a file's base"));
        }
        if !self.terminals.space_listed(&space) {
            return Err(from_panels(&PanelApiError::UnknownSpace));
        }
        if self.layouts.watched(call.conn) != Some(&space) {
            return Err(refused("the connection isn't watching that space"));
        }
        let found = self.panels.get(&space, &call.get.panel);
        let (view, _) = found.map_err(|error| from_panels(&error))?;
        if view.state == combine_protocol::PanelState::Removed {
            return Err(from_panels(&PanelApiError::Removed { id: view.id }));
        }
        let PanelBody::File(path) = view.file.body else {
            let why = format!("the panel {} shows no project file", view.id);
            return Err(refused(&why));
        };
        let base = self.scheduler.changes_base(&space);
        Ok(BaseTarget {
            path,
            base: base.map_err(NoLook::Setting)?,
        })
    }

    fn answer_unlooked(&mut self, call: &BaseCall, why: NoLook) {
        match why {
            NoLook::Refused(code, message) => {
                self.refuse_request(call.conn, call.get.request, code, message);
            }
            NoLook::Setting(message) => {
                self.answer_base(call, problem(call, None, "invalid_params", message));
            }
        }
    }

    fn answer_base(&mut self, call: &BaseCall, answer: FileBase) {
        self.queue_panel_out(call.conn, PanelOut::Answer(DaemonMessage::FileBase(answer)));
    }

    /// Answers the requests that are about nothing any more, whose git is then stopped. A
    /// connection that has gone hears nothing.
    pub(super) fn drop_unwanted_bases(&mut self) {
        let unwanted: Vec<_> = self
            .local
            .bases
            .iter()
            .filter_map(|(ticket, call)| Some((*ticket, self.base_target(call).err()?)))
            .collect();
        for (ticket, why) in unwanted {
            self.local.jobs.withdraw_base(ticket);
            if let Some(call) = self.local.bases.remove(&ticket) {
                self.answer_unlooked(&call, why);
            }
        }
    }

    /// Runs git for the request `base`, which [`Server::drop_unwanted_bases`] has just passed.
    pub(super) fn look_at_base(&mut self, ticket: JobTicket, base: BaseTicket, now: Millis) {
        let call = self.local.bases.get(&base);
        let asked = call.and_then(|call| Some((call, self.base_target(call).ok()?)));
        let Some((call, target)) = asked else {
            self.local.jobs.base_finished(ticket);
            return;
        };
        let space = call.get.space.clone();
        // A later part needs the text again, also of a blob the client has the start of.
        let known = call.get.known.clone().filter(|_| call.get.from.is_none());
        let cancel = self.local.started(ticket, now);
        let port = Arc::clone(&self.local.port);
        let done = self.local.done.clone();
        tokio::task::spawn_blocking(move || {
            let result = port.file_base(
                &space,
                &target.path,
                target.base.as_ref(),
                known.as_deref(),
                FOLLOWED_MAX_BYTES,
                &cancel,
            );
            let _ = done.send(LocalDone::Base(Box::new(BaseLook {
                ticket,
                target,
                result,
            })));
        });
    }

    pub(super) fn base_looked(&mut self, look: BaseLook, now: Millis) {
        let took = self.local.ended(look.ticket, now);
        let wanted = self.local.jobs.base_finished(look.ticket);
        let Some(call) = wanted.and_then(|base| self.local.bases.remove(&base)) else {
            return;
        };
        match self.base_target(&call) {
            Err(why) => return self.answer_unlooked(&call, why),
            // The panel shows another file, or the space has another base: look again.
            Ok(target) if target != look.target => return self.order_base(call),
            Ok(_) => {}
        }
        let space = SpaceId(call.get.space.clone());
        let request = call.get.request;
        match look.result {
            Ok(found) => {
                self.local.base_failures.remove(&space);
                match file_base_reply(request, found, call.get.from.as_ref()) {
                    Ok(answer) => self.answer_base(&call, answer),
                    Err(why) => {
                        let why = why.to_owned();
                        self.refuse_request(call.conn, request, ErrorCode::InvalidRequest, why);
                    }
                }
            }
            Err(error) => {
                let base = look.target.base.map(|base| base.as_str().to_owned());
                let answer = problem(&call, base, "changes_failed", error.to_string());
                self.answer_base(&call, answer);
                // The app asks again and again, so a failure is logged as it begins.
                if self.local.base_failures.get(&space) != Some(&error) {
                    log_failure(&space, &error, took);
                    self.local.base_failures.insert(space, error);
                }
            }
        }
    }
}

fn problem(call: &BaseCall, base: Option<String>, code: &str, message: String) -> FileBase {
    FileBase {
        request: call.get.request,
        base,
        commit: None,
        result: FileBaseResult::Problem {
            code: code.to_owned(),
            message,
        },
    }
}
