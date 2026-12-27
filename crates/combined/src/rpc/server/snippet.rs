//! `get_snippet`: the lines a permalink in a Markdown panel names, from the project's own
//! commits, else from GitHub through the file source the user approved. Its git takes its turn
//! with the local changes panels' (`local_changes.rs`).

use std::collections::BTreeMap;
use std::sync::Arc;

use combine_protocol::{
    DaemonMessage, ErrorCode, GetSnippet, PluginTarget, Renderer, Snippet, SnippetResult,
};

use super::local_changes::{log_failure, LocalDone};
use super::{ConnectionId, PanelOut, Server};
use crate::core::{
    github_failure, github_snippet, panel_error_code, snippet_args, snippet_entry, snippet_plugin,
    snippet_reply, snippet_reply_whole, snippet_unapproved, snippet_unsourced, BaseTicket,
    JobTicket, PanelApiError, FOLLOWED_MAX_BYTES, SNIPPET_SOURCE,
};
use crate::model::{ChangesError, Millis, PanelLinks, Permalink, SpaceId};
use crate::ports::{CliCall, CliError, CliErrorCode, CommitFile};

/// The most `get_snippet` requests a connection may have unanswered.
const SNIPPETS_MAX: usize = 16;

/// How long a call of the file source may take, its wait for a permit included.
const SOURCE_BUDGET_MS: u64 = 15_000;

/// A `get_snippet` that waits for git, or for the file source.
pub(super) struct SnippetCall {
    conn: ConnectionId,
    get: GetSnippet,
    link: Permalink,
}

/// An ended look for a link's file.
pub(super) struct SnippetLook {
    ticket: JobTicket,
    /// The links of the panel's text at a revision, where the look had to read them.
    read: Option<(u64, PanelLinks)>,
    /// `None`: the text read doesn't hold the link, so git wasn't asked.
    result: Option<Result<Looked, ChangesError>>,
}

/// What git found, with the answer it makes: a file can be megabytes, so it is cut into lines
/// off the loop.
enum Looked {
    NoCommit,
    NoFile(Snippet),
    Shown(Snippet),
}

/// The most panels whose links are kept.
const LINKS_PANELS_MAX: usize = 32;

/// The links each panel's text holds, as read at a revision.
#[derive(Default)]
pub(super) struct PanelLinksKept(BTreeMap<(SpaceId, String), (u64, PanelLinks)>);

impl PanelLinksKept {
    fn at(&self, space: &str, panel: &str, revision: u64) -> Option<&PanelLinks> {
        let kept = self.0.get(&(SpaceId(space.to_owned()), panel.to_owned()));
        kept.filter(|(at, _)| *at == revision)
            .map(|(_, links)| links)
    }

    fn keep(&mut self, space: &str, panel: &str, revision: u64, links: PanelLinks) {
        let key = (SpaceId(space.to_owned()), panel.to_owned());
        if self.0.len() >= LINKS_PANELS_MAX && !self.0.contains_key(&key) {
            self.0.pop_first();
        }
        self.0.insert(key, (revision, links));
    }
}

/// What a request the app may make still needs: its panel's text read, at this revision.
type Unread = Option<u64>;

/// An ended call of the file source.
pub(super) struct SnippetFetch {
    key: BaseTicket,
    /// The definition of the entry that was called.
    definition: String,
    /// The reply is read and cut into lines off the loop.
    answer: Result<Snippet, CliError>,
}

impl Server {
    pub(super) fn get_snippet(&mut self, conn: ConnectionId, get: GetSnippet) {
        if self.snippets_held(conn) >= SNIPPETS_MAX {
            let why = format!("too many snippets asked for; the limit is {SNIPPETS_MAX}");
            return self.refuse_request(conn, get.request, ErrorCode::InvalidRequest, why);
        }
        let Some(link) = Permalink::parse(&get.url) else {
            let why = "that is no permalink to lines of a file".to_owned();
            return self.refuse_request(conn, get.request, ErrorCode::InvalidRequest, why);
        };
        let call = SnippetCall { conn, get, link };
        if let Err((code, why)) = self.snippet_allowed(&call) {
            return self.refuse_request(conn, call.get.request, code, why);
        }
        self.order_snippet(call);
    }

    /// Gives `call` its turn with git.
    fn order_snippet(&mut self, call: SnippetCall) {
        self.local.next_base += 1;
        let ticket = BaseTicket(self.local.next_base);
        self.local.jobs.order_base(ticket);
        self.local.snippets.insert(ticket, call);
    }

    /// The `get_snippet` requests of `conn` that are still unanswered.
    pub(super) fn snippets_held(&self, conn: ConnectionId) -> usize {
        let calls = self.local.snippets.values();
        let calls = calls.chain(self.local.fetching.values());
        calls.filter(|call| call.conn == conn).count()
    }

    /// Only the app, about a link a panel of the space it watches holds: so a request can't
    /// name a file that nothing on screen does. A text whose links aren't read yet is read with
    /// the request's turn, and nothing is looked up for a link it doesn't hold.
    fn snippet_allowed(&self, call: &SnippetCall) -> Result<Unread, (ErrorCode, String)> {
        let refused = |why: String| (ErrorCode::InvalidRequest, why);
        let from_panels = |error: PanelApiError| (panel_error_code(&error), error.to_string());
        let space = SpaceId(call.get.space.clone());
        let agent = |state: &super::ConnState| state.mcp.is_some();
        if self.conns.get(&call.conn).is_none_or(agent) {
            return Err(refused("only the app can ask for a snippet".to_owned()));
        }
        if !self.terminals.space_listed(&space) {
            return Err(from_panels(PanelApiError::UnknownSpace));
        }
        if self.layouts.watched(call.conn) != Some(&space) {
            return Err(refused(
                "the connection isn't watching that space".to_owned(),
            ));
        }
        let found = self.panels.get(&space, &call.get.panel);
        let (view, _) = found.map_err(from_panels)?;
        if view.state == combine_protocol::PanelState::Removed {
            return Err(from_panels(PanelApiError::Removed { id: view.id }));
        }
        let not_held = || refused(format!("the panel {} doesn't hold that link", view.id));
        if view.file.body.renderer() != Some(Renderer::Markdown) {
            return Err(not_held());
        }
        let kept = &self.local.links;
        match kept.at(&call.get.space, &call.get.panel, view.revision) {
            Some(links) if links.contains(&call.link) => Ok(None),
            Some(_) => Err(not_held()),
            None => Ok(Some(view.revision)),
        }
    }

    /// Drops the requests about nothing any more, from git's turn and from the file source's
    /// callers. A connection that has gone hears nothing.
    pub(super) fn sort_snippets(&mut self) {
        let held = self.local.snippets.iter().chain(&self.local.fetching);
        let astray: Vec<(BaseTicket, (ErrorCode, String))> = held
            .filter_map(|(ticket, call)| Some((*ticket, self.snippet_allowed(call).err()?)))
            .collect();
        for (ticket, (code, why)) in astray {
            self.local.jobs.withdraw_base(ticket);
            let held = self.local.snippets.remove(&ticket);
            if let Some(call) = held.or_else(|| self.local.fetching.remove(&ticket)) {
                self.refuse_request(call.conn, call.get.request, code, why);
            }
        }
    }

    /// Runs git for the request `snippet`, which [`Server::sort_snippets`] has just passed,
    /// after reading its panel's links if nothing has.
    pub(super) fn look_at_snippet(&mut self, ticket: JobTicket, snippet: BaseTicket, now: Millis) {
        let Some(call) = self.local.snippets.get(&snippet) else {
            self.local.jobs.base_finished(ticket);
            return;
        };
        let (space, commit, path) = (
            call.get.space.clone(),
            call.link.commit.clone(),
            call.link.path.clone(),
        );
        let link = call.link.clone();
        let unread = self.snippet_allowed(call).ok().flatten();
        let text = unread.and_then(|revision| {
            let found = self.panels.get(&SpaceId(space.clone()), &call.get.panel);
            Some((revision, found.ok()?.1.to_owned()))
        });
        let request = call.get.request;
        if text.is_some() {
            self.stats.links_read();
        }
        let cancel = self.local.started(ticket, now);
        let port = Arc::clone(&self.local.port);
        let done = self.local.done.clone();
        tokio::task::spawn_blocking(move || {
            let read = text.map(|(revision, text)| (revision, PanelLinks::read(&text)));
            let held = read.as_ref().is_none_or(|(_, links)| links.contains(&link));
            let result = held.then(|| {
                let found =
                    port.commit_file(&space, &commit, &path, FOLLOWED_MAX_BYTES, &cancel)?;
                Ok(match found {
                    CommitFile::NoCommit => Looked::NoCommit,
                    CommitFile::NoFile => Looked::NoFile(snippet_reply(request, &link, found)),
                    found => Looked::Shown(snippet_reply(request, &link, found)),
                })
            });
            let look = SnippetLook {
                ticket,
                read,
                result,
            };
            let _ = done.send(LocalDone::Snippet(Box::new(look)));
        });
    }

    pub(super) fn snippet_looked(&mut self, look: SnippetLook, now: Millis) {
        let took = self.local.ended(look.ticket, now);
        let Some(snippet) = self.local.jobs.base_finished(look.ticket) else {
            return;
        };
        let Some(call) = self.local.snippets.remove(&snippet) else {
            return;
        };
        if let Some((revision, links)) = look.read {
            let (space, panel) = (&call.get.space, &call.get.panel);
            self.local.links.keep(space, panel, revision, links);
        }
        let request = call.get.request;
        // The panel may have lost the link since; a text saved since is read in another turn.
        match self.snippet_allowed(&call) {
            Err((code, why)) => return self.refuse_request(call.conn, request, code, why),
            Ok(Some(_)) => return self.order_snippet(call),
            Ok(None) => {}
        }
        // The text first read lacked the link, and it was saved with it while that was read.
        let Some(result) = look.result else {
            return self.order_snippet(call);
        };
        let space = SpaceId(call.get.space.clone());
        let looked = match result {
            // A folder with no repository has no commit either.
            Err(ChangesError::NoRepository) => Looked::NoCommit,
            Err(error) => {
                let result = SnippetResult::Problem {
                    code: "changes_failed".to_owned(),
                    message: error.to_string(),
                    target: None,
                };
                // The app asks again at each drawing, so a failure is logged as it begins.
                if self.local.snippet_failures.get(&space) != Some(&error) {
                    log_failure(&space, &error, took);
                    self.local.snippet_failures.insert(space, error);
                }
                return self.answer_snippet(call.conn, Snippet { request, result });
            }
            Ok(looked) => {
                self.local.snippet_failures.remove(&space);
                looked
            }
        };
        let answer = match looked {
            Looked::Shown(answer) => answer,
            Looked::NoCommit => match self.snippet_target(&call) {
                Some(target) => return self.ask_github(call, target),
                None => snippet_unsourced(request),
            },
            Looked::NoFile(answer) => match self.snippet_target(&call) {
                Some(target) => return self.ask_github(call, target),
                None => answer,
            },
        };
        self.answer_snippet(call.conn, answer);
    }

    fn answer_snippet(&mut self, conn: ConnectionId, answer: Snippet) {
        self.queue_panel_out(conn, PanelOut::Answer(DaemonMessage::Snippet(answer)));
    }

    /// The GitHub plugin that could show what the project can't, if one is installed for the
    /// space.
    fn snippet_target(&self, call: &SnippetCall) -> Option<PluginTarget> {
        snippet_plugin(&call.get.space, &self.host_trust.current().plugins)
    }

    /// The definition of the entry the daemon may call now.
    fn snippet_definition(&self) -> Option<String> {
        self.host_settings().as_deref().and_then(snippet_entry)
    }

    /// Calls the file source for `call`, if the user approved the entry the daemon was built
    /// for.
    fn ask_github(&mut self, call: SnippetCall, target: PluginTarget) {
        let Some(definition) = self.snippet_definition() else {
            let answer = snippet_unapproved(call.get.request, target);
            return self.answer_snippet(call.conn, answer);
        };
        self.local.next_base += 1;
        let key = BaseTicket(self.local.next_base);
        let source = CliCall {
            checkout: None,
            space: Some(SpaceId(call.get.space.clone())),
            label: SNIPPET_SOURCE.to_owned(),
            args: Some(snippet_args(&call.link)),
            budget_ms: SOURCE_BUDGET_MS,
        };
        let (request, link) = (call.get.request, call.link.clone());
        self.local.fetching.insert(key, call);
        let sources = Arc::clone(&self.sources);
        let done = self.local.done.clone();
        tokio::task::spawn_blocking(move || {
            let reply = sources.run_pinned(source, &definition, snippet_reply_whole);
            let answer = reply
                .result
                .map(|value| github_snippet(request, &link, &value));
            let fetch = SnippetFetch {
                key,
                definition,
                answer,
            };
            let _ = done.send(LocalDone::Github(Box::new(fetch)));
        });
    }

    pub(super) fn snippet_fetched(&mut self, fetch: SnippetFetch) {
        let Some(call) = self.local.fetching.remove(&fetch.key) else {
            return;
        };
        let request = call.get.request;
        match self.snippet_allowed(&call) {
            Err((code, why)) => return self.refuse_request(call.conn, request, code, why),
            // Saved while the command ran: its links are read in another turn.
            Ok(Some(_)) => return self.order_snippet(call),
            Ok(None) => {}
        }
        // Approval may have been withdrawn, or the plugin removed, while the command ran.
        let answer = match self.snippet_target(&call) {
            None => snippet_unsourced(request),
            Some(target) => match fetch.answer {
                _ if self.snippet_definition() != Some(fetch.definition) => {
                    snippet_unapproved(request, target)
                }
                Ok(shown) => shown,
                Err(error) if error.code == CliErrorCode::NotApproved => {
                    snippet_unapproved(request, target)
                }
                Err(error) => github_failure(request, &error),
            },
        };
        self.answer_snippet(call.conn, answer);
    }
}
