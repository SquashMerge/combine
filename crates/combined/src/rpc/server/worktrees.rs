//! The worktree menu of a local changes panel: the list of the repository's worktrees, how many
//! files differ in one, and the choice of one. The git that answers runs in the lane of the local
//! changes panels (`local_changes.rs`): a list and a choice take turns with the looks at single
//! files, and a count runs while nothing else waits. Of the answers only the times are kept, for
//! the order of the next list.

use std::sync::Arc;

use combine_protocol::{
    ChooseWorktree, CountWorktree, DaemonMessage, ErrorCode, ListWorktrees, PanelState, RequestId,
    WorktreeChosen, WorktreeChosenResult, WorktreeCount, WorktreeCountResult,
    Worktrees as WireWorktrees, WorktreesResult,
};

use super::local_changes::{log_failure, LocalDone};
use super::{ClientPanelCall, ClientPanelKind, ConnectionId, Deferred, PanelOut, Server};
use crate::core::{
    is_changes_reference, is_worktree_path, panel_error_code, BaseTicket, CountFate, CountTicket,
    JobTicket, PanelApiError,
};
use crate::model::{
    ChangesCount, ChangesError, ChangesTarget, Millis, PanelBody, SpaceId, Worktrees,
};

/// The most `list_worktrees` and `choose_worktree` requests a connection may have unanswered.
const CALLS_MAX: usize = 8;
/// The most panels a connection may have files counted for at once.
const COUNTS_MAX: usize = 4;

/// A request that waits for its turn with git.
pub(super) struct WorktreeCall {
    conn: ConnectionId,
    request: RequestId,
    space: SpaceId,
    /// The panel and the worktree chosen for it; `None` for a list.
    choice: Option<(String, String)>,
}

/// A count that waits for its turn, or runs.
pub(super) struct CountCall {
    conn: ConnectionId,
    request: RequestId,
    space: SpaceId,
    panel: String,
    path: String,
    /// The files are counted too, and not only the time looked up.
    files: bool,
}

/// What git said to a [`WorktreeCall`].
pub(super) enum Found {
    List(Result<Worktrees, ChangesError>),
    /// The worktree's path as git lists it, `None` for the one the space's folder is in.
    Choice(Result<Option<String>, ChangesError>),
}

type Refusal = (ErrorCode, String);

fn code_and_message(error: &ChangesError) -> (String, String) {
    ("changes_failed".to_owned(), error.to_string())
}

impl Server {
    pub(super) fn list_worktrees(&mut self, conn: ConnectionId, list: ListWorktrees) {
        self.call_worktrees(WorktreeCall {
            conn,
            request: list.request,
            space: SpaceId(list.space),
            choice: None,
        });
    }

    pub(super) fn choose_worktree(&mut self, conn: ConnectionId, choose: ChooseWorktree) {
        let space = SpaceId(choose.space);
        if let Some(path) = choose.path {
            return self.call_worktrees(WorktreeCall {
                conn,
                request: choose.request,
                space,
                choice: Some((choose.panel, path)),
            });
        }
        // The space's folder needs no look.
        if let Err((code, why)) = self.worktree_call_allowed(conn, &space, Some(&choose.panel)) {
            return self.refuse_request(conn, choose.request, code, why);
        }
        self.show_worktree(conn, choose.request, space, choose.panel, None);
    }

    fn call_worktrees(&mut self, call: WorktreeCall) {
        let panel = call.choice.as_ref().map(|(panel, _)| panel.as_str());
        if let Err((code, why)) = self.worktree_call_allowed(call.conn, &call.space, panel) {
            return self.refuse_request(call.conn, call.request, code, why);
        }
        self.local.next_base += 1;
        let ticket = BaseTicket(self.local.next_base);
        self.local.jobs.order_base(ticket);
        self.local.worktrees.insert(ticket, call);
    }

    pub(super) fn count_worktree(&mut self, conn: ConnectionId, count: CountWorktree) {
        let CountWorktree {
            request,
            space,
            panel,
            path,
            files,
        } = count;
        let space = SpaceId(space);
        if let Err((code, why)) = self.worktrees_allowed(conn, &space, Some(&panel)) {
            return self.refuse_request(conn, request, code, why);
        }
        let counts = self.local.counts.iter();
        let before = counts
            .filter(|(_, call)| (call.conn, &call.space, &call.panel) == (conn, &space, &panel))
            .map(|(ticket, _)| *ticket)
            .next();
        if let Some(call) = before.and_then(|ticket| self.withdraw_count(ticket)) {
            self.answer_count(&call, WorktreeCountResult::Stopped);
        }
        let call = CountCall {
            conn,
            request,
            space,
            panel,
            path: path.clone().unwrap_or_default(),
            files,
        };
        if path.is_none() {
            return self.answer_count(&call, WorktreeCountResult::Stopped);
        }
        let counts = self.local.counts.values();
        if counts.filter(|held| held.conn == conn).count() >= COUNTS_MAX {
            let why = format!("too many panels count worktrees; the limit is {COUNTS_MAX}");
            return self.refuse_request(conn, request, ErrorCode::InvalidRequest, why);
        }
        self.local.next_base += 1;
        let ticket = CountTicket(self.local.next_base);
        self.local.jobs.order_count(ticket);
        self.local.counts.insert(ticket, call);
    }

    /// The worktree requests of `conn` that are still unanswered.
    pub(super) fn worktree_calls_held(&self, conn: ConnectionId) -> usize {
        let calls = self.local.worktrees.values().map(|call| call.conn);
        let counts = self.local.counts.values().map(|call| call.conn);
        calls.chain(counts).filter(|held| *held == conn).count()
    }

    /// [`Server::worktrees_allowed`] for one more list or choice. A choice counts until it is
    /// answered, also while it waits for the panel store.
    fn worktree_call_allowed(
        &self,
        conn: ConnectionId,
        space: &SpaceId,
        panel: Option<&str>,
    ) -> Result<(), Refusal> {
        let is_choice = |call: &ClientPanelCall| {
            call.conn == conn && matches!(call.kind, ClientPanelKind::ShowWorktree { .. })
        };
        let with_git = self.local.worktrees.values();
        let with_git = with_git.filter(|held| held.conn == conn).count();
        let waiting = self.panel_deferred.iter();
        let waiting =
            waiting.filter(|item| matches!(item, Deferred::Client(call) if is_choice(call)));
        let stored = self.client_answers.iter();
        let stored = stored.filter(|answer| is_choice(&answer.call));
        if with_git + waiting.count() + stored.count() >= CALLS_MAX {
            let why = format!("too many worktree requests; the limit is {CALLS_MAX}");
            return Err((ErrorCode::InvalidRequest, why));
        }
        self.worktrees_allowed(conn, space, panel)
    }

    /// Only the app, about the space it watches and a local changes panel that is there.
    pub(super) fn worktrees_allowed(
        &self,
        conn: ConnectionId,
        space: &SpaceId,
        panel: Option<&str>,
    ) -> Result<(), Refusal> {
        let refused = |why: String| (ErrorCode::InvalidRequest, why);
        let from_panels = |error: PanelApiError| (panel_error_code(&error), error.to_string());
        let agent = |state: &super::ConnState| state.mcp.is_some();
        if self.conns.get(&conn).is_none_or(agent) {
            return Err(refused("only the app can ask for worktrees".to_owned()));
        }
        if !self.terminals.space_listed(space) {
            return Err(from_panels(PanelApiError::UnknownSpace));
        }
        if self.layouts.watched(conn) != Some(space) {
            let why = "the connection isn't watching that space".to_owned();
            return Err(refused(why));
        }
        let Some(panel) = panel else {
            return Ok(());
        };
        let (view, _) = self.panels.get(space, panel).map_err(from_panels)?;
        if view.state == PanelState::Removed {
            return Err(from_panels(PanelApiError::Removed { id: view.id }));
        }
        match view.file.body {
            PanelBody::Plugin(file) if is_changes_reference(&file.reference) => Ok(()),
            _ => Err(refused(format!(
                "the panel {} shows no local changes",
                view.id
            ))),
        }
    }

    fn withdraw_count(&mut self, ticket: CountTicket) -> Option<CountCall> {
        self.local.jobs.withdraw_count(ticket);
        self.local.counts.remove(&ticket)
    }

    fn answer_count(&mut self, call: &CountCall, result: WorktreeCountResult) {
        let answer = WorktreeCount {
            request: call.request,
            result,
        };
        self.queue_panel_out(
            call.conn,
            PanelOut::Answer(DaemonMessage::WorktreeCount(answer)),
        );
    }

    /// Takes from git the requests about nothing any more: their connection has gone or watches
    /// another space, or their panel was closed.
    pub(super) fn sort_worktrees(&mut self) {
        let calls = self.local.worktrees.iter();
        let astray: Vec<_> = calls
            .filter_map(|(ticket, call)| {
                let panel = call.choice.as_ref().map(|(panel, _)| panel.as_str());
                let allowed = self.worktrees_allowed(call.conn, &call.space, panel);
                Some((*ticket, allowed.err()?))
            })
            .collect();
        for (ticket, (code, why)) in astray {
            self.local.jobs.withdraw_base(ticket);
            if let Some(call) = self.local.worktrees.remove(&ticket) {
                self.refuse_request(call.conn, call.request, code, why);
            }
        }
        let counts = self.local.counts.iter();
        let astray: Vec<_> = counts
            .filter_map(|(ticket, call)| {
                let allowed = self.worktrees_allowed(call.conn, &call.space, Some(&call.panel));
                Some((*ticket, allowed.err()?))
            })
            .collect();
        for (ticket, (code, why)) in astray {
            if let Some(call) = self.withdraw_count(ticket) {
                self.refuse_request(call.conn, call.request, code, why);
            }
        }
    }

    /// Runs git for the request `turn`, which [`Server::sort_worktrees`] has just passed.
    pub(super) fn look_at_worktrees(&mut self, ticket: JobTicket, turn: BaseTicket, now: Millis) {
        let Some(call) = self.local.worktrees.get(&turn) else {
            self.local.jobs.base_finished(ticket);
            return;
        };
        let space = call.space.0.clone();
        let chosen = call.choice.as_ref().map(|(_, path)| path.clone());
        let cancel = self.local.started(ticket, now);
        let port = Arc::clone(&self.local.port);
        let done = self.local.done.clone();
        tokio::task::spawn_blocking(move || {
            let found = match chosen {
                None => Found::List(port.worktrees(&space, &cancel)),
                Some(path) => Found::Choice(port.worktree(&space, &path, &cancel)),
            };
            let _ = done.send(LocalDone::Worktrees { ticket, found });
        });
    }

    pub(super) fn worktrees_looked(&mut self, ticket: JobTicket, found: Found, now: Millis) {
        let took = self.local.ended(ticket, now);
        let wanted = self.local.jobs.base_finished(ticket);
        let Some(call) = wanted.and_then(|turn| self.local.worktrees.remove(&turn)) else {
            return;
        };
        let (Found::List(Err(error)) | Found::Choice(Err(error))) = &found else {
            return self.worktrees_found(call, found);
        };
        log_failure(&call.space, error, took);
        self.worktrees_found(call, found);
    }

    fn worktrees_found(&mut self, call: WorktreeCall, found: Found) {
        let request = call.request;
        let answer = match (found, call.choice) {
            (Found::Choice(Ok(Some(path))), _) if !is_worktree_path(&path) => {
                DaemonMessage::WorktreeChosen(WorktreeChosen {
                    request,
                    result: WorktreeChosenResult::Problem {
                        code: "changes_failed".to_owned(),
                        message: "The path of this worktree is too long to give to an agent."
                            .to_owned(),
                    },
                })
            }
            (Found::Choice(Ok(worktree)), Some((panel, _))) => {
                return self.show_worktree(call.conn, request, call.space, panel, worktree);
            }
            (Found::Choice(Err(error)), _) => {
                let (code, message) = code_and_message(&error);
                DaemonMessage::WorktreeChosen(WorktreeChosen {
                    request,
                    result: WorktreeChosenResult::Problem { code, message },
                })
            }
            (Found::List(Err(error)), _) => {
                let (code, message) = code_and_message(&error);
                DaemonMessage::Worktrees(WireWorktrees {
                    request,
                    result: WorktreesResult::Problem { code, message },
                })
            }
            (Found::List(Ok(list)), _) => DaemonMessage::Worktrees(WireWorktrees {
                request,
                result: self.local.times.list(&call.space, list),
            }),
            // A choice names its panel.
            (Found::Choice(Ok(_)), None) => return,
        };
        self.queue_panel_out(call.conn, PanelOut::Answer(answer));
    }

    /// What a choice came to, once the panel store has nothing left to write: it is in
    /// `panel.json`, or why the picker stays.
    pub(super) fn choice_landed(
        &self,
        space: &SpaceId,
        panel: &str,
        worktree: Option<&str>,
    ) -> WorktreeChosenResult {
        let problem = |message: String| WorktreeChosenResult::Problem {
            code: "changes_failed".to_owned(),
            message,
        };
        match self.panels.worktree_saved(space, panel, worktree) {
            Ok(()) => WorktreeChosenResult::Chosen,
            Err(Some(why)) => problem(why),
            Err(None) => problem(
                "This panel's file was changed elsewhere at the same time, so your choice isn't \
                 kept. Choose again."
                    .to_owned(),
            ),
        }
    }

    /// Hands the choice to the panel store, in its turn with the other panel calls.
    fn show_worktree(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        space: SpaceId,
        panel: String,
        worktree: Option<String>,
    ) {
        self.client_panel_call(ClientPanelCall {
            conn,
            request,
            space,
            panel,
            kind: ClientPanelKind::ShowWorktree { worktree },
        });
    }

    pub(super) fn count_files(&mut self, ticket: JobTicket, count: CountTicket, now: Millis) {
        let Some(call) = self.local.counts.get(&count) else {
            self.local.jobs.count_finished(ticket);
            return;
        };
        let base = match self.scheduler.changes_base(&call.space) {
            Ok(base) => base,
            Err(message) => {
                self.local.jobs.count_finished(ticket);
                if let Some(call) = self.local.counts.remove(&count) {
                    let code = "invalid_params".to_owned();
                    self.answer_count(&call, WorktreeCountResult::Problem { code, message });
                }
                return;
            }
        };
        let space = call.space.0.clone();
        let target = ChangesTarget {
            worktree: Some(call.path.clone()),
            base,
        };
        let files = call.files;
        let cancel = self.local.started(ticket, now);
        let port = Arc::clone(&self.local.port);
        let done = self.local.done.clone();
        tokio::task::spawn_blocking(move || {
            let result = port.count(&space, &target, files, &cancel);
            let _ = done.send(LocalDone::Counted { ticket, result });
        });
    }

    pub(super) fn files_counted(
        &mut self,
        ticket: JobTicket,
        result: Result<ChangesCount, ChangesError>,
        now: Millis,
    ) {
        self.local.ended(ticket, now);
        let CountFate::Answer(count) = self.local.jobs.count_finished(ticket) else {
            return;
        };
        let Some(call) = self.local.counts.remove(&count) else {
            return;
        };
        let result = match result {
            Ok(ChangesCount { files, changed_ms }) => {
                self.local.times.found(&call.space, &call.path, changed_ms);
                WorktreeCountResult::Count { files, changed_ms }
            }
            Err(error) => {
                let (code, message) = code_and_message(&error);
                WorktreeCountResult::Problem { code, message }
            }
        };
        self.answer_count(&call, result);
    }
}
