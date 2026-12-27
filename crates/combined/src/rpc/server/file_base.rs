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

/// The longest a request waits for its space's settings.json to be read.
const SETTINGS_WAIT: Millis = Millis(5_000);

/// A `get_file_base` that waits for git.
pub(super) struct BaseCall {
    conn: ConnectionId,
    get: GetFileBase,
    /// When it stops waiting for the settings, once it has waited for them.
    settled_by: Option<Millis>,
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
    /// The space's setting names nothing to compare the file with.
    Setting(FollowedPath, String),
    /// The space's settings are being read, so what to compare the file with isn't known.
    Unsettled(FollowedPath),
}

impl Server {
    pub(super) fn get_file_base(&mut self, conn: ConnectionId, get: GetFileBase) {
        if self.file_bases_held(conn) >= FILE_BASES_MAX {
            let why = format!("too many files asked for; the limit is {FILE_BASES_MAX}");
            return self.refuse_request(conn, get.request, ErrorCode::InvalidRequest, why);
        }
        let call = BaseCall {
            conn,
            get,
            settled_by: None,
        };
        self.place_base(call, self.clock.now());
    }

    /// Queues the request for git, holds it while the space's settings are read, or answers it.
    fn place_base(&mut self, mut call: BaseCall, now: Millis) {
        match self.base_target(&call) {
            Ok(_) => self.order_base(call),
            Err(NoLook::Unsettled(path)) => {
                let until = Millis(now.0.saturating_add(SETTINGS_WAIT.0));
                // Set once, so settings that change again and again can't hold it for good.
                if *call.settled_by.get_or_insert(until) > now {
                    self.local.unsettled_bases.push(call);
                } else {
                    self.answer_unlooked(&call, NoLook::Unsettled(path));
                }
            }
            Err(why) => self.answer_unlooked(&call, why),
        }
    }

    /// When the first request held for its space's settings stops waiting.
    pub(super) fn unsettled_until(&self) -> Option<Millis> {
        let held = self.local.unsettled_bases.iter();
        held.filter_map(|call| call.settled_by).min()
    }

    /// The `get_file_base` requests of `conn` that git hasn't answered.
    pub(super) fn file_bases_held(&self, conn: ConnectionId) -> usize {
        let queued = self.local.bases.values();
        let calls = queued.chain(&self.local.unsettled_bases);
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
        if self.scheduler.settings_reading(&space) {
            return Err(NoLook::Unsettled(path));
        }
        match self.scheduler.changes_base(&space) {
            Ok(base) => Ok(BaseTarget { path, base }),
            Err(why) => Err(NoLook::Setting(path, why)),
        }
    }

    fn answer_unlooked(&mut self, call: &BaseCall, why: NoLook) {
        match why {
            NoLook::Refused(code, message) => {
                self.refuse_request(call.conn, call.get.request, code, message);
            }
            NoLook::Setting(path, message) => {
                self.answer_base(call, problem(call, &path, None, "invalid_params", message));
            }
            NoLook::Unsettled(path) => {
                let why = "The space's settings are still being read.".to_owned();
                self.answer_base(call, problem(call, &path, None, "settings_unread", why));
            }
        }
    }

    fn answer_base(&mut self, call: &BaseCall, answer: FileBase) {
        self.queue_panel_out(call.conn, PanelOut::Answer(DaemonMessage::FileBase(answer)));
    }

    /// Queues the held requests whose space's settings have been read. Takes from git the ones
    /// whose settings are being read again, and answers the ones about nothing any more. A
    /// connection that has gone hears nothing.
    pub(super) fn sort_bases(&mut self, now: Millis) {
        let astray: Vec<BaseTicket> = self
            .local
            .bases
            .iter()
            .filter(|(_, call)| self.base_target(call).is_err())
            .map(|(ticket, _)| *ticket)
            .collect();
        // They came before the ones held already.
        let mut calls = Vec::new();
        for ticket in astray {
            self.local.jobs.withdraw_base(ticket);
            calls.extend(self.local.bases.remove(&ticket));
        }
        calls.append(&mut self.local.unsettled_bases);
        for call in calls {
            self.place_base(call, now);
        }
        let layouts = &self.layouts;
        self.local
            .base_failures
            .retain(|space, _| !layouts.subscribers(space).is_empty());
    }

    /// Runs git for the request `base`, which [`Server::sort_bases`] has just passed.
    pub(super) fn look_at_base(&mut self, ticket: JobTicket, base: BaseTicket, now: Millis) {
        if self.local.snippets.contains_key(&base) {
            return self.look_at_snippet(ticket, base, now);
        }
        if self.local.worktrees.contains_key(&base) {
            return self.look_at_worktrees(ticket, base, now);
        }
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
            Ok(target) if target == look.target => {}
            // The panel shows another file, or the space has or may have another base: look
            // again.
            _ => return self.place_base(call, now),
        }
        let space = SpaceId(call.get.space.clone());
        let request = call.get.request;
        match look.result {
            Ok(found) => {
                self.local.base_failures.remove(&space);
                match file_base_reply(request, &look.target.path, found, call.get.from.as_ref()) {
                    Ok(answer) => self.answer_base(&call, answer),
                    Err(why) => {
                        let why = why.to_owned();
                        self.refuse_request(call.conn, request, ErrorCode::InvalidRequest, why);
                    }
                }
            }
            Err(error) => {
                let base = look.target.base.map(|base| base.as_str().to_owned());
                let answer = problem(
                    &call,
                    &look.target.path,
                    base,
                    "changes_failed",
                    error.to_string(),
                );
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

fn problem(
    call: &BaseCall,
    path: &FollowedPath,
    base: Option<String>,
    code: &str,
    message: String,
) -> FileBase {
    FileBase {
        request: call.get.request,
        path: path.as_str().to_owned(),
        base,
        commit: None,
        result: FileBaseResult::Problem {
            code: code.to_owned(),
            message,
        },
    }
}
