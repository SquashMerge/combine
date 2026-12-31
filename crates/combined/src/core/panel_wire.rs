//! A space's panels and one panel as `panels` and `panel` messages. Pure: it encodes only to measure
//! whether a list fits one frame.

use std::collections::BTreeMap;

use combine_protocol::{
    BasePart, ClosedPanel, DaemonMessage, ErrorCode, ErrorMessage, ExecutionManifest, FileBase,
    FileBaseResult, FollowedFile, GitOperation, ManifestParam, PageAskReason, PageHosts,
    PageSummary, Panel, PanelError, PanelLifetime, PanelPart, PanelPinned, PanelRefresh,
    PanelResult, PanelState, PanelSummary, PanelTypeListing, Panels, ParamListing, ParamSource,
    ParamType, PluginAvailability, PluginEntry, PluginPanel, PluginScope, PluginTarget,
    RefreshKind, Renderer, RequestId, ResultAnnouncement, ResultChanges, ResultJson, ResultMark,
    ScalarValue, SettingsListing, SettingsState, SkippedPanel, SkippedPlugin, Snippet, SnippetFrom,
    SnippetResult, SpacePlugins, StringFormat, WireMessage, MAX_FRAME_LEN,
};

use super::snippet_source::{snippet_answer, SnippetAnswer};
use crate::core::event_projection::parse_topics_param;
use crate::core::page_trust::PageAsk;
use crate::core::panel_file::{frame_len, panel_reply_len};
use crate::core::panel_store::{PanelApiError, PanelList, PanelView};
use crate::core::params::ParamLevel;
use crate::core::plugin_listing::{
    ListedAvailability, ListedPlugin, ListedType, SettingsView, SpaceListing,
};
use crate::core::plugins::{
    chosen_worktree, events_param_schema, is_events_reference, CHANGES_REFERENCE, EVENTS_REFERENCE,
};
use crate::core::records_panel::{records_parts, run_result_descriptor};
use crate::core::scheduler::{AnnouncedResult, LastGood, ManifestView, PanelAnnouncement};
use crate::core::streams::StreamResult;
use crate::core::web_pages::{WebPageStatus, WebPages};
use crate::model::ParamSchema;
use crate::model::{
    cut_json, FollowedPath, HostSettings, Lifetime, Operation, PanelBody, ParamFormat, ParamKind,
    ParamProperty, Permalink, RefreshPolicy, Scope, SpaceId,
};
use crate::ports::{
    BaseVersion, CliError, CliErrorCode, CliValue, CommitFile, FileBase as FoundBase,
};

/// The most lines a snippet shows, and the most characters of each.
const SNIPPET_LINES_MAX: usize = 50;
const SNIPPET_LINE_CHARS_MAX: usize = 500;

/// Why the `from` of a `get_panel` or a `get_file_base` is refused.
pub const PART_REFUSED: &str = "the part doesn't start at a character";
/// The `error` of a `panels` message for a space whose panels aren't read yet.
pub const PANELS_LOADING: &str = "the space's panels are loading";
/// The `reason` of a panel left out of a `panels` message so it fits one frame.
pub const TRIMMED_REASON: &str = "the panel list is larger than one frame; this panel isn't listed";
/// The `reason` of a plugin left out of a `space_plugins` message so it fits one frame.
pub const PLUGINS_TRIMMED_REASON: &str =
    "the plugin list is larger than one frame; this plugin isn't listed";
/// What an `error` says in place of a `space_plugins` message that can't be framed at all.
pub const PLUGINS_UNFRAMEABLE: &str = "the plugin list is larger than one frame";

/// What a `panels` message's `error` says when closed panels were left out to fit one frame.
pub const CLOSED_TRIMMED: &str =
    "the panel list is larger than one frame; some closed panels aren't listed";
/// What a `panels` message's `error` says when skipped folders were left out to fit one frame.
pub const SKIPPED_TRIMMED: &str =
    "the panel list is larger than one frame; some skipped folders aren't listed";

/// The entry `panels` lists for `view`; `error` is set only while a static panel is `failed`, and
/// `lifetime` is always the view's. A plugin panel is listed with renderer `records`, and with its
/// state, error and `plugin` from `announcement`, the scheduler's view of it: while the scheduler
/// doesn't know the panel yet it is `validating`, with only its reference.
pub fn panel_summary(view: &PanelView, announcement: Option<&PanelAnnouncement>) -> PanelSummary {
    summary(view, announcement, None, None)
}

fn summary(
    view: &PanelView,
    announcement: Option<&PanelAnnouncement>,
    settings: Option<&HostSettings>,
    page: Option<&WebPageStatus>,
) -> PanelSummary {
    let mut summary = summary_of(view, announcement, settings, page);
    if let Some(plugin) = &mut summary.plugin {
        plugin.worktree = shown_worktree(&view.file.body, announcement).map(Box::new);
        plugin.topics = shown_topics(&view.file.body).map(Box::new);
    }
    summary
}

fn summary_of(
    view: &PanelView,
    announcement: Option<&PanelAnnouncement>,
    settings: Option<&HostSettings>,
    page: Option<&WebPageStatus>,
) -> PanelSummary {
    let (state, error, plugin) = match &view.file.body {
        PanelBody::Static(_) | PanelBody::File(_) | PanelBody::Web(_) => {
            (view.state, failed_error(view), None)
        }
        PanelBody::Plugin(file) => match announcement {
            Some(announced) => (
                announced.state,
                announced.error.as_ref().map(|(code, message)| PanelError {
                    code: code.clone(),
                    message: message.clone(),
                    line: None,
                    column: None,
                    snippet: None,
                }),
                Some(plugin_panel(announced, settings)),
            ),
            None => (
                PanelState::Validating,
                None,
                Some(PluginPanel {
                    reference: file.reference.to_string(),
                    kind: None,
                    refresh: None,
                    manifest_hash: None,
                    announcement: None,
                    selection_empty: false,
                    failed_generation: None,
                    source_approval: None,
                    worktree: None,
                    topics: None,
                }),
            ),
        },
    };
    PanelSummary {
        id: view.id.clone(),
        title: view.file.title.clone(),
        renderer: view.file.body.wire_renderer(),
        revision: view.revision,
        state,
        error,
        created_by: view.file.created_by.clone(),
        lifetime: match view.lifetime {
            Lifetime::Persistent => PanelLifetime::Persistent,
            Lifetime::Scratch => PanelLifetime::Scratch,
        },
        plugin,
        file: match &view.file.body {
            PanelBody::File(path) => Some(Box::new(FollowedFile {
                path: path.as_str().to_owned(),
                problem: view
                    .followed_problem
                    .as_ref()
                    .map(|problem| problem.message.clone()),
            })),
            PanelBody::Static(_) | PanelBody::Plugin(_) | PanelBody::Web(_) => None,
        },
        page: match &view.file.body {
            PanelBody::Web(hosts) => {
                let page = page.filter(|page| page.plugin.is_none());
                Some(Box::new(page_summary(hosts, page)))
            }
            PanelBody::Plugin(_) => page
                .filter(|page| page.plugin.is_some())
                .map(|page| Box::new(page_summary(&page.hosts, Some(page)))),
            PanelBody::Static(_) | PanelBody::File(_) => None,
        },
    }
}

/// What a client is told of a page with these sites; `None` before the daemon looked at it.
fn page_summary(hosts: &PageHosts, status: Option<&WebPageStatus>) -> PageSummary {
    let Some(status) = status else {
        return PageSummary {
            version: None,
            hosts: hosts.to_list(),
            files: 0,
            bytes: 0,
            made_here: false,
            ask: None,
            new_hosts: Vec::new(),
            changed: Vec::new(),
            changed_more: 0,
            problem: None,
            key: None,
            plugin: None,
        };
    };
    let (ask, new_hosts) = match &status.ask {
        None => (None, Vec::new()),
        Some(PageAsk::Found) => (Some(PageAskReason::Found), Vec::new()),
        Some(PageAsk::Elsewhere) => (Some(PageAskReason::Elsewhere), Vec::new()),
        Some(PageAsk::Changed) => (Some(PageAskReason::Changed), Vec::new()),
        Some(PageAsk::Sites(sites)) => (Some(PageAskReason::Sites), sites.clone()),
        Some(PageAsk::Revoked) => (Some(PageAskReason::Revoked), Vec::new()),
        Some(PageAsk::NoIdentity) => (Some(PageAskReason::NoIdentity), Vec::new()),
        Some(PageAsk::Panel) => (Some(PageAskReason::Panel), Vec::new()),
    };
    PageSummary {
        version: status.version.clone(),
        hosts: status.hosts.to_list(),
        files: status.files as u64,
        bytes: status.size,
        made_here: status.made_here,
        ask,
        new_hosts,
        changed: status.changed.clone(),
        changed_more: status.changed_more as u64,
        problem: status.problem.clone(),
        key: status.key.clone(),
        plugin: status.plugin.clone().map(Box::new),
    }
}

/// `source_approval` names the plugin of a `failed` panel while `settings` leave one of its
/// declared sources unapproved.
fn plugin_panel(announced: &PanelAnnouncement, settings: Option<&HostSettings>) -> PluginPanel {
    PluginPanel {
        reference: announced.reference.clone(),
        kind: announced.kind.clone(),
        refresh: announced.policy.as_ref().map(|policy| match policy {
            RefreshPolicy::Interval { secs } => PanelRefresh {
                policy: RefreshKind::Interval,
                interval_secs: Some(*secs),
            },
            // The wire's refresh kinds are closed; part B adds an event kind with its protocol bump.
            RefreshPolicy::Manual | RefreshPolicy::OnEvent { .. } => PanelRefresh {
                policy: RefreshKind::Manual,
                interval_secs: None,
            },
        }),
        manifest_hash: announced.manifest_hash.clone(),
        announcement: announced.result.as_ref().map(result_announcement),
        selection_empty: announced.selection_empty,
        failed_generation: announced.failed_generation,
        source_approval: settings
            .filter(|_| announced.state == PanelState::Failed)
            .and_then(|settings| announced.sources.as_ref()?.to_review(settings))
            .map(Box::new),
        worktree: None,
        topics: None,
    }
}

/// What an Events panel's `topics` are, when they can be used.
fn shown_topics(body: &PanelBody) -> Option<String> {
    let PanelBody::Plugin(file) = body else {
        return None;
    };
    let topics = file.params.get("topics")?.as_str()?;
    (is_events_reference(&file.reference) && parse_topics_param(topics).is_ok())
        .then(|| topics.to_owned())
}

/// The worktree a local changes panel was made to show: the path git lists once it was read, and
/// before that the name `panel.json` gives. `None` for the one the space's folder is in.
fn shown_worktree(body: &PanelBody, announced: Option<&PanelAnnouncement>) -> Option<String> {
    let PanelBody::Plugin(file) = body else {
        return None;
    };
    let name = chosen_worktree(file)?;
    let known = announced.and_then(|announced| announced.worktree.as_ref());
    match known.filter(|(known, _)| *known == name) {
        Some((_, listed)) => listed.clone(),
        None => Some(name),
    }
}

impl PanelAnnouncement {
    pub(crate) fn detail_view(
        &self,
        title: &str,
        settings: Option<&HostSettings>,
    ) -> combine_protocol::DetailModalView {
        use crate::core::panel_file::clip_text;
        combine_protocol::DetailModalView {
            panel: self.panel.clone(),
            title: clip_text(title, combine_protocol::DETAIL_TITLE_MAX).to_owned(),
            state: self.state,
            error: self.error.as_ref().map(|(code, message)| PanelError {
                code: code.clone(),
                message: clip_text(message, combine_protocol::MAX_ERROR_DETAIL).to_owned(),
                line: None,
                column: None,
                snippet: None,
            }),
            plugin: plugin_panel(self, settings),
        }
    }
}

fn result_announcement(result: &AnnouncedResult) -> ResultAnnouncement {
    ResultAnnouncement {
        result_id: result.result_id,
        generation: result.generation,
        target_generation: result.target_generation,
        descriptor_hash: result.descriptor_hash.clone(),
        record_type: result.record_type.clone(),
        bytes: result.bytes,
        records: result.records,
        errors: result.errors,
        records_capped: result.records_capped,
        as_of_ms: result.as_of_unix_ms,
        finished_ms: result.finished_unix_ms,
        mark: if result.failed {
            ResultMark::Failed
        } else if result.stale {
            ResultMark::Stale
        } else {
            ResultMark::Current
        },
        fresh_publication: result.fresh_publication,
        changes: result.changes.as_deref().map(|changes| {
            Box::new(ResultChanges {
                base: changes.head.base_name.clone(),
                commit: changes.head.base_commit.clone(),
                branch: changes.head.branch.clone(),
                doing: changes.head.doing.map(|doing| match doing {
                    Operation::Merge => GitOperation::Merge,
                    Operation::Rebase => GitOperation::Rebase,
                    Operation::CherryPick => GitOperation::CherryPick,
                    Operation::Revert => GitOperation::Revert,
                }),
                conflicts: changes.head.conflicts,
                new_files_left_out: changes.new_files_left_out,
                prefix: changes.head.prefix.clone(),
                worktree: changes.head.worktree.clone(),
            })
        }),
        later_pages: result.later_pages.clone(),
        subject: result.subject.as_ref().map(|subject| {
            Box::new(combine_protocol::Subject {
                id: subject.id.clone(),
                label: subject.label.clone(),
                worktree: subject.worktree.clone(),
            })
        }),
    }
}

/// The entry `panels` lists under `closed` for `view`; a plugin panel's renderer is `records`.
pub fn closed_summary(view: &PanelView) -> ClosedPanel {
    ClosedPanel {
        id: view.id.clone(),
        title: view.file.title.clone(),
        renderer: view.file.body.wire_renderer(),
    }
}

/// The `panels` message for `list`: every panel that isn't `removed`, sorted by ID, and the closed
/// panels, sorted by ID, with `announcements` the scheduler's view of the plugin panels. A list too large for one frame is trimmed, deterministically:
/// - first the closed panels, to the largest ID-order prefix that fits with every panel and
///   skipped folder, adding [`CLOSED_TRIMMED`] to `error`;
/// - then, if that isn't enough, the closed panels all go, keeping that text, and the panels are
///   trimmed to the largest ID-order prefix that fits; the panels left out move to `skipped` with
///   [`TRIMMED_REASON`].
pub fn panels_message(
    request: Option<RequestId>,
    space: &SpaceId,
    list: PanelList,
    announcements: &BTreeMap<String, PanelAnnouncement>,
) -> Panels {
    let pages = WebPages::default();
    panels_message_with_settings(request, space, list, announcements, None, &pages)
}

/// [`panels_message`] with `source_approval` filled from `settings`, the host's as the loaders
/// run with them, and what `pages` knows of the web panels.
pub fn panels_message_with_settings(
    request: Option<RequestId>,
    space: &SpaceId,
    list: PanelList,
    announcements: &BTreeMap<String, PanelAnnouncement>,
    settings: Option<&HostSettings>,
    pages: &WebPages,
) -> Panels {
    let mut views: Vec<&PanelView> = list
        .panels
        .iter()
        .filter(|view| view.state != PanelState::Removed)
        .collect();
    views.sort_by(|a, b| a.id.cmp(&b.id));
    let panels: Vec<PanelSummary> = views
        .into_iter()
        .map(|view| {
            let page = pages.listed(space, &view.id);
            summary(view, announcements.get(&view.id), settings, page)
        })
        .collect();
    let mut closed_views: Vec<&PanelView> = list.closed.iter().collect();
    closed_views.sort_by(|a, b| a.id.cmp(&b.id));
    let closed: Vec<ClosedPanel> = closed_views.into_iter().map(closed_summary).collect();
    let space = space.0.clone();
    let body = |panels: Vec<PanelSummary>,
                closed: Vec<ClosedPanel>,
                skipped: Vec<SkippedPanel>,
                error: Option<String>| Panels {
        request: Some(RequestId(u64::MAX)),
        space: space.clone(),
        panels,
        closed,
        skipped,
        error,
    };

    let whole = body(
        panels.clone(),
        closed.clone(),
        list.skipped.clone(),
        list.error.clone(),
    );
    if fits(&whole) {
        return Panels { request, ..whole };
    }

    let closed_error = join_error(&list.error, CLOSED_TRIMMED);
    let with_closed = |k: usize| {
        body(
            panels.clone(),
            closed[..k].to_vec(),
            list.skipped.clone(),
            closed_error.clone(),
        )
    };
    if let Some(k) = largest_fitting(closed.len(), |k| fits(&with_closed(k))) {
        return Panels {
            request,
            ..with_closed(k)
        };
    }

    let base_error = if closed.is_empty() {
        list.error.clone()
    } else {
        closed_error
    };
    let merged = |k: usize| merge_skipped(&list.skipped, &panels[k..]);
    let with_k = |k: usize| {
        body(
            panels[..k].to_vec(),
            Vec::new(),
            merged(k),
            base_error.clone(),
        )
    };
    if let Some(k) = largest_fitting(panels.len(), |k| fits(&with_k(k))) {
        return Panels {
            request,
            ..with_k(k)
        };
    }

    let all = merged(0);
    let error = join_error(&base_error, SKIPPED_TRIMMED);
    let with_m = |m: usize| body(Vec::new(), Vec::new(), all[..m].to_vec(), error.clone());
    if let Some(m) = largest_fitting(all.len(), |m| fits(&with_m(m))) {
        return Panels {
            request,
            ..with_m(m)
        };
    }

    Panels {
        request,
        ..body(
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Some(SKIPPED_TRIMMED.to_owned()),
        )
    }
}

/// The `panels` message for a space whose panels aren't read yet.
pub fn panels_loading(request: Option<RequestId>, space: &SpaceId) -> Panels {
    Panels {
        request,
        space: space.0.clone(),
        panels: Vec::new(),
        closed: Vec::new(),
        skipped: Vec::new(),
        error: Some(PANELS_LOADING.to_owned()),
    }
}

/// The `panel` reply for `view` with its `source`; `error` is set only while the panel is `failed`.
/// A validated records panel's reply carries the descriptor and raw result of its records file
/// instead, and its `source` is empty. A plugin panel has no reply: a request for one is answered
/// as for an ID the space doesn't have. A file panel's is [`panel_part`].
pub fn panel_reply(request: RequestId, view: &PanelView, source: &str) -> Option<Panel> {
    let renderer = view.file.body.renderer()?;
    let (source, descriptor, result) = match renderer {
        Renderer::Records => {
            match records_parts(source).filter(|_| view.state == PanelState::Validated) {
                Some((descriptor, result)) => {
                    ("", Some(Box::new(descriptor)), Some(Box::new(result)))
                }
                None => ("", None, None),
            }
        }
        // A page's files go only through `read_page_file`, once it may load.
        Renderer::Web => ("", None, None),
        Renderer::Mermaid | Renderer::Markdown => (source, None, None),
    };
    Some(Panel {
        request,
        space: view.space.0.clone(),
        id: view.id.clone(),
        revision: view.revision,
        renderer,
        source: source.to_owned(),
        state: view.state,
        error: failed_error(view),
        descriptor,
        result,
        next: None,
    })
}

/// The `panel` reply for a file panel: the part of its text, `source`, that `from` asks for, cut
/// at a character so the reply fits one frame. `next` is where the part after it starts. When
/// `from` is of another revision, the first part of the current one. Nothing is kept between
/// parts. The refusal says why `from` is no place in the text.
pub fn panel_part(
    request: RequestId,
    view: &PanelView,
    source: &str,
    from: Option<PanelPart>,
) -> Result<Panel, &'static str> {
    let start = from
        .filter(|from| from.revision == view.revision)
        .map_or(0, |from| from.offset as usize);
    let rest = source.get(start..).ok_or(PART_REFUSED)?;
    // Room for the worst error a reply can have. A reply with text has none, which is more than
    // `next` takes.
    let envelope = panel_reply_len(&view.space, &view.id, Renderer::Markdown, "");
    let part = cut_json(rest, (MAX_FRAME_LEN as usize).saturating_sub(envelope));
    let end = start + part.len();
    Ok(Panel {
        request,
        space: view.space.0.clone(),
        id: view.id.clone(),
        revision: view.revision,
        renderer: Renderer::Markdown,
        source: part,
        state: view.state,
        error: failed_error(view),
        descriptor: None,
        result: None,
        next: u32::try_from(end).ok().filter(|_| end < source.len()),
    })
}

/// The `file_base` reply for what git found: of a text the part that `from` asks for, cut at a
/// character so the reply fits one frame. When `from` is of another blob, the first part of this
/// one. Nothing is kept between parts. The refusal says why `from` is no place in the text.
pub fn file_base_reply(
    request: RequestId,
    path: &FollowedPath,
    found: FoundBase,
    from: Option<&BasePart>,
) -> Result<FileBase, &'static str> {
    let mut reply = FileBase {
        request,
        path: path.as_str().to_owned(),
        base: None,
        commit: found.base_commit,
        result: FileBaseResult::Same,
    };
    reply.result = match found.version {
        BaseVersion::Same => FileBaseResult::Same,
        BaseVersion::Absent => FileBaseResult::Absent,
        BaseVersion::Refused(problem) => FileBaseResult::Problem {
            code: problem.code().to_owned(),
            message: problem.message(&found.base_name),
        },
        BaseVersion::Text { blob, text } => {
            let start = from
                .filter(|from| from.blob == blob)
                .map_or(0, |from| from.offset as usize);
            let rest = text.get(start..).ok_or(PART_REFUSED)?;
            let empty = DaemonMessage::FileBase(FileBase {
                base: Some(found.base_name.clone()),
                result: FileBaseResult::Text {
                    blob: blob.clone(),
                    part: String::new(),
                    next: Some(u32::MAX),
                },
                ..reply.clone()
            });
            let envelope = frame_len(&empty);
            let part = cut_json(rest, (MAX_FRAME_LEN as usize).saturating_sub(envelope));
            let end = start + part.len();
            FileBaseResult::Text {
                blob,
                part,
                next: u32::try_from(end).ok().filter(|_| end < text.len()),
            }
        }
    };
    reply.base = Some(found.base_name);
    Ok(reply)
}

/// The `snippet` reply for what the repository has at the link's commit and path.
pub fn snippet_reply(request: RequestId, link: &Permalink, found: CommitFile) -> Snippet {
    let result = match found {
        CommitFile::Text(text) => snippet_lines(link, SnippetFrom::Project, &text),
        CommitFile::NoCommit => snippet_problem("not_in_project", NOT_IN_PROJECT),
        CommitFile::NoFile => {
            snippet_problem("no_file", "The project has this commit, but no file there.")
        }
        CommitFile::Outside => {
            snippet_problem("outside", "That file is outside this project's folder.")
        }
        CommitFile::NotText => snippet_problem("not_text", NOT_TEXT),
        CommitFile::TooLarge => snippet_problem("too_large", "This file is too large to show."),
    };
    Snippet { request, result }
}

/// The reply about a commit the project doesn't have while nothing can ask GitHub for it: the
/// app leaves such a link as it is.
pub fn snippet_unsourced(request: RequestId) -> Snippet {
    let result = snippet_problem("no_source", NOT_IN_PROJECT);
    Snippet { request, result }
}

/// The reply while the user has yet to approve the file source of the plugin `target`.
pub fn snippet_unapproved(request: RequestId, target: PluginTarget) -> Snippet {
    let result = SnippetResult::Problem {
        code: "not_approved".to_owned(),
        message: "To show these lines, approve GitHub's file source.".to_owned(),
        target: Some(target),
    };
    Snippet { request, result }
}

/// The reply for what GitHub's file source answered.
pub fn github_snippet(request: RequestId, link: &Permalink, value: &CliValue) -> Snippet {
    let result = match snippet_answer(value) {
        None => snippet_problem("github_failed", GITHUB_FAILED),
        Some(SnippetAnswer::Missing) => {
            snippet_problem("no_object", "GitHub has no such commit or file there.")
        }
        Some(SnippetAnswer::NotText) => snippet_problem("not_text", NOT_TEXT),
        Some(SnippetAnswer::Text {
            text,
            truncated: false,
        }) => snippet_lines(link, SnippetFrom::Github, &text),
        Some(SnippetAnswer::Text { text, .. }) => {
            // The last line of a cut text may be cut too.
            let whole = &text[..text.rfind('\n').map_or(0, |at| at + 1)];
            if whole.lines().count() < link.last as usize {
                snippet_problem("truncated", "GitHub gives only the start of this file.")
            } else {
                snippet_lines(link, SnippetFrom::Github, whole)
            }
        }
    };
    Snippet { request, result }
}

/// The reply for a call of GitHub's file source that gave nothing.
pub fn github_failure(request: RequestId, error: &CliError) -> Snippet {
    // `gh` exits with 4 when it has no login to use.
    let result = match (error.code, error.status) {
        (_, Some(4)) => snippet_problem("signed_out", "gh isn't signed in on this host."),
        (CliErrorCode::SourceTimeout, _) => {
            snippet_problem("github_timeout", "GitHub took too long.")
        }
        (CliErrorCode::RateLimited, _) => snippet_problem("rate_limited", "Asking again later."),
        _ => snippet_problem("github_failed", GITHUB_FAILED),
    };
    Snippet { request, result }
}

const NOT_IN_PROJECT: &str = "This commit isn't in this project.";
const NOT_TEXT: &str = "This isn't a text file.";
const GITHUB_FAILED: &str = "GitHub didn't give this file. It may not exist, this login may not see it, or GitHub is out of reach.";

fn snippet_problem(code: &str, message: &str) -> SnippetResult {
    SnippetResult::Problem {
        code: code.to_owned(),
        message: message.to_owned(),
        target: None,
    }
}

/// The lines of `text` that `link` names, within the limits.
fn snippet_lines(link: &Permalink, from: SnippetFrom, text: &str) -> SnippetResult {
    let asked = (link.last - link.first) as usize + 1;
    let lines: Vec<String> = text
        .lines()
        .skip(link.first as usize - 1)
        .take(asked.min(SNIPPET_LINES_MAX))
        .map(clipped)
        .collect();
    let total = text.lines().count();
    if lines.is_empty() {
        let plural = if total == 1 { "" } else { "s" };
        return snippet_problem(
            "past_end",
            &format!("The file has only {total} line{plural}."),
        );
    }
    SnippetResult::Lines {
        first: link.first,
        last: link.last.min(u32::try_from(total).unwrap_or(u32::MAX)),
        from,
        lines,
    }
}

fn clipped(line: &str) -> String {
    match line.char_indices().nth(SNIPPET_LINE_CHARS_MAX) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_owned(),
    }
}

/// The `panel_result` for the panel's last good result: its text exactly as the loader returned it,
/// or, when a stream extends the result, the stream's text with its appended count and lines
/// dropped, and for a chart or a table where the stream stands. The reason is given when the text can't be framed as a result.
pub fn panel_result(
    request: RequestId,
    space: &SpaceId,
    panel: &str,
    good: &LastGood,
    stream: Option<StreamResult>,
) -> Result<PanelResult, String> {
    let (text, appended, lines_dropped, stream) = match stream {
        Some(stream) => (
            stream.text,
            stream.appended,
            stream.lines_dropped,
            stream.stream.map(Box::new),
        ),
        None => (good.text.to_string(), 0, 0, None),
    };
    let result = ResultJson::new(text).map_err(|error| error.to_string())?;
    Ok(PanelResult {
        request,
        space: space.0.clone(),
        panel: panel.to_owned(),
        result_id: good.result_id,
        descriptor_hash: good.descriptor_hash.clone(),
        kind_hash: good.kind.as_ref().map(|kind| kind.hash.as_str().into()),
        descriptor: run_result_descriptor(&good.descriptor),
        result,
        appended,
        lines_dropped,
        stream,
    })
}

/// The `execution_manifest` message for what the scheduler holds of the panel's manifest.
pub fn execution_manifest_reply(
    request: RequestId,
    space: &SpaceId,
    panel: &str,
    view: ManifestView,
) -> ExecutionManifest {
    ExecutionManifest {
        request,
        space: space.0.clone(),
        panel: panel.to_owned(),
        manifest_hash: view.hash,
        approved: view.approved,
        manifest: view.text,
        params: view
            .params
            .into_iter()
            .map(|param| ManifestParam {
                name: param.name,
                value: param.value,
                from: match param.from {
                    ParamLevel::Panel => ParamSource::Panel,
                    ParamLevel::Setting => ParamSource::Setting,
                    ParamLevel::Default => ParamSource::Default,
                },
                setting: param.setting,
            })
            .collect(),
        unapproved_settings: view.unapproved,
        also: view.also,
        every_space: view.every_space,
    }
}

/// The error code of a refused panel request. Every variant is named, so a new one is a compile
/// error here.
pub fn panel_error_code(error: &PanelApiError) -> ErrorCode {
    match error {
        PanelApiError::UnknownSpace => ErrorCode::UnknownSpace,
        PanelApiError::UnknownPanel { .. } => ErrorCode::UnknownPanel,
        PanelApiError::StalePanel { .. } => ErrorCode::StalePanel,
        PanelApiError::NotReopened { .. } => ErrorCode::InvalidRequest,
        PanelApiError::SpaceLoading
        | PanelApiError::SelectionLoading
        | PanelApiError::LayoutLoading
        | PanelApiError::LayoutUnusable { .. }
        | PanelApiError::Removed { .. }
        | PanelApiError::ReadOnly
        | PanelApiError::InvalidId { .. }
        | PanelApiError::IdTaken { .. }
        | PanelApiError::InvalidField { .. }
        | PanelApiError::InvalidPluginField { .. }
        | PanelApiError::PanelLimit { .. }
        | PanelApiError::TooLarge { .. }
        | PanelApiError::NotScratch { .. }
        | PanelApiError::ListingFailed { .. }
        | PanelApiError::ScratchListingFailed { .. }
        | PanelApiError::PanelFileInvalid { .. }
        | PanelApiError::Unreadable { .. }
        | PanelApiError::DeleteFailed { .. }
        | PanelApiError::Stopped => ErrorCode::InvalidRequest,
    }
}

/// What a `pin_panel` answer says when the pin finished with the panel still a scratch panel and no
/// reason recorded.
pub const PIN_UNDONE: &str = "the pin was undone; the panel is still a scratch panel";

/// The answer to a `pin_panel`, from the panel as the store holds it once the pin's file work has run.
/// A panel that is persistent now was pinned; one that is still scratch had its pin undone, and
/// says why when the store recorded a reason.
pub fn pin_answer(
    request: RequestId,
    space: &SpaceId,
    panel: &str,
    found: Result<PanelView, PanelApiError>,
) -> DaemonMessage {
    let refused = |code, message| {
        DaemonMessage::Error(ErrorMessage {
            code,
            message,
            request: Some(request),
            attachment: None,
        })
    };
    match found {
        Ok(view) if view.state == PanelState::Removed => refused(
            ErrorCode::InvalidRequest,
            PanelApiError::Removed { id: view.id }.to_string(),
        ),
        Ok(view) if view.lifetime == Lifetime::Persistent => {
            DaemonMessage::PanelPinned(PanelPinned {
                request,
                space: space.0.clone(),
                panel: panel.to_owned(),
            })
        }
        Ok(view) => refused(
            ErrorCode::InvalidRequest,
            view.file_error.unwrap_or_else(|| PIN_UNDONE.to_owned()),
        ),
        Err(error) => refused(panel_error_code(&error), error.to_string()),
    }
}

/// `error` followed by `note`, after `; ` when `error` already holds text.
fn join_error(error: &Option<String>, note: &str) -> Option<String> {
    Some(match error {
        Some(error) => format!("{error}; {note}"),
        None => note.to_owned(),
    })
}

fn failed_error(view: &PanelView) -> Option<combine_protocol::PanelError> {
    match view.state {
        PanelState::Failed => view.error.clone(),
        _ => None,
    }
}

fn fits(body: &Panels) -> bool {
    DaemonMessage::Panels(body.clone()).encode().is_ok()
}

/// The largest `n` in `0..n_max` for which `fits` holds, or `None` if not even 0 fits. `n_max`
/// itself is known not to fit.
fn largest_fitting(n_max: usize, fits: impl Fn(usize) -> bool) -> Option<usize> {
    if n_max == 0 || !fits(0) {
        return None;
    }
    let (mut lo, mut hi) = (0, n_max - 1);
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    Some(lo)
}

/// The folders that offer no panel merged, by `panel` in byte order, with the panels left out. A left-out
/// panel goes before a folder with the same ID.
fn merge_skipped(skipped: &[SkippedPanel], trimmed: &[PanelSummary]) -> Vec<SkippedPanel> {
    let mut merged = Vec::with_capacity(skipped.len() + trimmed.len());
    let (mut s, mut t) = (0, 0);
    while s < skipped.len() || t < trimmed.len() {
        let take_trimmed = match (skipped.get(s), trimmed.get(t)) {
            (Some(folder), Some(panel)) => panel.id <= folder.panel,
            (None, Some(_)) => true,
            _ => false,
        };
        if take_trimmed {
            merged.push(SkippedPanel {
                panel: trimmed[t].id.clone(),
                reason: TRIMMED_REASON.to_owned(),
            });
            t += 1;
        } else {
            merged.push(skipped[s].clone());
            s += 1;
        }
    }
    merged
}

fn scalar(value: &serde_json::Value) -> Option<ScalarValue> {
    ScalarValue::try_from(value.clone()).ok()
}

fn param_listing(name: &str, prop: &ParamProperty, required: bool) -> ParamListing {
    ParamListing {
        name: name.to_owned(),
        kind: match prop.kind {
            ParamKind::String => ParamType::String,
            ParamKind::Integer => ParamType::Integer,
            ParamKind::Number => ParamType::Number,
            ParamKind::Boolean => ParamType::Boolean,
        },
        title: prop.title.clone(),
        description: prop.description.clone(),
        required,
        default: prop.default.as_ref().and_then(scalar),
        enum_values: prop
            .enum_values
            .as_ref()
            .map(|values| values.iter().filter_map(scalar).collect()),
        const_value: prop.const_value.as_ref().and_then(scalar),
        minimum: prop.minimum.clone(),
        maximum: prop.maximum.clone(),
        min_length: prop.min_length,
        max_length: prop.max_length,
        pattern: prop.pattern.as_ref().map(|pattern| pattern.text.clone()),
        format: prop.format.map(|format| match format {
            ParamFormat::DateTime => StringFormat::DateTime,
            ParamFormat::Uri => StringFormat::Uri,
        }),
        setting: prop.setting.clone(),
    }
}

fn type_listing(listed: &ListedType) -> PanelTypeListing {
    PanelTypeListing {
        reference: listed.reference.clone(),
        panel_type: listed.panel_type.clone(),
        title: listed.title.clone(),
        produces: listed.produces.clone(),
        fills: listed.fills.clone(),
        params: listed
            .params
            .properties
            .iter()
            .map(|(name, prop)| param_listing(name, prop, listed.params.required.contains(name)))
            .collect(),
    }
}

/// The Events panel as the app's picker lists it; `app/web/test/fixtures/events-panel-type.json`
/// pins the app's copy to this one.
pub fn events_type_listing() -> PanelTypeListing {
    type_listing(&ListedType {
        reference: EVENTS_REFERENCE.to_owned(),
        panel_type: "events".to_owned(),
        title: "Events".to_owned(),
        produces: "combine/log@1".to_owned(),
        fills: None,
        params: events_param_schema(),
    })
}

/// The local changes panel as the app's picker lists it;
/// `app/web/test/fixtures/changes-panel-type.json` pins the app's copy to this one.
pub fn changes_type_listing() -> PanelTypeListing {
    type_listing(&ListedType {
        reference: CHANGES_REFERENCE.to_owned(),
        panel_type: "changes".to_owned(),
        title: "Local changes".to_owned(),
        produces: "combine/diff@1".to_owned(),
        fills: None,
        params: ParamSchema::default(),
    })
}

fn plugin_entry(listed: &ListedPlugin) -> PluginEntry {
    PluginEntry {
        name: listed.name.clone(),
        major: listed.major,
        release: listed.release.to_string(),
        scope: match listed.scope {
            Scope::Host => PluginScope::Host,
            Scope::Project(_) => PluginScope::Project,
        },
        description: listed.description.clone(),
        availability: match listed.availability {
            ListedAvailability::Available => PluginAvailability::Available,
            ListedAvailability::PluginUnavailable => PluginAvailability::PluginUnavailable,
            ListedAvailability::LockfileMismatch => PluginAvailability::LockfileMismatch,
            ListedAvailability::LockfileUnusable => PluginAvailability::LockfileUnusable,
        },
        message: listed.message.clone(),
        types: listed.types.iter().map(type_listing).collect(),
    }
}

fn settings_listing(settings: &SettingsView) -> SettingsListing {
    match settings {
        SettingsView::Loading => SettingsListing {
            state: SettingsState::Loading,
            values: BTreeMap::new(),
            reason: None,
        },
        SettingsView::Missing => SettingsListing {
            state: SettingsState::Missing,
            values: BTreeMap::new(),
            reason: None,
        },
        SettingsView::Loaded(values) => SettingsListing {
            state: SettingsState::Loaded,
            values: values
                .iter()
                .filter_map(|(key, value)| Some((key.clone(), scalar(value)?)))
                .collect(),
            reason: None,
        },
        SettingsView::Unusable(reason) => SettingsListing {
            state: SettingsState::Unusable,
            values: BTreeMap::new(),
            reason: Some(reason.clone()),
        },
    }
}

/// The `space_plugins` message for `listing`. When it passes one frame, the longest prefix of the
/// plugins that fits is kept and each plugin after it is named in `skipped` with
/// [`PLUGINS_TRIMMED_REASON`]; a message that still can't be framed is an `internal` error with
/// [`PLUGINS_UNFRAMEABLE`] instead.
pub fn space_plugins(
    request: Option<RequestId>,
    space: &SpaceId,
    listing: &SpaceListing,
) -> DaemonMessage {
    let entries: Vec<PluginEntry> = listing.plugins.iter().map(plugin_entry).collect();
    let settings = settings_listing(&listing.settings);
    let body = |kept: usize| SpacePlugins {
        request: Some(RequestId(u64::MAX)),
        space: space.0.clone(),
        plugins: entries[..kept].to_vec(),
        skipped: entries[kept..]
            .iter()
            .map(|entry| SkippedPlugin {
                plugin: format!("{}@{}", entry.name, entry.major),
                reason: PLUGINS_TRIMMED_REASON.to_owned(),
            })
            .collect(),
        settings: settings.clone(),
    };
    let fits = |kept: usize| DaemonMessage::SpacePlugins(body(kept)).encode().is_ok();
    let kept = if fits(entries.len()) {
        Some(entries.len())
    } else {
        largest_fitting(entries.len(), fits)
    };
    match kept {
        Some(kept) => DaemonMessage::SpacePlugins(SpacePlugins {
            request,
            ..body(kept)
        }),
        None => DaemonMessage::Error(ErrorMessage {
            code: ErrorCode::Internal,
            message: PLUGINS_UNFRAMEABLE.to_owned(),
            request,
            attachment: None,
        }),
    }
}
