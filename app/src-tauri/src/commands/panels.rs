//! Tauri commands and the event for a space's panels: the list that rides the layout watch,
//! fetched panel sources, pulled results, kind definitions and execution manifests, approvals,
//! closing, pinning and reopening a panel, creating and placing one, saving a space setting,
//! the space's plugin listing, and the render status the webview reports back. Request IDs,
//! revisions, result IDs and generations cross as `DecimalU64`.
//!
//! A loader's result and a records panel's descriptor and result cross unchanged, as the raw JSON
//! the daemon sent (descriptors keep their snake_case names), which the webview draws as text.
//! Kind definitions cross as their original JSON text. An execution manifest's text, parameters,
//! IDs and keys cross unchanged too, because the webview shows them as written and names the hash
//! back in `approve_panel`.
//!
//! Panel IDs, space IDs and panel sources cross unchanged, because the webview names them back
//! to the daemon and draws the source as written. An error's snippet is a piece of that source,
//! so it keeps its indentation too. Every other text from a daemon is trimmed.

use combine_protocol::{
    ApprovePanel, BasePart, ChooseWorktree, ClientMessage, ClosePanel, ClosedPanel, CountWorktree,
    CreateAndPlace, CreateParams, CreatedBy, EmitEvent, ErrorCode, EventPayload, ExecutionManifest,
    FileBaseResult, FollowedFile, GetExecutionManifest, GetFileBase, GetKind, GetPanel,
    GetPanelResult, GetSnippet, GitOperation, HostId, ListFiles, ListWorktrees, ManifestParam,
    OpenFile, PageAskReason, PageRefusalCode, PageRequestedOutcome, PageSummary, Panel, PanelError,
    PanelKind, PanelLifetime, PanelPart, PanelRefresh, PanelRefreshProvenance,
    PanelRefreshRequestedOutcome, PanelResult, PanelResultAppend, PanelState, PanelSummary,
    PanelTypeListing, Panels, ParamListing, ParamType, PinPanel, PluginAvailability, PluginEntry,
    PluginPanel, PluginScope, PluginTarget, RecordsJson, RefreshKind, RenderStatus, Renderer,
    ReopenPanel, ReportRender, RequestPage, RequestPanelRefresh, ResultAnnouncement, ResultChanges,
    ResultDescriptor, ResultJson, ResultMark, SaveSetting, ScalarValue, SettingsListing,
    SettingsState, SkippedPanel, SkippedPlugin, SnippetResult, SpacePlugins, StringFormat, Subject,
    WorktreeChosenResult, WorktreeCountResult, WorktreesResult,
};
use serde::{Deserialize, Serialize};
use serde_json::Number;
use tauri::ipc::{InvokeBody, Request};
use tauri::{AppHandle, Emitter, Runtime, State};

use super::spawn::IpcSkippedPanel;
use super::threads::{thread_done_event, thread_event, IpcPanelThread};
use crate::hosts::model::DecimalU64;
use crate::hosts::outbound::{
    check_refresh_retry, present_decimal, DetailCall, DetailDelivery, Outbound, RequestKind,
};
use crate::hosts::panels::{
    DetailEvent, DetailOperation, DetailReply, EmitOutcome, PanelReply, RefreshOutcome,
    SelectionOutcome, SessionPanels,
};
use crate::hosts::record_bytes::{array_bytes, result_bytes, ResultBytes};
use crate::hosts::service::HostsService;
use crate::hosts::text::{display_text, is_blank, panel_error_text, whole_text};

/// The event the webview listens on for every panel list, fetched panel, refusal and
/// disconnect.
pub const PANELS_EVENT: &str = "panels-changed";

/// How much of a render error crosses to the daemon, so a report always fits one frame.
const REPORT_CODE_MAX_BYTES: usize = 64;
const REPORT_TEXT_MAX_BYTES: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcPanelError {
    pub code: String,
    pub message: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub snippet: Option<String>,
}

impl From<PanelError> for IpcPanelError {
    fn from(error: PanelError) -> Self {
        IpcPanelError {
            code: display_text(&error.code),
            message: panel_error_text(&error.message),
            line: error.line,
            column: error.column,
            snippet: error.snippet,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcCreatedBy {
    User,
    Agent { slot: Option<String> },
}

impl From<CreatedBy> for IpcCreatedBy {
    fn from(created_by: CreatedBy) -> Self {
        match created_by {
            CreatedBy::User => IpcCreatedBy::User,
            CreatedBy::Agent { slot } => IpcCreatedBy::Agent {
                slot: slot.map(|slot| display_text(&slot)),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcPanelRefresh {
    pub policy: RefreshKind,
    pub interval_secs: Option<u32>,
}

impl From<PanelRefresh> for IpcPanelRefresh {
    fn from(refresh: PanelRefresh) -> Self {
        IpcPanelRefresh {
            policy: refresh.policy,
            interval_secs: refresh.interval_secs,
        }
    }
}

/// What a plugin panel's entry says about its current result. The IDs cross as `DecimalU64`; the
/// counts and times are far below 2^53.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcResultAnnouncement {
    pub result_id: DecimalU64,
    pub generation: DecimalU64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_generation: Option<DecimalU64>,
    pub descriptor_hash: String,
    pub record_type: String,
    pub bytes: u64,
    pub records: u64,
    pub errors: u64,
    pub records_capped: bool,
    pub as_of_ms: u64,
    pub finished_ms: u64,
    pub mark: ResultMark,
    #[serde(skip_serializing_if = "is_false")]
    pub fresh_publication: bool,
    /// The IDs of the kept later pages, oldest first; absent when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub later_pages: Vec<DecimalU64>,
    /// What the result is of, when it was loaded for a selection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<Subject>,
    /// What a local changes panel's result is a diff of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<IpcResultChanges>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcResultChanges {
    pub base: String,
    pub commit: Option<String>,
    pub branch: Option<String>,
    pub doing: Option<GitOperation>,
    pub conflicts: u64,
    pub new_files_left_out: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    /// As the daemon names it, since a choice sends it back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

impl From<ResultChanges> for IpcResultChanges {
    fn from(changes: ResultChanges) -> Self {
        IpcResultChanges {
            base: display_text(&changes.base),
            commit: changes.commit.as_deref().map(display_text),
            branch: changes.branch.as_deref().map(display_text),
            doing: changes.doing,
            conflicts: changes.conflicts,
            new_files_left_out: changes.new_files_left_out,
            prefix: changes.prefix,
            worktree: changes.worktree,
        }
    }
}

/// The worktrees of a space's repository, or why git couldn't list them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum IpcWorktrees {
    List {
        worktrees: Vec<IpcWorktree>,
        left_out: u64,
    },
    Problem {
        code: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcWorktree {
    /// As the daemon names it, since a choice sends it back.
    pub path: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub changed_ms: Option<u64>,
    pub locked: bool,
    pub own: bool,
}

impl From<WorktreesResult> for IpcWorktrees {
    fn from(result: WorktreesResult) -> Self {
        match result {
            WorktreesResult::List {
                worktrees,
                left_out,
            } => IpcWorktrees::List {
                worktrees: worktrees
                    .into_iter()
                    .map(|worktree| IpcWorktree {
                        path: worktree.path,
                        branch: worktree.branch.as_deref().map(display_text),
                        commit: worktree.commit.as_deref().map(display_text),
                        changed_ms: worktree.changed_ms,
                        locked: worktree.locked,
                        own: worktree.own,
                    })
                    .collect(),
                left_out,
            },
            WorktreesResult::Problem { code, message } => IpcWorktrees::Problem {
                code: display_text(&code),
                message: display_text(&message),
            },
        }
    }
}

/// How many files differ in a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum IpcWorktreeCount {
    Count {
        files: Option<u64>,
        changed_ms: Option<u64>,
    },
    Stopped,
    Problem {
        code: String,
        message: String,
    },
}

impl From<WorktreeCountResult> for IpcWorktreeCount {
    fn from(result: WorktreeCountResult) -> Self {
        match result {
            WorktreeCountResult::Count { files, changed_ms } => {
                IpcWorktreeCount::Count { files, changed_ms }
            }
            WorktreeCountResult::Stopped => IpcWorktreeCount::Stopped,
            WorktreeCountResult::Problem { code, message } => IpcWorktreeCount::Problem {
                code: display_text(&code),
                message: display_text(&message),
            },
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl From<ResultAnnouncement> for IpcResultAnnouncement {
    fn from(announcement: ResultAnnouncement) -> Self {
        IpcResultAnnouncement {
            result_id: DecimalU64(announcement.result_id),
            generation: DecimalU64(announcement.generation),
            target_generation: announcement.target_generation.map(DecimalU64),
            descriptor_hash: display_text(&announcement.descriptor_hash),
            record_type: display_text(&announcement.record_type),
            bytes: announcement.bytes,
            records: announcement.records,
            errors: announcement.errors,
            records_capped: announcement.records_capped,
            as_of_ms: announcement.as_of_ms,
            finished_ms: announcement.finished_ms,
            mark: announcement.mark,
            fresh_publication: announcement.fresh_publication,
            later_pages: announcement
                .later_pages
                .into_iter()
                .map(DecimalU64)
                .collect(),
            subject: announcement.subject.map(|subject| Subject {
                id: display_text(&subject.id),
                label: display_text(&subject.label),
                worktree: subject.worktree.clone(),
            }),
            changes: announcement.changes.map(|changes| (*changes).into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcPluginPanel {
    pub reference: String,
    pub kind: Option<PanelKind>,
    pub refresh: Option<IpcPanelRefresh>,
    pub manifest_hash: Option<String>,
    pub announcement: Option<IpcResultAnnouncement>,
    #[serde(skip_serializing_if = "is_false")]
    pub selection_empty: bool,
    /// The failed run a Retry names (#425), while the panel has no result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_generation: Option<DecimalU64>,
    /// The plugin whose source review clears this failure, passed back to the daemon as it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_approval: Option<PluginTarget>,
    /// The worktree a local changes panel was made to show.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// The topics an Events panel shows, separated by spaces.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topics: Option<String>,
}

impl From<PluginPanel> for IpcPluginPanel {
    fn from(plugin: PluginPanel) -> Self {
        IpcPluginPanel {
            reference: display_text(&plugin.reference),
            kind: plugin.kind,
            refresh: plugin.refresh.map(Into::into),
            manifest_hash: plugin.manifest_hash.map(|hash| display_text(&hash)),
            announcement: if plugin.selection_empty {
                None
            } else {
                plugin.announcement.map(Into::into)
            },
            selection_empty: plugin.selection_empty,
            failed_generation: plugin.failed_generation.map(DecimalU64),
            source_approval: plugin.source_approval.map(|target| *target),
            worktree: plugin.worktree.map(|name| *name),
            // Whole: the webview reads its topics, and the protocol checked and bounded them.
            topics: plugin.topics.map(|topics| *topics),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcPanelSummary {
    pub id: String,
    pub title: Option<String>,
    pub renderer: Renderer,
    pub revision: DecimalU64,
    pub state: PanelState,
    pub error: Option<IpcPanelError>,
    pub created_by: Option<IpcCreatedBy>,
    pub lifetime: PanelLifetime,
    pub plugin: Option<IpcPluginPanel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<IpcFollowedFile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<IpcPageSummary>,
}

/// A web panel's page: what the tile says of it, and what the user is asked. The name of its
/// stored data stays here: only the pages themselves need it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcPageSummary {
    pub version: Option<String>,
    pub hosts: Vec<String>,
    pub files: DecimalU64,
    pub bytes: DecimalU64,
    pub made_here: bool,
    pub ask: Option<PageAskReason>,
    pub new_hosts: Vec<String>,
    pub changed: Vec<String>,
    pub changed_more: DecimalU64,
    pub problem: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<IpcPagePlugin>,
}

/// What is a plugin's page alone. Which install it is of stays here, as its data's name does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcPagePlugin {
    /// The plugin's panel type to offer where pages can't be shown, as its manifest names it.
    pub without_pages: Option<String>,
}

impl From<PageSummary> for IpcPageSummary {
    fn from(page: PageSummary) -> Self {
        let shown = |texts: Vec<String>| texts.iter().map(|text| whole_text(text)).collect();
        IpcPageSummary {
            version: page.version,
            hosts: shown(page.hosts),
            files: DecimalU64(page.files),
            bytes: DecimalU64(page.bytes),
            made_here: page.made_here,
            ask: page.ask,
            new_hosts: shown(page.new_hosts),
            changed: shown(page.changed),
            changed_more: DecimalU64(page.changed_more),
            problem: page.problem.map(|problem| panel_error_text(&problem)),
            plugin: page.plugin.map(|plugin| IpcPagePlugin {
                without_pages: plugin.without_pages,
            }),
        }
    }
}

/// The project file a panel shows, and why its last text is all there is to show now. The path is
/// as the daemon wrote it: the webview compares it to tell when a panel names another file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcFollowedFile {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

impl From<FollowedFile> for IpcFollowedFile {
    fn from(file: FollowedFile) -> Self {
        IpcFollowedFile {
            path: file.path,
            problem: file.problem.map(|problem| panel_error_text(&problem)),
        }
    }
}

impl From<PanelSummary> for IpcPanelSummary {
    fn from(summary: PanelSummary) -> Self {
        IpcPanelSummary {
            id: summary.id,
            title: summary
                .title
                .filter(|title| !is_blank(title))
                .map(|title| display_text(&title)),
            renderer: summary.renderer,
            revision: DecimalU64(summary.revision),
            state: summary.state,
            error: summary.error.map(Into::into),
            created_by: summary.created_by.map(Into::into),
            lifetime: summary.lifetime,
            plugin: summary.plugin.map(Into::into),
            file: summary.file.map(|file| (*file).into()),
            page: summary.page.map(|page| (*page).into()),
        }
    }
}

/// A closed panel: its title is trimmed like a live panel's, and its ID is kept as the daemon wrote
/// it, because the webview names it back in `reopen_panel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcClosedPanel {
    pub id: String,
    pub title: Option<String>,
    pub renderer: Renderer,
}

impl From<ClosedPanel> for IpcClosedPanel {
    fn from(closed: ClosedPanel) -> Self {
        IpcClosedPanel {
            id: closed.id,
            title: closed
                .title
                .filter(|title| !is_blank(title))
                .map(|title| display_text(&title)),
            renderer: closed.renderer,
        }
    }
}

/// A skipped panel keeps its ID as the daemon wrote it, unlike the spawn list's copy.
fn skipped_raw(skipped: SkippedPanel) -> IpcSkippedPanel {
    IpcSkippedPanel {
        panel: skipped.panel,
        reason: display_text(&skipped.reason),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcPanelList {
    pub space: String,
    pub panels: Vec<IpcPanelSummary>,
    pub closed_panels: Vec<IpcClosedPanel>,
    pub skipped: Vec<IpcSkippedPanel>,
    pub error: Option<String>,
}

impl From<Panels> for IpcPanelList {
    fn from(panels: Panels) -> Self {
        IpcPanelList {
            space: panels.space,
            panels: panels.panels.into_iter().map(Into::into).collect(),
            closed_panels: panels.closed.into_iter().map(Into::into).collect(),
            skipped: panels.skipped.into_iter().map(skipped_raw).collect(),
            error: panels.error.map(|error| display_text(&error)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcPanelContent {
    pub space: String,
    pub id: String,
    pub revision: DecimalU64,
    pub renderer: Renderer,
    pub source: String,
    pub state: PanelState,
    pub error: Option<IpcPanelError>,
    pub descriptor: Option<Box<ResultDescriptor>>,
    pub result: Option<Box<ResultJson>>,
    /// The bytes of each of the result's records, in its order, as a log stream's retention counts
    /// them; absent when the result's text can't be split.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_bytes: Option<Vec<u32>>,
    /// The bytes of that retention's result text outside the records; absent with `record_bytes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelope_bytes: Option<u32>,
    /// Where the next part of a file panel's text starts; absent on the last.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<u32>,
}

impl From<Panel> for IpcPanelContent {
    fn from(panel: Panel) -> Self {
        let counted = panel
            .result
            .as_deref()
            .and_then(|result| result_bytes(result.as_str()));
        let (record_bytes, envelope_bytes) = split_counts(counted);
        IpcPanelContent {
            space: panel.space,
            id: panel.id,
            revision: DecimalU64(panel.revision),
            renderer: panel.renderer,
            source: panel.source,
            state: panel.state,
            error: panel.error.map(Into::into),
            descriptor: panel.descriptor,
            result: panel.result,
            record_bytes,
            envelope_bytes,
            next: panel.next,
        }
    }
}

/// A plugin panel's current result, as a pull answers it. The result is raw JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcPanelResult {
    pub space: String,
    pub panel: String,
    pub result_id: DecimalU64,
    pub descriptor_hash: String,
    pub kind_hash: Option<Box<str>>,
    pub descriptor: ResultDescriptor,
    pub result: ResultJson,
    /// As on [`IpcPanelContent`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_bytes: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelope_bytes: Option<u32>,
    pub appended: DecimalU64,
    pub lines_dropped: DecimalU64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream: Option<IpcResultStream>,
}

/// Where the stream behind a chart or a table stood when its result was read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcResultStream {
    pub live: bool,
    pub points_skipped: DecimalU64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_ms: Option<u64>,
}

impl From<PanelResult> for IpcPanelResult {
    fn from(result: PanelResult) -> Self {
        let (record_bytes, envelope_bytes) = split_counts(result_bytes(result.result.as_str()));
        IpcPanelResult {
            space: result.space,
            panel: result.panel,
            result_id: DecimalU64(result.result_id),
            descriptor_hash: display_text(&result.descriptor_hash),
            kind_hash: result.kind_hash,
            descriptor: result.descriptor,
            result: result.result,
            record_bytes,
            envelope_bytes,
            appended: DecimalU64(result.appended),
            lines_dropped: DecimalU64(result.lines_dropped),
            stream: result.stream.map(|stream| IpcResultStream {
                live: stream.live,
                points_skipped: DecimalU64(stream.points_skipped),
                updated_ms: stream.updated_ms,
            }),
        }
    }
}

/// A plugin panel's execution manifest. The text, the parameters and the IDs cross unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcExecutionManifest {
    pub space: String,
    pub panel: String,
    pub manifest_hash: String,
    pub approved: bool,
    pub manifest: String,
    pub params: Vec<ManifestParam>,
    pub unapproved_settings: Vec<String>,
    pub also: Vec<String>,
    pub every_space: bool,
}

impl From<ExecutionManifest> for IpcExecutionManifest {
    fn from(manifest: ExecutionManifest) -> Self {
        IpcExecutionManifest {
            space: manifest.space,
            panel: manifest.panel,
            manifest_hash: manifest.manifest_hash,
            approved: manifest.approved,
            manifest: manifest.manifest,
            params: manifest.params,
            unapproved_settings: manifest.unapproved_settings,
            also: manifest.also,
            every_space: manifest.every_space,
        }
    }
}

/// One parameter of a panel type, as the picker's form needs it. Plugin text crosses unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcParamListing {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: ParamType,
    pub title: Option<String>,
    pub description: Option<String>,
    pub required: bool,
    pub default: Option<ScalarValue>,
    #[serde(rename = "enum")]
    pub enum_values: Option<Vec<ScalarValue>>,
    #[serde(rename = "const")]
    pub const_value: Option<ScalarValue>,
    pub minimum: Option<Number>,
    pub maximum: Option<Number>,
    pub min_length: Option<u64>,
    pub max_length: Option<u64>,
    pub pattern: Option<String>,
    pub format: Option<StringFormat>,
    pub setting: Option<String>,
}

impl From<ParamListing> for IpcParamListing {
    fn from(param: ParamListing) -> Self {
        IpcParamListing {
            name: param.name,
            kind: param.kind,
            title: param.title,
            description: param.description,
            required: param.required,
            default: param.default,
            enum_values: param.enum_values,
            const_value: param.const_value,
            minimum: param.minimum,
            maximum: param.maximum,
            min_length: param.min_length,
            max_length: param.max_length,
            pattern: param.pattern,
            format: param.format,
            setting: param.setting,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcPanelTypeListing {
    pub reference: String,
    pub panel_type: String,
    pub title: String,
    pub produces: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fills: Option<String>,
    pub params: Vec<IpcParamListing>,
}

impl From<PanelTypeListing> for IpcPanelTypeListing {
    fn from(listing: PanelTypeListing) -> Self {
        IpcPanelTypeListing {
            reference: listing.reference,
            panel_type: listing.panel_type,
            title: listing.title,
            produces: listing.produces,
            fills: listing.fills.map(|kind| display_text(&kind)),
            params: listing.params.into_iter().map(Into::into).collect(),
        }
    }
}

/// An installed plugin and the panel types it offers in a space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcPluginEntry {
    pub name: String,
    pub major: u32,
    pub release: String,
    pub scope: PluginScope,
    pub description: Option<String>,
    pub availability: PluginAvailability,
    pub message: Option<String>,
    pub types: Vec<IpcPanelTypeListing>,
}

impl From<PluginEntry> for IpcPluginEntry {
    fn from(entry: PluginEntry) -> Self {
        IpcPluginEntry {
            name: entry.name,
            major: entry.major,
            release: entry.release,
            scope: entry.scope,
            description: entry.description,
            availability: entry.availability,
            message: entry.message,
            types: entry.types.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcSkippedPlugin {
    pub plugin: String,
    pub reason: String,
}

impl From<SkippedPlugin> for IpcSkippedPlugin {
    fn from(skipped: SkippedPlugin) -> Self {
        IpcSkippedPlugin {
            plugin: skipped.plugin,
            reason: skipped.reason,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcSettingsListing {
    pub state: SettingsState,
    pub values: std::collections::BTreeMap<String, ScalarValue>,
    pub reason: Option<String>,
}

impl From<SettingsListing> for IpcSettingsListing {
    fn from(settings: SettingsListing) -> Self {
        IpcSettingsListing {
            state: settings.state,
            values: settings.values,
            reason: settings.reason,
        }
    }
}

/// A space's plugin listing: what the picker offers, and the space's setting values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcSpacePlugins {
    pub space: String,
    pub plugins: Vec<IpcPluginEntry>,
    pub skipped: Vec<IpcSkippedPlugin>,
    pub settings: IpcSettingsListing,
}

impl From<SpacePlugins> for IpcSpacePlugins {
    fn from(plugins: SpacePlugins) -> Self {
        IpcSpacePlugins {
            space: plugins.space,
            plugins: plugins.plugins.into_iter().map(Into::into).collect(),
            skipped: plugins.skipped.into_iter().map(Into::into).collect(),
            settings: plugins.settings.into(),
        }
    }
}

/// What `panels-changed` carries, tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum IpcPanelsEvent {
    Thread {
        host_id: String,
        native_session: DecimalU64,
        space: String,
        panel: String,
        thread: Option<IpcPanelThread>,
    },
    ThreadDone {
        host_id: String,
        request: DecimalU64,
        space: String,
        panel: String,
        id: Option<DecimalU64>,
        differs: bool,
    },
    DetailModal {
        host_id: String,
        native_session: DecimalU64,
        space: String,
        token: String,
        activation: DecimalU64,
        event: IpcDetailEvent,
    },
    List {
        host_id: String,
        native_session: DecimalU64,
        request: Option<DecimalU64>,
        list: IpcPanelList,
    },
    Panel {
        host_id: String,
        request: DecimalU64,
        panel: IpcPanelContent,
    },
    Result {
        host_id: String,
        native_session: DecimalU64,
        request: DecimalU64,
        result: IpcPanelResult,
    },
    Kind {
        host_id: String,
        native_session: DecimalU64,
        request: DecimalU64,
        hash: String,
        definition_json: String,
    },
    Manifest {
        host_id: String,
        request: DecimalU64,
        manifest: IpcExecutionManifest,
    },
    Approved {
        host_id: String,
        request: DecimalU64,
        space: String,
        panel: String,
        manifest_hash: String,
    },
    Closed {
        host_id: String,
        request: DecimalU64,
        space: String,
        panel: String,
    },
    Pinned {
        host_id: String,
        request: DecimalU64,
        space: String,
        panel: String,
    },
    Reopened {
        host_id: String,
        request: DecimalU64,
        space: String,
        panel: String,
    },
    SpacePlugins {
        host_id: String,
        request: Option<DecimalU64>,
        plugins: IpcSpacePlugins,
    },
    Append {
        host_id: String,
        native_session: DecimalU64,
        space: String,
        panel: String,
        result_id: DecimalU64,
        from_seq: DecimalU64,
        records: RecordsJson,
        /// The bytes of each record, as a log stream's retention counts them; absent when the
        /// records' text can't be split.
        #[serde(skip_serializing_if = "Option::is_none")]
        record_bytes: Option<Vec<u32>>,
        lines_dropped: DecimalU64,
        /// For a chart: how many points are left once these are added and the oldest dropped.
        #[serde(skip_serializing_if = "Option::is_none")]
        kept: Option<DecimalU64>,
        /// When the newest line behind the records was read, in milliseconds since the epoch.
        #[serde(skip_serializing_if = "Option::is_none")]
        updated_ms: Option<u64>,
    },
    Replace {
        host_id: String,
        native_session: DecimalU64,
        space: String,
        panel: String,
        result_id: DecimalU64,
        seq: DecimalU64,
        records: RecordsJson,
        updated_ms: u64,
    },
    StreamState {
        host_id: String,
        native_session: DecimalU64,
        space: String,
        panel: String,
        result_id: DecimalU64,
        live: bool,
        lines_dropped: DecimalU64,
        points_skipped: DecimalU64,
    },
    Created {
        host_id: String,
        request: DecimalU64,
        space: String,
        panel: String,
    },
    Files {
        host_id: String,
        request: DecimalU64,
        space: String,
        files: Vec<String>,
        truncated: bool,
    },
    FileBase {
        host_id: String,
        request: DecimalU64,
        path: String,
        base: Option<String>,
        commit: Option<String>,
        result: FileBaseResult,
    },
    Snippet {
        host_id: String,
        request: DecimalU64,
        result: SnippetResult,
    },
    Worktrees {
        host_id: String,
        request: DecimalU64,
        result: IpcWorktrees,
    },
    WorktreeCount {
        host_id: String,
        request: DecimalU64,
        result: IpcWorktreeCount,
    },
    WorktreeChosen {
        host_id: String,
        request: DecimalU64,
        result: WorktreeChosenResult,
    },
    SettingSaved {
        host_id: String,
        request: DecimalU64,
        space: String,
        key: String,
        approved: bool,
    },
    Error {
        host_id: String,
        request: DecimalU64,
        code: ErrorCode,
        message: String,
    },
    Disconnected {
        host_id: String,
        native_session: DecimalU64,
    },
    SelectionReply {
        host_id: String,
        native_session: DecimalU64,
        space: String,
        mutation: String,
        key: String,
        #[serde(flatten)]
        outcome: IpcSelectionOutcome,
    },
    SelectionCleared {
        host_id: String,
        native_session: DecimalU64,
        space: String,
        key: String,
        reason: combine_protocol::SelectionClearReason,
    },
    /// Without a `view` or an `error` the space's own folder has no view any more.
    ChangesReviews {
        host_id: String,
        native_session: DecimalU64,
        space: String,
        branch: Option<String>,
        view: Option<Box<IpcDetailView>>,
        error: Option<IpcPanelError>,
        worktrees: Vec<IpcWorktreeReviews>,
    },
    PageRequested {
        host_id: String,
        native_session: DecimalU64,
        request: DecimalU64,
        space: String,
        panel: String,
        #[serde(flatten)]
        outcome: IpcPageOutcome,
    },
    PanelRefreshRequested {
        host_id: String,
        native_session: DecimalU64,
        request: DecimalU64,
        space: String,
        panel: String,
        token: String,
        outcome: PanelRefreshRequestedOutcome,
    },
    PanelRefreshError {
        host_id: String,
        native_session: DecimalU64,
        request: DecimalU64,
        space: String,
        panel: String,
        token: String,
        code: ErrorCode,
        message: String,
    },
    PanelEventEmitted {
        host_id: String,
        native_session: DecimalU64,
        request: DecimalU64,
        space: String,
        panel: String,
        token: String,
        cursor: IpcEventCursor,
    },
    PanelEventEmitError {
        host_id: String,
        native_session: DecimalU64,
        request: DecimalU64,
        space: String,
        panel: String,
        token: String,
        code: ErrorCode,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IpcEventCursor {
    epoch: DecimalU64,
    seq: DecimalU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcDetailView {
    panel: String,
    title: String,
    state: PanelState,
    error: Option<IpcPanelError>,
    plugin: IpcPluginPanel,
}

/// The reviews of another worktree that a panel shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcWorktreeReviews {
    pub worktree: String,
    pub branch: Option<String>,
    pub view: Option<IpcDetailView>,
    pub error: Option<IpcPanelError>,
}

impl From<combine_protocol::WorktreeReviews> for IpcWorktreeReviews {
    fn from(reviews: combine_protocol::WorktreeReviews) -> Self {
        Self {
            worktree: reviews.worktree,
            branch: reviews.branch,
            view: reviews.view.map(Into::into),
            error: reviews.error.map(Into::into),
        }
    }
}

impl From<combine_protocol::DetailModalView> for IpcDetailView {
    fn from(view: combine_protocol::DetailModalView) -> Self {
        IpcDetailView {
            panel: view.panel,
            title: display_text(&view.title),
            state: view.state,
            error: view.error.map(Into::into),
            plugin: view.plugin.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum IpcDetailEvent {
    Admission {
        mutation: String,
        request: DecimalU64,
        detail_outcome: Option<combine_protocol::DetailOutcome>,
    },
    State {
        views: Vec<IpcDetailView>,
    },
    Reply {
        call_id: u32,
        #[serde(flatten)]
        reply: Box<IpcDetailReply>,
    },
    Error {
        call_id: u32,
        operation: DetailOperation,
        code: ErrorCode,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "operation",
    content = "payload",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum IpcDetailReply {
    GetPanelResult {
        request: DecimalU64,
        result: IpcPanelResult,
    },
    GetKind {
        request: DecimalU64,
        hash: String,
        definition_json: String,
    },
    GetExecutionManifest {
        request: DecimalU64,
        manifest: IpcExecutionManifest,
    },
    ApprovePanel {
        request: DecimalU64,
        panel: String,
        manifest_hash: String,
    },
    RequestPanelRefresh {
        request: DecimalU64,
        panel: String,
        outcome: PanelRefreshRequestedOutcome,
    },
    RequestPage {
        request: DecimalU64,
        panel: String,
        #[serde(flatten)]
        outcome: IpcPageOutcome,
    },
}

impl From<DetailReply> for IpcDetailReply {
    fn from(reply: DetailReply) -> Self {
        match reply {
            DetailReply::Result(result) => Self::GetPanelResult {
                request: result.request.into(),
                result: result.into(),
            },
            DetailReply::Kind(kind) => Self::GetKind {
                request: kind.request.into(),
                hash: kind.hash,
                definition_json: kind.definition.as_str().to_owned(),
            },
            DetailReply::Manifest(manifest) => Self::GetExecutionManifest {
                request: manifest.request.into(),
                manifest: manifest.into(),
            },
            DetailReply::Approved(approved) => Self::ApprovePanel {
                request: approved.request.into(),
                panel: approved.panel,
                manifest_hash: approved.manifest_hash,
            },
            DetailReply::Refresh(refresh) => Self::RequestPanelRefresh {
                request: refresh.request.into(),
                panel: refresh.panel,
                outcome: refresh.outcome,
            },
            DetailReply::Page(page) => Self::RequestPage {
                request: page.request.into(),
                panel: page.panel,
                outcome: page.outcome.into(),
            },
        }
    }
}

pub(super) fn detail_event(delivery: &DetailDelivery) -> IpcPanelsEvent {
    let event = match delivery.event.clone() {
        DetailEvent::Admission {
            mutation,
            request,
            detail_outcome,
        } => IpcDetailEvent::Admission {
            mutation,
            request: request.into(),
            detail_outcome,
        },
        DetailEvent::State(views) => IpcDetailEvent::State {
            views: views.into_iter().map(Into::into).collect(),
        },
        DetailEvent::Reply { call_id, reply } => IpcDetailEvent::Reply {
            call_id,
            reply: Box::new(reply.into()),
        },
        DetailEvent::Error {
            call_id,
            operation,
            code,
            message,
        } => IpcDetailEvent::Error {
            call_id,
            operation,
            code,
            message: display_text(&message),
        },
    };
    IpcPanelsEvent::DetailModal {
        host_id: delivery.host.0.clone(),
        native_session: DecimalU64(delivery.native_session),
        space: delivery.space.clone(),
        token: delivery.token.clone(),
        activation: delivery.activation.into(),
        event,
    }
}

/// How a `request_page` ended, tagged by `outcome`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum IpcPageOutcome {
    Published {
        result_id: DecimalU64,
    },
    Failed {
        code: String,
        message: String,
    },
    Superseded,
    Refused {
        code: PageRefusalCode,
        message: String,
    },
}

impl From<PageRequestedOutcome> for IpcPageOutcome {
    fn from(outcome: PageRequestedOutcome) -> Self {
        match outcome {
            PageRequestedOutcome::Published { result_id } => IpcPageOutcome::Published {
                result_id: DecimalU64(result_id),
            },
            PageRequestedOutcome::Failed { code, message } => IpcPageOutcome::Failed {
                code,
                message: display_text(&message),
            },
            PageRequestedOutcome::Superseded => IpcPageOutcome::Superseded,
            PageRequestedOutcome::Refused { code, message } => IpcPageOutcome::Refused {
                code,
                message: display_text(&message),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum IpcSelectionOutcome {
    Applied {
        value_json: Option<String>,
    },
    Ignored {
        value_json: Option<String>,
    },
    Refused {
        code: combine_protocol::SelectionRefusalCode,
        message: String,
    },
    Unavailable {
        code: ErrorCode,
        message: String,
    },
}

pub fn session_event(
    host_id: &HostId,
    native_session: u64,
    event: SessionPanels,
) -> IpcPanelsEvent {
    match event {
        SessionPanels::List(list) => list_event(host_id, native_session, list),
        SessionPanels::Reply(reply) => reply_event(host_id, native_session, reply),
        SessionPanels::Thread(push) => thread_event(host_id, native_session, push),
        SessionPanels::Append(append) => append_event(host_id, native_session, append),
        SessionPanels::Replace(replace) => IpcPanelsEvent::Replace {
            host_id: host_id.0.clone(),
            native_session: DecimalU64(native_session),
            space: replace.space,
            panel: replace.panel,
            result_id: DecimalU64(replace.result_id),
            seq: DecimalU64(replace.seq),
            records: replace.records,
            updated_ms: replace.updated_ms,
        },
        SessionPanels::StreamState(state) => IpcPanelsEvent::StreamState {
            host_id: host_id.0.clone(),
            native_session: DecimalU64(native_session),
            space: state.space,
            panel: state.panel,
            result_id: DecimalU64(state.result_id),
            live: state.live,
            lines_dropped: DecimalU64(state.lines_dropped),
            points_skipped: DecimalU64(state.points_skipped),
        },
        SessionPanels::SelectionReply { pending, outcome }
        | SessionPanels::DetailSelection {
            pending, outcome, ..
        } => selection_reply_event(
            host_id,
            native_session,
            pending.space,
            pending.mutation,
            pending.key,
            outcome,
        ),
        SessionPanels::Detail(detail) => detail_event(&detail),
        SessionPanels::Reviews(reviews) => IpcPanelsEvent::ChangesReviews {
            host_id: host_id.0.clone(),
            native_session: DecimalU64(native_session),
            space: reviews.space,
            branch: reviews.branch,
            view: reviews.view.map(|view| Box::new(view.into())),
            error: reviews.error.map(Into::into),
            worktrees: reviews.worktrees.into_iter().map(Into::into).collect(),
        },
        SessionPanels::SelectionCleared(clear) => IpcPanelsEvent::SelectionCleared {
            host_id: host_id.0.clone(),
            native_session: DecimalU64(native_session),
            space: clear.space,
            key: clear.key,
            reason: clear.reason,
        },
    }
}

fn selection_reply_event(
    host_id: &HostId,
    native_session: u64,
    space: String,
    mutation: String,
    key: String,
    outcome: SelectionOutcome,
) -> IpcPanelsEvent {
    use combine_protocol::SelectionSetOutcome;
    let text = |value: combine_protocol::SelectionJson| {
        (!value.is_null()).then(|| value.as_str().to_owned())
    };
    let outcome = match outcome {
        SelectionOutcome::Semantic(SelectionSetOutcome::Applied { value }) => {
            IpcSelectionOutcome::Applied {
                value_json: text(value),
            }
        }
        SelectionOutcome::Semantic(SelectionSetOutcome::Ignored { value }) => {
            IpcSelectionOutcome::Ignored {
                value_json: text(value),
            }
        }
        SelectionOutcome::Semantic(SelectionSetOutcome::Refused { code, message }) => {
            IpcSelectionOutcome::Refused {
                code,
                message: display_text(&message),
            }
        }
        SelectionOutcome::Unavailable { code, message } => {
            IpcSelectionOutcome::Unavailable { code, message }
        }
    };
    IpcPanelsEvent::SelectionReply {
        host_id: host_id.0.clone(),
        native_session: DecimalU64(native_session),
        space,
        mutation,
        key,
        outcome,
    }
}

fn split_counts(counted: Option<ResultBytes>) -> (Option<Vec<u32>>, Option<u32>) {
    match counted {
        Some(ResultBytes { records, envelope }) => (Some(records), Some(envelope)),
        None => (None, None),
    }
}

pub fn list_event(host_id: &HostId, native_session: u64, panels: Panels) -> IpcPanelsEvent {
    IpcPanelsEvent::List {
        host_id: host_id.0.clone(),
        native_session: DecimalU64(native_session),
        request: panels.request.map(Into::into),
        list: panels.into(),
    }
}

pub fn space_plugins_event(host_id: &HostId, plugins: SpacePlugins) -> IpcPanelsEvent {
    IpcPanelsEvent::SpacePlugins {
        host_id: host_id.0.clone(),
        request: plugins.request.map(Into::into),
        plugins: plugins.into(),
    }
}

pub fn append_event(
    host_id: &HostId,
    native_session: u64,
    append: PanelResultAppend,
) -> IpcPanelsEvent {
    IpcPanelsEvent::Append {
        host_id: host_id.0.clone(),
        native_session: DecimalU64(native_session),
        space: append.space,
        panel: append.panel,
        result_id: DecimalU64(append.result_id),
        from_seq: DecimalU64(append.from_seq),
        record_bytes: array_bytes(append.records.as_str()),
        records: append.records,
        lines_dropped: DecimalU64(append.lines_dropped),
        kept: append.kept.map(DecimalU64),
        updated_ms: append.updated_ms,
    }
}

pub fn reply_event(host_id: &HostId, native_session: u64, reply: PanelReply) -> IpcPanelsEvent {
    let host_id = host_id.0.clone();
    match reply {
        PanelReply::Panel(panel) => IpcPanelsEvent::Panel {
            host_id,
            request: panel.request.into(),
            panel: panel.into(),
        },
        PanelReply::Result(result) => IpcPanelsEvent::Result {
            host_id,
            native_session: DecimalU64(native_session),
            request: result.request.into(),
            result: result.into(),
        },
        PanelReply::Kind(kind) => IpcPanelsEvent::Kind {
            host_id,
            native_session: DecimalU64(native_session),
            request: kind.request.into(),
            hash: kind.hash,
            definition_json: kind.definition.as_str().to_owned(),
        },
        PanelReply::Manifest(manifest) => IpcPanelsEvent::Manifest {
            host_id,
            request: manifest.request.into(),
            manifest: manifest.into(),
        },
        PanelReply::Approved(approved) => IpcPanelsEvent::Approved {
            host_id,
            request: approved.request.into(),
            space: approved.space,
            panel: approved.panel,
            manifest_hash: approved.manifest_hash,
        },
        PanelReply::Closed(closed) => IpcPanelsEvent::Closed {
            host_id,
            request: closed.request.into(),
            space: closed.space,
            panel: closed.panel,
        },
        PanelReply::Pinned(pinned) => IpcPanelsEvent::Pinned {
            host_id,
            request: pinned.request.into(),
            space: pinned.space,
            panel: pinned.panel,
        },
        PanelReply::Reopened(reopened) => IpcPanelsEvent::Reopened {
            host_id,
            request: reopened.request.into(),
            space: reopened.space,
            panel: reopened.panel,
        },
        PanelReply::Created(created) => IpcPanelsEvent::Created {
            host_id,
            request: created.request.into(),
            space: created.space,
            panel: created.panel,
        },
        PanelReply::Files(listed) => IpcPanelsEvent::Files {
            host_id,
            request: listed.request.into(),
            space: listed.space,
            files: listed.files,
            truncated: listed.truncated,
        },
        PanelReply::FileBase(found) => IpcPanelsEvent::FileBase {
            host_id,
            request: found.request.into(),
            path: found.path,
            base: found.base,
            commit: found.commit,
            result: found.result,
        },
        PanelReply::Snippet(found) => IpcPanelsEvent::Snippet {
            host_id,
            request: found.request.into(),
            result: found.result,
        },
        PanelReply::Worktrees(found) => IpcPanelsEvent::Worktrees {
            host_id,
            request: found.request.into(),
            result: found.result.into(),
        },
        PanelReply::WorktreeCount(count) => IpcPanelsEvent::WorktreeCount {
            host_id,
            request: count.request.into(),
            result: count.result.into(),
        },
        PanelReply::WorktreeChosen(chosen) => IpcPanelsEvent::WorktreeChosen {
            host_id,
            request: chosen.request.into(),
            result: chosen.result,
        },
        PanelReply::SettingSaved(saved) => IpcPanelsEvent::SettingSaved {
            host_id,
            request: saved.request.into(),
            space: saved.space,
            key: saved.key,
            approved: saved.approved,
        },
        PanelReply::ThreadDone(done) => thread_done_event(host_id, done),
        PanelReply::PageRequested(page) => IpcPanelsEvent::PageRequested {
            host_id,
            native_session: DecimalU64(native_session),
            request: page.request.into(),
            space: page.space,
            panel: page.panel,
            outcome: page.outcome.into(),
        },
        PanelReply::Refresh { pending, outcome } => match outcome {
            RefreshOutcome::Semantic(outcome) => IpcPanelsEvent::PanelRefreshRequested {
                host_id,
                native_session: DecimalU64(pending.native_session),
                request: pending.request.into(),
                space: pending.space,
                panel: pending.panel,
                token: pending.token,
                outcome,
            },
            RefreshOutcome::Error { code, message } => IpcPanelsEvent::PanelRefreshError {
                host_id,
                native_session: DecimalU64(pending.native_session),
                request: pending.request.into(),
                space: pending.space,
                panel: pending.panel,
                token: pending.token,
                code,
                message,
            },
        },
        PanelReply::Emit { pending, outcome } => match outcome {
            EmitOutcome::Appended(cursor) => IpcPanelsEvent::PanelEventEmitted {
                host_id,
                native_session: DecimalU64(pending.native_session),
                request: pending.request.into(),
                space: pending.space,
                panel: pending.panel,
                token: pending.token,
                cursor: IpcEventCursor {
                    epoch: DecimalU64(cursor.epoch),
                    seq: DecimalU64(cursor.seq),
                },
            },
            EmitOutcome::Error { code, message } => IpcPanelsEvent::PanelEventEmitError {
                host_id,
                native_session: DecimalU64(pending.native_session),
                request: pending.request.into(),
                space: pending.space,
                panel: pending.panel,
                token: pending.token,
                code,
                message,
            },
        },
        PanelReply::Error {
            request,
            code,
            message,
        } => IpcPanelsEvent::Error {
            host_id,
            request: request.into(),
            code,
            message,
        },
        PanelReply::Disconnected => IpcPanelsEvent::Disconnected {
            host_id,
            native_session: DecimalU64(native_session),
        },
    }
}

pub(super) fn emit<R: Runtime>(handle: &AppHandle<R>, event: IpcPanelsEvent) {
    try_emit(handle, event);
}

pub(super) fn try_emit<R: Runtime>(handle: &AppHandle<R>, event: IpcPanelsEvent) -> bool {
    if let Err(err) = handle.emit(PANELS_EVENT, event) {
        eprintln!("could not emit {PANELS_EVENT}: {err}");
        return false;
    }
    true
}

/// What the webview reports about drawing one revision.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IpcRenderReport {
    pub space: String,
    pub panel: String,
    pub revision: DecimalU64,
    pub status: RenderStatus,
    pub error: Option<IpcPanelError>,
}

fn clip(text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let end = (0..=max_bytes)
        .rev()
        .find(|&index| text.is_char_boundary(index))
        .unwrap_or(0);
    text[..end].to_string()
}

impl From<IpcPanelError> for PanelError {
    fn from(error: IpcPanelError) -> Self {
        PanelError {
            code: clip(error.code, REPORT_CODE_MAX_BYTES),
            message: clip(error.message, REPORT_TEXT_MAX_BYTES),
            line: error.line,
            column: error.column,
            snippet: error
                .snippet
                .map(|snippet| clip(snippet, REPORT_TEXT_MAX_BYTES)),
        }
    }
}

/// Where a later part of a file panel's text starts, and the revision it is a part of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IpcPanelPart {
    pub revision: DecimalU64,
    pub offset: u32,
}

impl From<IpcPanelPart> for PanelPart {
    fn from(part: IpcPanelPart) -> Self {
        PanelPart {
            revision: part.revision.0,
            offset: part.offset,
        }
    }
}

fn get(
    outbound: &Outbound,
    host_id: String,
    space: String,
    panel: String,
    from: Option<IpcPanelPart>,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::GetPanel(GetPanel {
                request,
                space,
                panel,
                from: from.map(Into::into),
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn get_result(
    outbound: &Outbound,
    host_id: String,
    space: String,
    panel: String,
    result_id: DecimalU64,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::GetPanelResult(GetPanelResult {
                request,
                space,
                panel,
                result_id: result_id.0,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn get_manifest(
    outbound: &Outbound,
    host_id: String,
    space: String,
    panel: String,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::GetExecutionManifest(GetExecutionManifest {
                request,
                space,
                panel,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn approve(
    outbound: &Outbound,
    host_id: String,
    space: String,
    panel: String,
    manifest_hash: String,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::ApprovePanel(ApprovePanel {
                request,
                space,
                panel,
                manifest_hash,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn close(
    outbound: &Outbound,
    host_id: String,
    space: String,
    panel: String,
    revision: DecimalU64,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::ClosePanel(ClosePanel {
                request,
                space,
                panel,
                revision: revision.0,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn pin(
    outbound: &Outbound,
    host_id: String,
    space: String,
    panel: String,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::PinPanel(PinPanel {
                request,
                space,
                panel,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn reopen(
    outbound: &Outbound,
    host_id: String,
    space: String,
    panel: String,
    tile: Option<String>,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::ReopenPanel(ReopenPanel {
                request,
                space,
                panel,
                tile,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn create_place(
    outbound: &Outbound,
    host_id: String,
    space: String,
    plugin: String,
    params: CreateParams,
    title: Option<String>,
    tile: Option<String>,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::CreateAndPlace(CreateAndPlace {
                request,
                space,
                plugin,
                params,
                title,
                tile,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn open_at(
    outbound: &Outbound,
    host_id: String,
    space: String,
    path: String,
    tile: Option<String>,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::OpenFile(OpenFile {
                request,
                space,
                path,
                tile,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn list_markdown(
    outbound: &Outbound,
    host_id: String,
    space: String,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::ListFiles(ListFiles { request, space })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

/// Where a later part of a text at the base starts, and the blob it is a part of.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IpcBasePart {
    pub blob: String,
    pub offset: u32,
}

fn snippet(
    outbound: &Outbound,
    host_id: String,
    space: String,
    panel: String,
    url: String,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::GetSnippet(GetSnippet {
                request,
                space,
                panel,
                url,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn worktrees(outbound: &Outbound, host_id: String, space: String) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::ListWorktrees(ListWorktrees { request, space })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn worktree_count(
    outbound: &Outbound,
    host_id: String,
    space: String,
    panel: String,
    path: Option<String>,
    files: bool,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::CountWorktree(CountWorktree {
                request,
                space,
                panel,
                path,
                files,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn worktree_choice(
    outbound: &Outbound,
    host_id: String,
    space: String,
    panel: String,
    path: Option<String>,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::ChooseWorktree(ChooseWorktree {
                request,
                space,
                panel,
                path,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn file_base(
    outbound: &Outbound,
    host_id: String,
    space: String,
    panel: String,
    known: Option<String>,
    from: Option<IpcBasePart>,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::GetFileBase(GetFileBase {
                request,
                space,
                panel,
                known,
                from: from.map(|from| BasePart {
                    blob: from.blob,
                    offset: from.offset,
                }),
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn save(
    outbound: &Outbound,
    host_id: String,
    space: String,
    key: String,
    value: ScalarValue,
    expected: Option<ScalarValue>,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::SaveSetting(SaveSetting {
                request,
                space,
                key,
                value,
                expected,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

fn report(outbound: &Outbound, host_id: String, report: IpcRenderReport) -> Result<(), String> {
    let error = match report.status {
        RenderStatus::Rendered => None,
        RenderStatus::RenderFailed => report.error.map(Into::into),
    };
    outbound
        .send_untracked(
            &HostId(host_id),
            ClientMessage::ReportRender(ReportRender {
                space: report.space,
                panel: report.panel,
                revision: report.revision.0,
                status: report.status,
                error,
            }),
        )
        .map_err(|err| err.to_string())
}

/// Asks a host for one panel's source, or with `from` for a later part of a file panel's. The
/// panel arrives as a `panels-changed` event; the
/// result is the request ID it carries.
#[tauri::command]
pub fn get_panel(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    from: Option<IpcPanelPart>,
) -> Result<DecimalU64, String> {
    get(&service.outbound(), host_id, space, panel, from)
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum IpcDetailSelection {
    Row(IpcDetailRow),
    Related(#[serde(deserialize_with = "detail_object")] IpcRelatedDetail),
}

/// Where a plain gesture's value was chosen: a record of one result of a panel.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IpcChosenIn {
    panel: String,
    result_id: DecimalU64,
    row: u16,
}

impl From<IpcChosenIn> for combine_protocol::ChosenIn {
    fn from(chosen: IpcChosenIn) -> Self {
        Self {
            panel: chosen.panel,
            result_id: chosen.result_id.0,
            row: chosen.row,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IpcDetailRow {
    token: String,
    source_panel: String,
    first_result_id: DecimalU64,
    row_result_id: DecimalU64,
    row_index: u16,
    #[serde(default, deserialize_with = "present_decimal")]
    target_generation: Option<DecimalU64>,
    /// The layout tab the window shows.
    #[serde(default)]
    layout_tab: Option<String>,
    /// The panels it shows there.
    #[serde(default)]
    shown_panels: Option<Vec<String>>,
}

impl IpcDetailRow {
    fn message(
        self,
        request: combine_protocol::RequestId,
        space: String,
        key: String,
        value: combine_protocol::SelectionJson,
    ) -> combine_protocol::SelectDetailRow {
        let mut message = combine_protocol::SelectDetailRow::new(
            request,
            space,
            key,
            value,
            self.source_panel,
            self.first_result_id.0,
            self.row_result_id.0,
            self.row_index,
            self.target_generation.map(|g| g.0),
        );
        message.layout_tab = self.layout_tab;
        message.shown_panels = self.shown_panels;
        message
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IpcRelatedDetail {
    token: String,
    source_panel: String,
    first_result_id: DecimalU64,
    #[serde(default, deserialize_with = "present_decimal")]
    target_generation: Option<DecimalU64>,
    #[serde(deserialize_with = "detail_object")]
    related: IpcRelatedLocator,
    #[serde(default)]
    layout_tab: Option<String>,
    #[serde(default)]
    shown_panels: Option<Vec<String>>,
}

impl IpcRelatedDetail {
    fn message(
        self,
        request: combine_protocol::RequestId,
        space: String,
    ) -> combine_protocol::SelectRelatedDetail {
        let mut message = combine_protocol::SelectRelatedDetail::new(
            request,
            space,
            self.source_panel,
            self.first_result_id.0,
            self.target_generation.map(|g| g.0),
            combine_protocol::RelatedDetailLocator {
                list: self.related.list,
                index: self.related.index,
                source_activation: self
                    .related
                    .source_activation
                    .map(|id| combine_protocol::RequestId(id.0)),
            },
        );
        message.layout_tab = self.layout_tab;
        message.shown_panels = self.shown_panels;
        message
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IpcRelatedLocator {
    list: combine_protocol::RelatedDetailList,
    index: u8,
    #[serde(default, deserialize_with = "present_decimal")]
    source_activation: Option<DecimalU64>,
}

fn detail_object<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    struct Object<T>(std::marker::PhantomData<T>);

    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Object<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a detail locator object")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_map(Object(std::marker::PhantomData))
}

/// Queues a selection on exactly the native registration named by the webview. The semantic
/// or operational outcome arrives on the existing ordered panels event stream.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn set_selection(
    service: State<'_, HostsService>,
    invoke: Request<'_>,
    host_id: String,
    native_session: DecimalU64,
    space: String,
    mutation: String,
    key: Option<String>,
    value_json: Option<String>,
    reason: combine_protocol::SelectionReason,
    expected_json: Option<String>,
    chosen_in: Option<IpcChosenIn>,
    detail: Option<IpcDetailSelection>,
) -> Result<DecimalU64, String> {
    if let Some(IpcDetailSelection::Related(detail)) = detail {
        let closed = matches!(invoke.body(), InvokeBody::Json(serde_json::Value::Object(args))
            if args.keys().all(|field| matches!(field.as_str(),
                "hostId" | "nativeSession" | "space" | "mutation" | "reason" | "detail")));
        if reason != combine_protocol::SelectionReason::Gesture || !closed {
            return Err("related detail selection takes only a source locator and gesture".into());
        }
        return service
            .outbound()
            .send_related_selection(
                &HostId(host_id),
                native_session.0,
                mutation,
                detail.token.clone(),
                |request| detail.message(request, space),
            )
            .map(Into::into);
    }
    let key = key.ok_or("selection needs a key")?;
    let value =
        combine_protocol::SelectionJson::new(value_json.unwrap_or_else(|| "null".to_string()))
            .map_err(|error| error.to_string())?;
    let expected = expected_json
        .map(combine_protocol::SelectionJson::new)
        .transpose()
        .map_err(|error| error.to_string())?;
    if let Some(IpcDetailSelection::Row(detail)) = detail {
        if reason != combine_protocol::SelectionReason::Gesture || expected.is_some() {
            return Err("detail selection needs an unconditional gesture".into());
        }
        return service
            .outbound()
            .send_detail_selection(
                &HostId(host_id),
                native_session.0,
                mutation,
                detail.token.clone(),
                |request| detail.message(request, space, key, value),
            )
            .map(Into::into);
    }
    service
        .outbound()
        .send_selection(&HostId(host_id), native_session.0, mutation, |request| {
            combine_protocol::SetSelection {
                request,
                space,
                key,
                value,
                reason,
                expected,
                chosen_in: chosen_in.map(Into::into),
            }
        })
        .map(Into::into)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn detail_modal_call(
    service: State<'_, HostsService>,
    host_id: String,
    native_session: DecimalU64,
    space: String,
    token: String,
    call: DetailCall,
) -> Result<Option<DecimalU64>, String> {
    service
        .outbound()
        .detail_call(&HostId(host_id), native_session.0, space, token, call)
        .map(|request| request.map(Into::into))
}

/// Asks a host for a plugin panel's current result, as announced under `result_id`. The result
/// arrives as a `panels-changed` event; the return value is the request ID it carries.
#[tauri::command]
pub fn get_panel_result(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    result_id: DecimalU64,
) -> Result<DecimalU64, String> {
    get_result(&service.outbound(), host_id, space, panel, result_id)
}

/// Asks a host for the page after the one the webview last drew, by that page's `next_cursor`.
/// The answer arrives as a `page_requested` `panels-changed` event; the return value is the
/// request ID it carries.
#[tauri::command]
pub fn request_page(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    cursor: String,
) -> Result<DecimalU64, String> {
    service
        .outbound()
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::RequestPage(RequestPage {
                request,
                space,
                panel,
                cursor,
            })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

/// Queues a refresh for the committed draw on this registration, or with no `result_id` a
/// Retry of a panel with no result (#425), naming the `revision` it was shown failing. Only `panels-changed` reports admission or refusal;
/// the invoke result just says the request was queued.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn request_panel_refresh(
    service: State<'_, HostsService>,
    host_id: String,
    native_session: DecimalU64,
    space: String,
    panel: String,
    result_id: Option<DecimalU64>,
    revision: Option<DecimalU64>,
    target_generation: Option<DecimalU64>,
    provenance: PanelRefreshProvenance,
    token: String,
) -> Result<(), String> {
    check_refresh_retry(
        result_id.as_ref(),
        revision.as_ref(),
        target_generation.as_ref(),
        provenance,
    )?;
    service
        .outbound()
        .send_refresh(&HostId(host_id), native_session.0, token, |request| {
            RequestPanelRefresh {
                request,
                space,
                panel,
                result_id: result_id.map(|id| id.0),
                revision: revision.map(|revision| revision.0),
                target_generation: target_generation.map(|generation| generation.0),
                provenance,
            }
        })
}

/// Enqueues emission for a committed draw; `panels-changed` carries the append receipt.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn emit_panel_event(
    service: State<'_, HostsService>,
    host_id: String,
    native_session: DecimalU64,
    space: String,
    panel: String,
    result_id: DecimalU64,
    target_generation: Option<DecimalU64>,
    topic: String,
    payload_json: String,
    token: String,
) -> Result<(), String> {
    let invalid = || "the event payload must be a JSON object of at most 16384 bytes".to_owned();
    let payload = EventPayload::new(&payload_json).map_err(|_| invalid())?;
    if !payload.as_str().is_some_and(|raw| raw.starts_with('{')) {
        return Err(invalid());
    }
    service
        .outbound()
        .send_emit(&HostId(host_id), native_session.0, token, |request| {
            EmitEvent {
                request,
                space,
                panel,
                result_id: result_id.0,
                target_generation: target_generation.map(|generation| generation.0),
                topic,
                payload,
            }
        })
}

/// Asks a host for the exact definition of `hash`. The reply arrives as a `panels-changed`
/// event; the return value is the request ID it carries.
#[tauri::command]
pub fn get_kind(
    service: State<'_, HostsService>,
    host_id: String,
    hash: String,
) -> Result<DecimalU64, String> {
    service
        .outbound()
        .send(&HostId(host_id), RequestKind::Panel, |request| {
            ClientMessage::GetKind(GetKind { request, hash })
        })
        .map(Into::into)
        .map_err(|err| err.to_string())
}

/// Asks a host what approving a plugin panel would approve. The manifest arrives as a
/// `panels-changed` event; the return value is the request ID it carries.
#[tauri::command]
pub fn get_execution_manifest(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
) -> Result<DecimalU64, String> {
    get_manifest(&service.outbound(), host_id, space, panel)
}

/// Approves a plugin panel's manifest as the user, naming the hash the approval sheet showed.
/// The answer arrives as a `panels-changed` event; the return value is the request ID it carries.
#[tauri::command]
pub fn approve_panel(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    manifest_hash: String,
) -> Result<DecimalU64, String> {
    approve(&service.outbound(), host_id, space, panel, manifest_hash)
}

/// Asks a host to close a panel, as it was when the user was asked: the daemon refuses the close
/// if the panel has changed since `revision`. The answer arrives as a `panels-changed` event; the
/// result is the request ID it carries.
#[tauri::command]
pub fn close_panel(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    revision: DecimalU64,
) -> Result<DecimalU64, String> {
    close(&service.outbound(), host_id, space, panel, revision)
}

/// Asks a host to keep a scratch panel in the project. The answer arrives as a `panels-changed`
/// event; the result is the request ID it carries.
#[tauri::command]
pub fn pin_panel(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
) -> Result<DecimalU64, String> {
    pin(&service.outbound(), host_id, space, panel)
}

/// Asks a host to show a closed panel again, in `tile` when the webview names one. The answer
/// arrives as a `panels-changed` event; the result is the request ID it carries.
#[tauri::command]
pub fn reopen_panel(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    tile: Option<String>,
) -> Result<DecimalU64, String> {
    reopen(&service.outbound(), host_id, space, panel, tile)
}

/// Asks a host to make a panel from a plugin's panel type and place it in `tile` (or wherever the
/// daemon picks when the webview names none). The answer arrives as a `panels-changed` event; the
/// result is the request ID it carries.
#[tauri::command]
pub fn create_and_place(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    plugin: String,
    params: CreateParams,
    title: Option<String>,
    tile: Option<String>,
) -> Result<DecimalU64, String> {
    create_place(
        &service.outbound(),
        host_id,
        space,
        plugin,
        params,
        title,
        tile,
    )
}

/// Asks a host to open a project file in its panel and place it in `tile` (or wherever the daemon
/// picks when the webview names none). The answer arrives as a `panels-changed` event; the result
/// is the request ID it carries.
#[tauri::command]
pub fn open_file(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    path: String,
    tile: Option<String>,
) -> Result<DecimalU64, String> {
    open_at(&service.outbound(), host_id, space, path, tile)
}

/// Asks a host for a project's Markdown files. The answer arrives as a `panels-changed` event; the
/// result is the request ID it carries.
#[tauri::command]
pub fn list_files(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
) -> Result<DecimalU64, String> {
    list_markdown(&service.outbound(), host_id, space)
}

/// Asks a host what a file panel's file is at the commit its space compares with, or with `from`
/// for a later part of its text. `known` is the blob the webview has. The answer arrives as a
/// `panels-changed` event; the result is the request ID it carries.
#[tauri::command]
pub fn get_file_base(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    known: Option<String>,
    from: Option<IpcBasePart>,
) -> Result<DecimalU64, String> {
    file_base(&service.outbound(), host_id, space, panel, known, from)
}

/// Asks a host for the lines a permalink in a Markdown panel names. The answer arrives as a
/// `panels-changed` event; the result is the request ID it carries.
#[tauri::command]
pub fn get_snippet(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    url: String,
) -> Result<DecimalU64, String> {
    snippet(&service.outbound(), host_id, space, panel, url)
}

/// Asks a host for the worktrees of a space's git repository. The answer arrives as a
/// `panels-changed` event; the result is the request ID it carries.
#[tauri::command]
pub fn list_worktrees(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
) -> Result<DecimalU64, String> {
    worktrees(&service.outbound(), host_id, space)
}

/// Asks a host when a worktree changed and, with `files`, how many files differ in it, for one
/// local changes panel; no path stops the count that runs for it. The answer arrives as `list_worktrees`'s does.
#[tauri::command]
pub fn count_worktree(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    path: Option<String>,
    files: bool,
) -> Result<DecimalU64, String> {
    worktree_count(&service.outbound(), host_id, space, panel, path, files)
}

/// Makes a local changes panel show a worktree, or the space's folder for no path. The answer
/// arrives as `list_worktrees`'s does.
#[tauri::command]
pub fn choose_worktree(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    panel: String,
    path: Option<String>,
) -> Result<DecimalU64, String> {
    worktree_choice(&service.outbound(), host_id, space, panel, path)
}

/// Asks a host to save one of a space's settings, as it was shown: the daemon refuses the save if
/// the file's value is no longer `expected` (`None` means the key is absent). The answer arrives
/// as a `panels-changed` event; the result is the request ID it carries.
#[tauri::command]
pub fn save_setting(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    key: String,
    value: ScalarValue,
    expected: Option<ScalarValue>,
) -> Result<DecimalU64, String> {
    save(&service.outbound(), host_id, space, key, value, expected)
}

/// Tells the host whether this client drew a panel's revision. The daemon doesn't answer.
#[tauri::command]
pub fn report_render(
    service: State<'_, HostsService>,
    host_id: String,
    report: IpcRenderReport,
) -> Result<(), String> {
    self::report(&service.outbound(), host_id, report)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::sync::Arc;

    use combine_protocol::{
        ColumnKind, Kind, KindDefinition, PagePlugin, PanelApproved, PanelClosed, PanelCreated,
        PanelPinned, PanelReopened, PanelResultReplace, PanelStreamState, ParamSource, PluginHome,
        RequestId, ResultColumn, SettingSaved,
    };
    use serde_json::{json, Value};

    use super::*;
    use crate::hosts::outbound::{Outgoing, Registration};

    fn fixture(name: &str) -> Value {
        let path = format!("{}/../web/test/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    fn summaries() -> Vec<PanelSummary> {
        vec![
            PanelSummary {
                id: "classes".to_string(),
                title: Some("Class diagram".to_string()),
                renderer: Renderer::Mermaid,
                revision: 9_007_199_254_740_993,
                state: PanelState::Failed,
                error: Some(PanelError {
                    code: "syntax".to_string(),
                    message: "unexpected token".to_string(),
                    line: Some(2),
                    column: Some(11),
                    snippet: Some("  A -> B".to_string()),
                }),
                created_by: Some(CreatedBy::Agent {
                    slot: Some("claude".to_string()),
                }),
                lifetime: PanelLifetime::Persistent,
                plugin: None,
                file: None,
                page: None,
            },
            PanelSummary {
                id: "notes".to_string(),
                title: None,
                renderer: Renderer::Markdown,
                revision: 12,
                state: PanelState::Validated,
                error: None,
                created_by: Some(CreatedBy::User),
                lifetime: PanelLifetime::Scratch,
                plugin: None,
                file: None,
                page: None,
            },
        ]
    }

    fn list(request: Option<u64>) -> Panels {
        Panels {
            request: request.map(RequestId),
            space: "/work".to_string(),
            panels: summaries(),
            closed: vec![ClosedPanel {
                id: "old".to_string(),
                title: Some("Old diagram".to_string()),
                renderer: Renderer::Mermaid,
            }],
            skipped: vec![SkippedPanel {
                panel: "broken".to_string(),
                reason: "panel.json can't be used".to_string(),
            }],
            error: None,
        }
    }

    fn notes(request: u64) -> Panel {
        Panel {
            request: RequestId(request),
            space: "/work".to_string(),
            id: "notes".to_string(),
            revision: 12,
            renderer: Renderer::Markdown,
            source: "# Notes\n".to_string(),
            state: PanelState::Validated,
            error: None,
            descriptor: None,
            result: None,
            next: None,
        }
    }

    #[test]
    fn an_announcement_carries_what_its_result_is_of() {
        let mut list = plugin_list();
        let mut announcement = list
            .panels
            .remove(0)
            .plugin
            .and_then(|plugin| plugin.announcement)
            .expect("an announcement");
        let sent = |announcement: &ResultAnnouncement| {
            serde_json::to_value(IpcResultAnnouncement::from(announcement.clone()))
                .expect("it serializes")
        };
        assert_eq!(sent(&announcement).get("subject"), None);
        announcement.subject = Some(Box::new(Subject {
            id: "0123456789abcdef".into(),
            label: "acme/widgets#12".into(),
            worktree: None,
        }));
        assert_eq!(
            sent(&announcement)["subject"],
            serde_json::json!({ "id": "0123456789abcdef", "label": "acme/widgets#12" })
        );
    }

    fn plugin_list() -> Panels {
        let summary = |id: &str, title: Option<&str>, revision, state, plugin| PanelSummary {
            id: id.to_string(),
            title: title.map(str::to_string),
            renderer: Renderer::Records,
            revision,
            state,
            error: None,
            created_by: Some(CreatedBy::User),
            lifetime: PanelLifetime::Persistent,
            plugin: Some(plugin),
            file: None,
            page: None,
        };
        let mut listing = Panels {
            request: None,
            space: "/work".to_string(),
            panels: vec![
                summary(
                    "prs",
                    Some("Pull requests"),
                    3,
                    PanelState::Validated,
                    PluginPanel {
                        reference: "gh@1/prs".to_string(),
                        kind: None,
                        refresh: Some(PanelRefresh {
                            policy: RefreshKind::Interval,
                            interval_secs: Some(60),
                        }),
                        manifest_hash: Some("cd".repeat(32)),
                        announcement: Some(ResultAnnouncement {
                            result_id: 9_007_199_254_740_993,
                            generation: 4,
                            target_generation: Some(4),
                            descriptor_hash: "ab".repeat(32),
                            record_type: "combine/row@1".to_string(),
                            bytes: 2048,
                            records: 12,
                            errors: 1,
                            records_capped: false,
                            as_of_ms: 1_767_225_600_000,
                            finished_ms: 1_767_225_601_500,
                            mark: ResultMark::Current,
                            fresh_publication: true,
                            later_pages: Vec::new(),
                            subject: None,
                            changes: None,
                        }),
                        selection_empty: false,
                        failed_generation: None,
                        source_approval: None,
                        worktree: None,
                        topics: None,
                    },
                ),
                summary(
                    "fresh",
                    None,
                    1,
                    PanelState::Untrusted,
                    PluginPanel {
                        reference: "gh@1/issues".to_string(),
                        kind: Some(PanelKind {
                            id: "gh/issues".to_string(),
                            hash: "ef".repeat(32),
                        }),
                        refresh: None,
                        manifest_hash: None,
                        announcement: None,
                        selection_empty: false,
                        failed_generation: None,
                        source_approval: Some(Box::new(PluginTarget {
                            name: "gh".to_string(),
                            scope: PluginHome::Project {
                                path: "/work".to_string(),
                            },
                        })),
                        worktree: None,
                        topics: Some(Box::new("agent.status agent/*".to_owned())),
                    },
                ),
            ],
            closed: Vec::new(),
            skipped: Vec::new(),
            error: None,
        };
        let mut retained = listing.panels[0].clone();
        retained.id = "retained".to_string();
        let plugin = retained.plugin.as_mut().unwrap();
        let announcement = plugin.announcement.as_mut().unwrap();
        announcement.target_generation = Some(u64::MAX);
        announcement.mark = ResultMark::Stale;
        announcement.fresh_publication = false;
        announcement.changes = Some(Box::new(ResultChanges {
            base: "origin/main".to_string(),
            commit: Some("1a2b3c4".repeat(5)),
            branch: None,
            doing: Some(GitOperation::CherryPick),
            conflicts: 2,
            new_files_left_out: 204,
            prefix: "app/".to_string(),
            worktree: Some("/tmp/fix-login".to_string()),
        }));

        let mut empty = retained.clone();
        empty.id = "empty".to_string();
        let plugin = empty.plugin.as_mut().unwrap();
        plugin.announcement = None;
        plugin.selection_empty = true;
        listing.panels.extend([retained, empty]);
        listing
    }

    fn pulled_result() -> PanelResult {
        PanelResult {
            request: RequestId(14),
            space: "/work".to_string(),
            panel: "prs".to_string(),
            result_id: 9_007_199_254_740_993,
            descriptor_hash: "ab".repeat(32),
            kind_hash: None,
            descriptor: ResultDescriptor {
                record_type: "combine/row@1".to_string(),
                columns: Some(vec![
                    ResultColumn {
                        id: "title".to_string(),
                        label: "Title".to_string(),
                        kind: ColumnKind::Text,
                        highlight: false,
                    },
                    ResultColumn {
                        id: "state".to_string(),
                        label: "State".to_string(),
                        kind: ColumnKind::State,
                        highlight: false,
                    },
                ]),
                x_axis: None,
                y_axis: None,
            },
            result: ResultJson::new(
                r#"{"schema":"combine/row@1","records":[{"title":"Fix it","state":"open"}],"errors":[]}"#
                    .to_string(),
            )
            .expect("result"),
            appended: 12,
            lines_dropped: 3,
            stream: None,
        }
    }

    fn chart_result() -> PanelResult {
        PanelResult {
            request: RequestId(24),
            space: "/work".to_string(),
            panel: "cpu".to_string(),
            result_id: 8,
            descriptor_hash: "ab".repeat(32),
            kind_hash: None,
            descriptor: ResultDescriptor {
                record_type: "combine/series@1".to_string(),
                columns: None,
                x_axis: Some(combine_protocol::XAxis::Time),
                y_axis: combine_protocol::YAxis::new(0.0, 100.0).map(Box::new),
            },
            result: ResultJson::new(
                r#"[{"series":"user","x":"2026-12-30T10:00:00Z","y":1.5}]"#.to_string(),
            )
            .expect("result"),
            appended: 42,
            lines_dropped: 2,
            stream: Some(Box::new(combine_protocol::ResultStream {
                live: true,
                points_skipped: 12,
                updated_ms: Some(1_798_621_200_123),
            })),
        }
    }

    fn pulled_manifest() -> ExecutionManifest {
        ExecutionManifest {
            request: RequestId(15),
            space: "/work".to_string(),
            panel: "prs".to_string(),
            manifest_hash: "cd".repeat(32),
            approved: false,
            manifest: r#"{"version":1}"#.to_string(),
            params: vec![ManifestParam {
                name: "state".to_string(),
                value: json!("open"),
                from: ParamSource::Setting,
                setting: Some("gh.state".to_string()),
            }],
            unapproved_settings: vec!["gh.state".to_string()],
            also: vec!["issues".to_string()],
            every_space: false,
        }
    }

    fn kind_result() -> PanelResult {
        PanelResult {
            request: RequestId(20),
            space: "/work".to_string(),
            panel: "fresh".to_string(),
            result_id: 9_007_199_254_740_994,
            descriptor_hash: "cd".repeat(32),
            kind_hash: Some("ef".repeat(32).into_boxed_str()),
            descriptor: ResultDescriptor {
                record_type: "combine/log@1".to_string(),
                columns: None,
                x_axis: None,
                y_axis: None,
            },
            result: ResultJson::new(
                r#"{"type":"combine/log@1","records":[{"at":"2026-01-01T00:00:00Z","text":"Issue opened"}]}"#
                    .to_string(),
            )
            .expect("result"),
            appended: 0,
            lines_dropped: 0,
            stream: None,
        }
    }

    #[test]
    fn ipc_contract_names_match_fixture() {
        let contract = fixture("ipc-contract.json");
        assert_eq!(contract["panelsEvent"], PANELS_EVENT);
        assert_eq!(contract["commands"]["getPanel"], stringify!(get_panel));
        assert_eq!(
            contract["commands"]["reportRender"],
            stringify!(report_render)
        );
        assert_eq!(
            contract["commands"]["getPanelResult"],
            stringify!(get_panel_result)
        );
        assert_eq!(contract["commands"]["getKind"], stringify!(get_kind));
        assert_eq!(
            contract["commands"]["getExecutionManifest"],
            stringify!(get_execution_manifest)
        );
        assert_eq!(
            contract["commands"]["approvePanel"],
            stringify!(approve_panel)
        );
        assert_eq!(contract["commands"]["closePanel"], stringify!(close_panel));
        assert_eq!(contract["commands"]["pinPanel"], stringify!(pin_panel));
        assert_eq!(
            contract["commands"]["reopenPanel"],
            stringify!(reopen_panel)
        );
        assert_eq!(
            contract["commands"]["createAndPlace"],
            stringify!(create_and_place)
        );
        assert_eq!(contract["commands"]["openFile"], stringify!(open_file));
        assert_eq!(contract["commands"]["listFiles"], stringify!(list_files));
        assert_eq!(
            contract["commands"]["getFileBase"],
            stringify!(get_file_base)
        );
        assert_eq!(contract["commands"]["getSnippet"], stringify!(get_snippet));
        assert_eq!(
            contract["commands"]["listWorktrees"],
            stringify!(list_worktrees)
        );
        assert_eq!(
            contract["commands"]["countWorktree"],
            stringify!(count_worktree)
        );
        assert_eq!(
            contract["commands"]["chooseWorktree"],
            stringify!(choose_worktree)
        );
        assert_eq!(
            contract["commands"]["saveSetting"],
            stringify!(save_setting)
        );
        assert_eq!(
            contract["commands"]["setSelection"],
            stringify!(set_selection)
        );
        assert_eq!(
            contract["commands"]["detailModalCall"],
            stringify!(detail_modal_call)
        );
        assert_eq!(
            contract["commands"]["requestPage"],
            stringify!(request_page)
        );
    }

    fn paged_list() -> Panels {
        let mut list = plugin_list();
        list.panels.truncate(1);
        let panel = &mut list.panels[0];
        panel.id = "issues".to_string();
        let announcement = panel
            .plugin
            .as_mut()
            .and_then(|plugin| plugin.announcement.as_mut())
            .expect("the first panel announces a result");
        announcement.later_pages = vec![9_007_199_254_740_993, 9_007_199_254_740_995];
        list
    }

    #[test]
    fn detail_event_shapes_match_the_closed_fixture() {
        use combine_protocol::{
            DaemonMessage, DetailModalState, DetailModalView, DetailOutcome, Kind, KindDefinition,
            PageRequested, PanelApproved, PanelRefreshRequested, SelectDetailRow, SelectionJson,
            WatchLayout, WireMessage,
        };
        use serde_json::Map;

        let host = HostId("host-1".into());
        let outbound = Arc::new(Outbound::default());
        let (tx, _rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        let watch = outbound
            .send(&host, RequestKind::Layout, |request| {
                ClientMessage::WatchLayout(WatchLayout {
                    request,
                    space: "/work".into(),
                })
            })
            .unwrap();
        registration.watch_answer(watch, "/work");
        let activation = outbound
            .send_detail_selection(
                &host,
                1,
                "gesture-1".into(),
                "0123456789abcdef0123456789abcdef".into(),
                |request| {
                    SelectDetailRow::new(
                        request,
                        "/work".into(),
                        "selected_issue".into(),
                        SelectionJson::new(r#"{"id":18446744073709551615}"#.into()).unwrap(),
                        "issues".into(),
                        1,
                        1,
                        0,
                        None,
                    )
                },
            )
            .unwrap();
        let panel = "@detail/7/0";
        let mut plugin = paged_list().panels.remove(0).plugin.unwrap();
        plugin.kind = plugin_list().panels.remove(1).plugin.unwrap().kind;
        plugin.reference = "gh@2/issue-detail".into();
        plugin.source_approval = Some(Box::new(PluginTarget {
            name: "gh".into(),
            scope: PluginHome::Host {},
        }));
        let snapshot = DaemonMessage::DetailModalState(DetailModalState {
            space: "/work".into(),
            activation,
            views: vec![DetailModalView {
                panel: panel.into(),
                title: " Issue detail ".into(),
                state: PanelState::Failed,
                error: Some(PanelError {
                    code: "loader_failed".into(),
                    message: " issue detail refresh failed ".into(),
                    line: Some(7),
                    column: Some(5),
                    snippet: Some("    line".into()),
                }),
                plugin,
            }],
        });
        let (DaemonMessage::DetailModalState(snapshot), _) =
            DaemonMessage::decode(&snapshot.encode().unwrap()).unwrap()
        else {
            panic!("detail state frame")
        };
        let captured = registration.detail_state(snapshot).unwrap();
        let encode = |event| {
            let mut delivery = captured.clone();
            delivery.event = event;
            serde_json::to_value(detail_event(&delivery)).unwrap()
        };
        let admission = |detail_outcome| {
            encode(DetailEvent::Admission {
                mutation: "gesture-1".into(),
                request: activation,
                detail_outcome,
            })
        };
        let answer = |call_id, reply| encode(DetailEvent::Reply { call_id, reply });
        let request = |call_id: u32| RequestId((1u64 << 63) + 2 + u64::from(call_id));
        let mut result = pulled_result();
        result.panel = panel.into();
        result.request = request(1);
        let mut manifest = pulled_manifest();
        manifest.panel = panel.into();
        manifest.request = request(3);
        let refresh = |outcome| {
            answer(
                5,
                DetailReply::Refresh(PanelRefreshRequested {
                    request: request(5),
                    panel: panel.into(),
                    space: "/work".into(),
                    outcome,
                }),
            )
        };
        let page = |outcome| {
            answer(
                6,
                DetailReply::Page(PageRequested {
                    request: request(6),
                    panel: panel.into(),
                    space: "/work".into(),
                    outcome,
                }),
            )
        };
        let mut events: Map<String, Value> = [
            ("admissionOpened", admission(Some(DetailOutcome::Opened))),
            ("admissionRefused", admission(None)),
            ("stateActive", serde_json::to_value(detail_event(&captured)).unwrap()),
            ("stateRetired", encode(DetailEvent::State(vec![]))),
            ("result", answer(1, DetailReply::Result(result))),
            ("kind", answer(2, DetailReply::Kind(Kind {
                request: request(2), hash: "ef".repeat(32),
                definition: KindDefinition::new(r#"{"version":1, "title":"Issues", "record":"combine/log@1", "view":{}}"#.into()).unwrap(),
            }))),
            ("manifest", answer(3, DetailReply::Manifest(manifest))),
            ("approved", answer(4, DetailReply::Approved(PanelApproved {
                request: request(4), panel: panel.into(), space: "/work".into(), manifest_hash: "cd".repeat(32),
            }))),
            ("refreshAdmitted", refresh(PanelRefreshRequestedOutcome::Admitted)),
            ("refreshIgnored", refresh(PanelRefreshRequestedOutcome::Ignored)),
            ("pagePublished", page(PageRequestedOutcome::Published { result_id: 9_007_199_254_740_995 })),
            ("pageFailed", page(PageRequestedOutcome::Failed { code: "loader_failed".into(), message: " the loader exited with status 1 ".into() })),
            ("pageSuperseded", page(PageRequestedOutcome::Superseded)),
            ("pageRefused", page(PageRequestedOutcome::Refused {
                code: PageRefusalCode::NotOffered,
                message: "the cursor isn't the panel's next page; the list has changed since it was shown".into(),
            })),
        ].into_iter().map(|(name, event)| (name.into(), event)).collect();
        let mut errors = Map::new();
        for (i, (op, code, message)) in [
            (
                DetailOperation::GetPanelResult,
                ErrorCode::ResultGone,
                "the result is gone",
            ),
            (
                DetailOperation::GetKind,
                ErrorCode::InvalidRequest,
                "the kind was not offered",
            ),
            (
                DetailOperation::GetExecutionManifest,
                ErrorCode::UnknownPanel,
                "the detail panel is gone",
            ),
            (
                DetailOperation::ApprovePanel,
                ErrorCode::ManifestChanged,
                "the execution manifest changed",
            ),
            (
                DetailOperation::RequestPanelRefresh,
                ErrorCode::UnknownPanel,
                "the detail panel is gone",
            ),
            (
                DetailOperation::RequestPage,
                ErrorCode::UnknownSpace,
                "the space is gone",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let event = encode(DetailEvent::Error {
                call_id: (i + 1) as u32,
                operation: op,
                code,
                message: format!(" {message} "),
            });
            let key = serde_json::to_value(op).unwrap();
            assert_eq!(event["event"]["operation"], key);
            errors.insert(key.as_str().unwrap().into(), event);
        }
        events.insert("errors".into(), Value::Object(errors));
        let events = Value::Object(events);
        let fixture = fixture("ipc-contract.json");
        assert_eq!(
            events,
            fixture["detailModal"],
            "detailModal fixture: {}",
            serde_json::to_string_pretty(&events).unwrap()
        );
    }

    #[test]
    fn paging_event_shapes_match_fixture() {
        let fixture = fixture("paging-event.json");
        let host = HostId("host-1".to_string());
        let answer = |outcome| {
            reply_event(
                &host,
                1,
                PanelReply::PageRequested(combine_protocol::PageRequested {
                    request: RequestId(31),
                    space: "/work".to_string(),
                    panel: "issues".to_string(),
                    outcome,
                }),
            )
        };
        let events = [
            (
                "pageRequestedPublished",
                answer(PageRequestedOutcome::Published {
                    result_id: 9_007_199_254_740_993,
                }),
            ),
            (
                "pageRequestedFailed",
                answer(PageRequestedOutcome::Failed {
                    code: "loader_failed".to_string(),
                    message: "the loader exited with status 1".to_string(),
                }),
            ),
            ("pageRequestedSuperseded", answer(PageRequestedOutcome::Superseded)),
            (
                "pageRequestedRefused",
                answer(PageRequestedOutcome::Refused {
                    code: PageRefusalCode::NotOffered,
                    message: "the cursor isn't the panel's next page; the list has changed since it was shown"
                        .to_string(),
                }),
            ),
            ("pagedList", list_event(&host, 1, paged_list())),
        ];
        for (name, event) in events {
            assert_eq!(
                serde_json::to_value(event).expect("json"),
                fixture[name],
                "{name}"
            );
        }
        let mut names: Vec<&String> = fixture.as_object().expect("object").keys().collect();
        names.sort();
        assert_eq!(
            names,
            [
                "pageRequestedFailed",
                "pageRequestedPublished",
                "pageRequestedRefused",
                "pageRequestedSuperseded",
                "pagedList"
            ]
        );
    }

    #[test]
    fn v5_refresh_events_match_the_ipc_fixture() {
        use crate::hosts::outbound::PendingDraw;

        let fixture = fixture("refresh-event.json");
        let host = HostId(
            fixture["panelRefreshRequestedAdmitted"]["hostId"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
        for (n, key, outcome) in [
            (
                0,
                "panelRefreshRequestedAdmitted",
                RefreshOutcome::Semantic(PanelRefreshRequestedOutcome::Admitted),
            ),
            (
                1,
                "panelRefreshRequestedIgnored",
                RefreshOutcome::Semantic(PanelRefreshRequestedOutcome::Ignored),
            ),
            (
                2,
                "panelRefreshError",
                RefreshOutcome::Error {
                    code: ErrorCode::InvalidRequest,
                    message: "the connection isn't watching that space".to_owned(),
                },
            ),
        ] {
            let event = session_event(
                &host,
                2,
                SessionPanels::Reply(PanelReply::Refresh {
                    pending: PendingDraw {
                        request: RequestId(9_007_199_254_740_993 + n),
                        native_session: 2,
                        space: "/work".to_owned(),
                        panel: "issues".to_owned(),
                        token: format!("{n:x}123456789abcdef0123456789abcdef"),
                    },
                    outcome,
                }),
            );
            assert_eq!(serde_json::to_value(event).unwrap(), fixture[key]);
        }
    }

    #[test]
    fn e4_emit_events_match_the_shared_ipc_fixture() {
        use crate::hosts::outbound::PendingDraw;

        let contract = fixture("ipc-contract.json");
        let host = HostId("host-1".to_owned());
        for (key, outcome) in [
            (
                "panelEventEmitted",
                EmitOutcome::Appended(combine_protocol::EventCursor {
                    epoch: 9_007_199_254_741_001,
                    seq: 9_007_199_254_741_003,
                }),
            ),
            (
                "panelEventEmitError",
                EmitOutcome::Error {
                    code: ErrorCode::ResultGone,
                    message: "the panel draw is no longer offered".to_owned(),
                },
            ),
        ] {
            let event = reply_event(
                &host,
                1,
                PanelReply::Emit {
                    pending: PendingDraw {
                        request: RequestId(9_007_199_254_740_999),
                        native_session: 1,
                        space: "/work".to_owned(),
                        panel: "issues".to_owned(),
                        token: contract["emitPanelEventInvoke"]["args"]["token"]
                            .as_str()
                            .unwrap()
                            .to_owned(),
                    },
                    outcome,
                },
            );
            assert_eq!(serde_json::to_value(event).unwrap(), contract[key], "{key}");
        }
    }

    #[test]
    fn an_announcement_without_later_pages_omits_the_field() {
        let event = list_event(&HostId("host-1".to_string()), 1, plugin_list());
        let event = serde_json::to_value(event).expect("the event is JSON");
        let announcement = &event["list"]["panels"][0]["plugin"]["announcement"];
        assert!(announcement.get("laterPages").is_none());
    }

    fn space_plugins() -> SpacePlugins {
        let param = |name: &str, kind: ParamType| ParamListing {
            name: name.to_string(),
            kind,
            title: None,
            description: None,
            required: false,
            default: None,
            enum_values: None,
            const_value: None,
            minimum: None,
            maximum: None,
            min_length: None,
            max_length: None,
            pattern: None,
            format: None,
            setting: None,
        };
        SpacePlugins {
            request: Some(RequestId(17)),
            space: "/work".to_string(),
            plugins: vec![
                PluginEntry {
                    name: "gh".to_string(),
                    major: 1,
                    release: "1.2.0".to_string(),
                    scope: PluginScope::Host,
                    description: Some("GitHub panels".to_string()),
                    availability: PluginAvailability::Available,
                    message: None,
                    types: vec![PanelTypeListing {
                        reference: "gh@1/prs".to_string(),
                        panel_type: "prs".to_string(),
                        title: "Pull requests".to_string(),
                        produces: "combine/row@1".to_string(),
                        fills: None,
                        params: vec![
                            ParamListing {
                                title: Some("State".to_string()),
                                description: Some("Which pull requests".to_string()),
                                required: true,
                                default: Some(ScalarValue::String("open".to_string())),
                                enum_values: Some(vec![
                                    ScalarValue::String("open".to_string()),
                                    ScalarValue::String("closed".to_string()),
                                ]),
                                setting: Some("gh.state".to_string()),
                                ..param("state", ParamType::String)
                            },
                            ParamListing {
                                minimum: Some(Number::from(1)),
                                maximum: Some(Number::from(100)),
                                default: Some(ScalarValue::Number(Number::from(30))),
                                ..param("limit", ParamType::Integer)
                            },
                            ParamListing {
                                min_length: Some(1),
                                max_length: Some(64),
                                pattern: Some("^[a-z]+$".to_string()),
                                format: Some(StringFormat::Uri),
                                const_value: Some(ScalarValue::Bool(true)),
                                ..param("repo", ParamType::String)
                            },
                        ],
                    }],
                },
                PluginEntry {
                    name: "old".to_string(),
                    major: 2,
                    release: "2.0.0".to_string(),
                    scope: PluginScope::Project,
                    description: None,
                    availability: PluginAvailability::LockfileMismatch,
                    message: Some("the lockfile names another release".to_string()),
                    types: Vec::new(),
                },
            ],
            skipped: vec![SkippedPlugin {
                plugin: "big@1".to_string(),
                reason: "the plugin list is larger than one frame; this plugin isn't listed"
                    .to_string(),
            }],
            settings: SettingsListing {
                state: SettingsState::Loaded,
                values: [
                    (
                        "gh.state".to_string(),
                        ScalarValue::String("open".to_string()),
                    ),
                    (
                        "gh.limit".to_string(),
                        ScalarValue::Number(Number::from(30)),
                    ),
                    ("gh.draft".to_string(), ScalarValue::Bool(false)),
                ]
                .into_iter()
                .collect(),
                reason: None,
            },
        }
    }

    #[test]
    fn independent_plugin_omits_selection_metadata_from_a_failed_announcement() {
        let mut panels = plugin_list();
        panels.panels.truncate(1);
        let plugin = panels.panels[0].plugin.as_mut().unwrap();
        let announcement = plugin.announcement.as_mut().unwrap();
        announcement.target_generation = None;
        announcement.mark = ResultMark::Failed;
        announcement.fresh_publication = false;

        let event = list_event(&HostId("host-1".to_string()), 1, panels);
        let event = serde_json::to_value(event).expect("the event is JSON");
        let plugin = &event["list"]["panels"][0]["plugin"];
        let announcement = &plugin["announcement"];
        assert!(plugin.get("selectionEmpty").is_none());
        assert_eq!(announcement["mark"], "failed");
        assert_eq!(announcement["generation"], "4");
        assert!(announcement.get("targetGeneration").is_none());
        assert!(announcement.get("freshPublication").is_none());
    }

    #[test]
    fn an_events_panels_topics_reach_the_webview_whole() {
        // Sixteen of the longest patterns the daemon takes.
        let topics = vec![format!("agent/{}.*", "a".repeat(120)); 16].join(" ");
        assert!(topics.len() > crate::hosts::text::DISPLAY_TEXT_MAX_CHARS);
        let mut plugin = plugin_list().panels[1].plugin.clone().unwrap();
        plugin.topics = Some(Box::new(topics.clone()));
        assert_eq!(IpcPluginPanel::from(plugin).topics, Some(topics));
    }

    #[test]
    fn panels_event_shapes_match_fixture() {
        let fixture = fixture("panels-event.json");
        let host = HostId("host-1".to_string());
        let loading = Panels {
            request: Some(RequestId(8)),
            space: "/work".to_string(),
            panels: Vec::new(),
            closed: Vec::new(),
            skipped: Vec::new(),
            error: Some("the space's panels are loading".to_string()),
        };
        let events = [
            ("selectionApplied", selection_reply_event(&host, 1, "/work".into(), "gesture-1".into(), "selected_issue".into(), SelectionOutcome::Semantic(combine_protocol::SelectionSetOutcome::Applied {
                value: combine_protocol::SelectionJson::new(r#"{"id":18446744073709551615}"#.into()).unwrap(),
            }))),
            ("selectionIgnored", selection_reply_event(&host, 1, "/work".into(), "gesture-1".into(), "selected_issue".into(), SelectionOutcome::Semantic(combine_protocol::SelectionSetOutcome::Ignored {
                value: combine_protocol::SelectionJson::new("null".into()).unwrap(),
            }))),
            ("selectionRefused", selection_reply_event(&host, 1, "/work".into(), "gesture-1".into(), "selected_issue".into(), SelectionOutcome::Semantic(combine_protocol::SelectionSetOutcome::Refused {
                code: combine_protocol::SelectionRefusalCode::UnknownKey, message: "the space has no setter".into(),
            }))),
            ("selectionUnavailable", selection_reply_event(&host, 1, "/work".into(), "gesture-1".into(), "selected_issue".into(), SelectionOutcome::Unavailable {
                code: ErrorCode::InvalidRequest, message: "the connection isn't watching that space".into(),
            })),
            ("selectionCleared", session_event(&host, 1, SessionPanels::SelectionCleared(combine_protocol::SelectionCleared {
                space: "/work".into(), key: "selected_issue".into(), reason: combine_protocol::SelectionClearReason::NoSetter,
            }))),
            ("changesReviews", session_event(&host, 1, SessionPanels::Reviews(Box::new(combine_protocol::ChangesReviews {
                space: "/work".into(),
                branch: Some("fix/tax".into()),
                view: Some(combine_protocol::DetailModalView {
                        panel: "@reviews/branch".into(),
                        title: "Reviews".into(),
                        state: combine_protocol::PanelState::Untrusted,
                        error: None,
                        plugin: combine_protocol::PluginPanel {
                            reference: "github@2/branch-review".into(),
                            kind: None,
                            refresh: None,
                            manifest_hash: None,
                            announcement: None,
                            selection_empty: false,
                            failed_generation: None,
                            source_approval: None, worktree: None, topics: None,
},
                    }),
                error: None,
                worktrees: vec![combine_protocol::WorktreeReviews {
                    worktree: "/trees/fix-login".into(),
                    branch: None,
                    view: None,
                    error: Some(combine_protocol::PanelError {
                        code: "plugin_unavailable".into(),
                        message: "This worktree is gone.".into(),
                        line: None,
                        column: None,
                        snippet: None,
                    }),
                }],
            })))),
            ("list", list_event(&host, 1, list(Some(7)))),
            ("push", list_event(&host, 1, list(None))),
            ("plugins", list_event(&host, 1, plugin_list())),
            ("loading", list_event(&host, 1, loading)),
            ("panel", reply_event(&host, 1, PanelReply::Panel(notes(9)))),
            (
                "error",
                reply_event(
                    &host,
                    1,
                    PanelReply::Error {
                        request: RequestId(10),
                        code: ErrorCode::UnknownPanel,
                        message: "the space has no panel gone".to_string(),
                    },
                ),
            ),
            (
                "closed",
                reply_event(
                    &host,
                    1,
                    PanelReply::Closed(PanelClosed {
                        request: RequestId(11),
                        space: "/work".to_string(),
                        panel: "notes".to_string(),
                    }),
                ),
            ),
            (
                "pinned",
                reply_event(
                    &host,
                    1,
                    PanelReply::Pinned(PanelPinned {
                        request: RequestId(12),
                        space: "/work".to_string(),
                        panel: "notes".to_string(),
                    }),
                ),
            ),
            (
                "reopened",
                reply_event(
                    &host,
                    1,
                    PanelReply::Reopened(PanelReopened {
                        request: RequestId(13),
                        space: "/work".to_string(),
                        panel: "old".to_string(),
                    }),
                ),
            ),
            (
                "result",
                reply_event(&host, 1, PanelReply::Result(pulled_result())),
            ),
            (
                "kindResult",
                reply_event(&host, 1, PanelReply::Result(kind_result())),
            ),
            (
                "kind",
                reply_event(
                    &host,
                    1,
                    PanelReply::Kind(Kind {
                        request: RequestId(1),
                        hash: "ef".repeat(32),
                        definition: KindDefinition::new(
                            r#"{"version":1, "title":"Issues", "record":"combine/log@1", "view":{}}"#
                                .to_string(),
                        )
                        .expect("definition"),
                    }),
                ),
            ),
            (
                "kindError",
                reply_event(
                    &host,
                    1,
                    PanelReply::Error {
                        request: RequestId(21),
                        code: ErrorCode::InvalidRequest,
                        message: "the kind definition is not available".to_string(),
                    },
                ),
            ),
            (
                "manifest",
                reply_event(&host, 1, PanelReply::Manifest(pulled_manifest())),
            ),
            (
                "approved",
                reply_event(
                    &host,
                    1,
                    PanelReply::Approved(PanelApproved {
                        request: RequestId(16),
                        space: "/work".to_string(),
                        panel: "prs".to_string(),
                        manifest_hash: "cd".repeat(32),
                    }),
                ),
            ),
            (
                "created",
                reply_event(
                    &host,
                    1,
                    PanelReply::Created(PanelCreated {
                        request: RequestId(18),
                        space: "/work".to_string(),
                        panel: "panel-3".to_string(),
                    }),
                ),
            ),
            (
                "files",
                reply_event(
                    &host,
                    1,
                    PanelReply::Files(combine_protocol::Files {
                        request: RequestId(20),
                        space: "/work".to_string(),
                        files: vec!["README.md".to_string(), "docs/plan.md".to_string()],
                        truncated: true,
                    }),
                ),
            ),
            (
                "fileBase",
                reply_event(
                    &host,
                    1,
                    PanelReply::FileBase(combine_protocol::FileBase {
                        request: RequestId(21),
                        path: "docs/plan.md".to_string(),
                        base: Some("origin/main".to_string()),
                        commit: Some("9c".repeat(20)),
                        result: FileBaseResult::Text {
                            blob: "1f".repeat(20),
                            part: "# Plan\n".to_string(),
                            next: Some(7),
                        },
                    }),
                ),
            ),
            (
                "snippet",
                reply_event(
                    &host,
                    1,
                    PanelReply::Snippet(combine_protocol::Snippet {
                        request: RequestId(23),
                        result: SnippetResult::Lines {
                            first: 2,
                            last: 3,
                            from: combine_protocol::SnippetFrom::Project,
                            lines: vec!["two".to_string(), "three".to_string()],
                        },
                    }),
                ),
            ),
            (
                "worktrees",
                reply_event(
                    &host,
                    1,
                    PanelReply::Worktrees(combine_protocol::Worktrees {
                        request: RequestId(25),
                        result: WorktreesResult::List {
                            worktrees: vec![
                                combine_protocol::Worktree {
                                    path: "/work".to_string(),
                                    branch: Some("main".to_string()),
                                    commit: Some("9c".repeat(20)),
                                    changed_ms: Some(1_764_579_600_000),
                                    locked: false,
                                    own: true,
                                },
                                combine_protocol::Worktree {
                                    path: "/tmp/fix-login".to_string(),
                                    branch: None,
                                    commit: None,
                                    changed_ms: None,
                                    locked: true,
                                    own: false,
                                },
                            ],
                            left_out: 3,
                        },
                    }),
                ),
            ),
            (
                "worktreeCount",
                reply_event(
                    &host,
                    1,
                    PanelReply::WorktreeCount(combine_protocol::WorktreeCount {
                        request: RequestId(26),
                        result: WorktreeCountResult::Count {
                            files: Some(12),
                            changed_ms: Some(1_764_579_700_000),
                        },
                    }),
                ),
            ),
            (
                "worktreeChosen",
                reply_event(
                    &host,
                    1,
                    PanelReply::WorktreeChosen(combine_protocol::WorktreeChosen {
                        request: RequestId(27),
                        result: WorktreeChosenResult::Problem {
                            code: "changes_failed".to_string(),
                            message: "This worktree is gone. Choose another one.".to_string(),
                        },
                    }),
                ),
            ),
            (
                "snippetReview",
                reply_event(
                    &host,
                    1,
                    PanelReply::Snippet(combine_protocol::Snippet {
                        request: RequestId(24),
                        result: SnippetResult::Problem {
                            code: "not_approved".to_string(),
                            message: "To show these lines, approve GitHub's file source."
                                .to_string(),
                            target: Some(PluginTarget {
                                name: "github".to_string(),
                                scope: combine_protocol::PluginHome::Host {},
                            }),
                        },
                    }),
                ),
            ),
            (
                "fileBaseProblem",
                reply_event(
                    &host,
                    1,
                    PanelReply::FileBase(combine_protocol::FileBase {
                        request: RequestId(22),
                        path: "docs/plan.md".to_string(),
                        base: None,
                        commit: None,
                        result: FileBaseResult::Problem {
                            code: "changes_failed".to_string(),
                            message: "This folder isn't in a git repository.".to_string(),
                        },
                    }),
                ),
            ),
            (
                "settingSaved",
                reply_event(
                    &host,
                    1,
                    PanelReply::SettingSaved(SettingSaved {
                        request: RequestId(19),
                        space: "/work".to_string(),
                        key: "gh.state".to_string(),
                        approved: false,
                    }),
                ),
            ),
            (
                "append",
                append_event(
                    &host,
                    1,
                    PanelResultAppend {
                        space: "/work".to_string(),
                        panel: "log".to_string(),
                        result_id: 9_007_199_254_740_993,
                        from_seq: 9_007_199_254_740_995,
                        records: RecordsJson::new(
                            r#"[{"text":"first"},{"text":"second"}]"#.to_string(),
                        )
                        .expect("records"),
                        lines_dropped: 2,
                        kept: None,
                        updated_ms: None,
                    },
                ),
            ),
            (
                "chartResult",
                reply_event(&host, 1, PanelReply::Result(chart_result())),
            ),
            (
                "chartAppend",
                session_event(
                    &host,
                    1,
                    SessionPanels::Append(PanelResultAppend {
                        space: "/work".to_string(),
                        panel: "cpu".to_string(),
                        result_id: 8,
                        from_seq: 42,
                        records: RecordsJson::new(
                            r#"[{"series":"user","x":"2026-12-30T10:00:01Z","y":2}]"#.to_string(),
                        )
                        .expect("records"),
                        lines_dropped: 2,
                        kept: Some(1),
                        updated_ms: Some(1_798_621_201_123),
                    }),
                ),
            ),
            (
                "replace",
                session_event(
                    &host,
                    1,
                    SessionPanels::Replace(PanelResultReplace {
                        space: "/work".to_string(),
                        panel: "procs".to_string(),
                        result_id: 9_007_199_254_740_993,
                        seq: 9_007_199_254_740_995,
                        records: RecordsJson::new(r#"[{"key":"a","cells":{"cpu":1.5}}]"#.to_string())
                            .expect("records"),
                        updated_ms: 1_798_621_200_123,
                    }),
                ),
            ),
            (
                "streamState",
                session_event(
                    &host,
                    1,
                    SessionPanels::StreamState(PanelStreamState {
                        space: "/work".to_string(),
                        panel: "cpu".to_string(),
                        result_id: 8,
                        live: false,
                        lines_dropped: 3,
                        points_skipped: 12,
                    }),
                ),
            ),
            ("spacePlugins", space_plugins_event(&host, space_plugins())),
            ("disconnected", reply_event(&host, 1, PanelReply::Disconnected)),
        ];
        for (name, event) in events {
            assert_eq!(
                serde_json::to_value(event).expect("json"),
                fixture[name],
                "{name}"
            );
        }
        let mut names: Vec<&String> = fixture.as_object().expect("object").keys().collect();
        names.sort();
        assert_eq!(
            names,
            [
                "append",
                "approved",
                "changesReviews",
                "chartAppend",
                "chartResult",
                "closed",
                "created",
                "disconnected",
                "error",
                "fileBase",
                "fileBaseProblem",
                "files",
                "kind",
                "kindError",
                "kindResult",
                "list",
                "loading",
                "manifest",
                "panel",
                "pinned",
                "plugins",
                "push",
                "reopened",
                "replace",
                "result",
                "selectionApplied",
                "selectionCleared",
                "selectionIgnored",
                "selectionRefused",
                "selectionUnavailable",
                "settingSaved",
                "snippet",
                "snippetReview",
                "spacePlugins",
                "streamState",
                "worktreeChosen",
                "worktreeCount",
                "worktrees"
            ]
        );
    }

    #[test]
    fn a_result_carries_its_record_bytes_as_the_ring_counts_them() {
        let head = r#"{"type":"combine/log@1","records":["#;
        let records = [
            r#"{"at":"2026-12-01T09:00:00Z","ext":{"logs":[1e+20,1.0]},"text":"one"}"#,
            r#"{"at":"2026-12-01T09:00:00Z","text":"two"}"#,
        ];
        let text = format!(
            r#"{head}{}],"as_of":"2026-12-01T09:00:00Z"}}"#,
            records.join(",")
        );
        let lens: Vec<u32> = records
            .iter()
            .map(|r| u32::try_from(r.len()).unwrap())
            .collect();
        let envelope =
            u32::try_from(text.len() - records.iter().map(|r| r.len() + 1).sum::<usize>() + 1)
                .unwrap();

        let mut panel = notes(9);
        panel.result = Some(Box::new(ResultJson::new(text.clone()).expect("result")));
        let event = serde_json::to_value(reply_event(
            &HostId("h".to_string()),
            1,
            PanelReply::Panel(panel),
        ))
        .expect("json");
        assert_eq!(event["panel"]["recordBytes"], json!(lens));
        assert_eq!(event["panel"]["envelopeBytes"], json!(envelope));

        let mut result = pulled_result();
        result.result = ResultJson::new(text).expect("result");
        let event = serde_json::to_value(reply_event(
            &HostId("h".to_string()),
            1,
            PanelReply::Result(result),
        ))
        .expect("json");
        assert_eq!(event["result"]["recordBytes"], json!(lens));
        assert_eq!(event["result"]["envelopeBytes"], json!(envelope));

        let append = PanelResultAppend {
            space: "/work".to_string(),
            panel: "log".to_string(),
            result_id: 1,
            from_seq: 0,
            records: RecordsJson::new(format!("[{}]", records.join(","))).expect("records"),
            lines_dropped: 0,
            kept: None,
            updated_ms: None,
        };
        let event =
            serde_json::to_value(append_event(&HostId("h".to_string()), 1, append)).expect("json");
        assert_eq!(event["recordBytes"], json!(lens));
        assert!(event.get("envelopeBytes").is_none());
    }

    #[test]
    fn a_panel_with_no_result_carries_no_record_bytes() {
        let event = serde_json::to_value(reply_event(
            &HostId("h".to_string()),
            1,
            PanelReply::Panel(notes(9)),
        ))
        .expect("json");
        assert!(event["panel"].get("recordBytes").is_none());
        assert!(event["panel"].get("envelopeBytes").is_none());
    }

    #[test]
    fn titles_and_texts_are_trimmed_ids_and_sources_are_not() {
        let error = |text: &str| PanelError {
            code: format!("co\nde{text}"),
            message: format!("mes\nsage{text}"),
            line: None,
            column: None,
            snippet: Some(format!("sni\npet{text}")),
        };
        let summary = |title: Option<&str>| PanelSummary {
            id: "pa\nnel".to_string(),
            title: title.map(str::to_string),
            renderer: Renderer::Markdown,
            revision: 1,
            state: PanelState::Failed,
            error: Some(error("")),
            created_by: Some(CreatedBy::Agent {
                slot: Some("sl\not".to_string()),
            }),
            lifetime: PanelLifetime::Scratch,
            plugin: None,
            file: None,
            page: None,
        };
        let panels: IpcPanelList = Panels {
            request: None,
            space: "/wo\nrk".to_string(),
            panels: vec![
                summary(Some("T\nitle")),
                summary(Some(" \n ")),
                summary(None),
            ],
            closed: vec![ClosedPanel {
                id: " o\nld".to_string(),
                title: Some("O\nld".to_string()),
                renderer: Renderer::Mermaid,
            }],
            skipped: vec![SkippedPanel {
                panel: " bro\nken ".to_string(),
                reason: "bad\nreason".to_string(),
            }],
            error: Some("broke\nit".to_string()),
        }
        .into();
        assert_eq!(panels.space, "/wo\nrk");
        let first = &panels.panels[0];
        assert_eq!(first.id, "pa\nnel");
        assert_eq!(first.title.as_deref(), Some("T itle"));
        assert_eq!(panels.panels[1].title, None);
        assert_eq!(panels.panels[2].title, None);
        let error = first.error.as_ref().expect("error");
        assert_eq!(
            (error.code.as_str(), error.message.as_str()),
            ("co de", "mes sage")
        );
        assert_eq!(error.snippet.as_deref(), Some("sni\npet"));
        assert_eq!(
            first.created_by,
            Some(IpcCreatedBy::Agent {
                slot: Some("sl ot".to_string())
            })
        );
        assert_eq!(panels.closed_panels[0].id, " o\nld");
        assert_eq!(panels.closed_panels[0].title.as_deref(), Some("O ld"));
        assert_eq!(panels.skipped[0].panel, " bro\nken ");
        assert_eq!(panels.skipped[0].reason, "bad reason");
        assert_eq!(panels.error.as_deref(), Some("broke it"));
        let content: IpcPanelContent = Panel {
            source: "  # a\n\n\tb ".to_string(),
            id: "no\nte".to_string(),
            error: Some(error_of("x")),
            ..notes(1)
        }
        .into();
        assert_eq!(content.source, "  # a\n\n\tb ");
        assert_eq!(content.id, "no\nte");
    }

    /// A plugin panel's failure summary longer than the general 256-char display limit crosses
    /// the panels event whole; a longer message is cut to 400 chars with the mark, as plain
    /// text (#206).
    #[test]
    fn a_later_part_is_asked_for_as_the_contract_does() {
        let contract = fixture("ipc-contract.json");
        let args = &contract["getPanelPartInvoke"]["args"];
        let from: IpcPanelPart = serde_json::from_value(args["from"].clone()).expect("a part");
        let text = |field: &str| args[field].as_str().expect("text").to_string();
        let outbound = Arc::new(Outbound::default());
        let (rx, _registration) = registered(&outbound);
        get(
            &outbound,
            "h".to_string(),
            text("space"),
            text("panel"),
            Some(from),
        )
        .expect("sent");
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::GetPanel(GetPanel {
                request: RequestId(1),
                space: "/work".to_string(),
                panel: "plan".to_string(),
                from: Some(PanelPart {
                    revision: 9_007_199_254_740_993,
                    offset: 1_046_000,
                }),
            })))
        );
        let content = |next| {
            let panel = Panel { next, ..notes(1) };
            serde_json::to_value(IpcPanelContent::from(panel)).expect("it serializes")
        };
        assert_eq!(content(Some(1_046_000))["next"], 1_046_000);
        assert_eq!(content(None).get("next"), None);
    }

    #[test]
    fn a_web_panel_says_what_its_page_is_as_the_contract_does() {
        let entry = |page: PageSummary| {
            let summary = PanelSummary {
                id: "board".to_string(),
                title: Some("Board".to_string()),
                renderer: Renderer::Web,
                revision: 3,
                state: PanelState::Validated,
                error: None,
                created_by: None,
                lifetime: PanelLifetime::Persistent,
                plugin: None,
                file: None,
                page: Some(Box::new(page)),
            };
            serde_json::to_value(IpcPanelSummary::from(summary)).expect("it serializes")
        };
        let made = PageSummary {
            version: Some("v2".to_string()),
            hosts: vec!["api.example.com".to_string()],
            files: 3,
            bytes: 2048,
            made_here: true,
            ask: None,
            new_hosts: Vec::new(),
            changed: Vec::new(),
            changed_more: 0,
            problem: None,
            key: Some("secret".to_string()),
            plugin: None,
        };
        let asks = PageSummary {
            hosts: vec!["*".to_string()],
            made_here: false,
            ask: Some(PageAskReason::Sites),
            new_hosts: vec!["*".to_string()],
            changed: vec!["app.js".to_string()],
            changed_more: 4,
            problem: Some("index.html is missing".to_string()),
            ..made.clone()
        };
        let plugins = PageSummary {
            hosts: Vec::new(),
            ask: Some(PageAskReason::Panel),
            plugin: Some(Box::new(PagePlugin {
                edition: "secret".to_string(),
                selects: Vec::new(),
                follows: Vec::new(),
                without_pages: Some("list".to_string()),
            })),
            ..made.clone()
        };
        assert_eq!(
            json!([entry(made), entry(asks), entry(plugins)]),
            fixture("ipc-contract.json")["webPanels"]
        );
    }

    #[test]
    fn a_file_panel_names_its_file_as_the_contract_does() {
        let entry = |path: &str, problem: Option<&str>| {
            let summary = PanelSummary {
                id: "plan".to_string(),
                title: Some("Plan".to_string()),
                renderer: Renderer::Markdown,
                revision: 7,
                state: PanelState::Validated,
                error: None,
                created_by: None,
                lifetime: PanelLifetime::Persistent,
                plugin: None,
                file: Some(Box::new(FollowedFile {
                    path: path.to_string(),
                    problem: problem.map(str::to_string),
                })),
                page: None,
            };
            serde_json::to_value(IpcPanelSummary::from(summary)).expect("it serializes")
        };
        assert_eq!(
            json!([
                entry("docs/plan.md", None),
                entry("docs/plan.md", Some("the file doesn't exist"))
            ]),
            fixture("ipc-contract.json")["filePanels"]
        );
        // The path isn't cut: two long ones must not look the same.
        let long = format!("{}/plan.md", "d".repeat(1_000));
        assert_eq!(entry(&long, None)["file"]["path"], long);
    }

    #[test]
    fn a_plugin_failure_summary_crosses_the_panels_event_whole() {
        let summary = "the loader returned no records and 1 error; the first is source_failed: gh \
            failed: check that it is signed in (gh auth status), that the space's folder is a \
            GitHub repository or the github.repo space setting is owner/name, and that an \
            assignee login names a GitHub user (the command exited with status 1)";
        assert!(summary.chars().count() > 256, "{}", summary.chars().count());
        let failed = |message: String| {
            let mut panels = plugin_list();
            let panel = &mut panels.panels[0];
            panel.state = PanelState::Failed;
            panel.error = Some(PanelError {
                code: "empty_with_errors".to_string(),
                message,
                line: None,
                column: None,
                snippet: None,
            });
            let event = serde_json::to_value(list_event(&HostId("h".to_string()), 1, panels))
                .expect("the event is JSON");
            event["list"]["panels"][0]["error"]["message"]
                .as_str()
                .expect("a message")
                .to_owned()
        };
        assert_eq!(failed(summary.to_string()), summary);

        let long = format!("{summary}\u{202E}\n\u{1b}[0m {}", "x".repeat(600));
        let shown = failed(long);
        assert_eq!(shown.chars().count(), 400);
        assert!(shown.starts_with(&format!("{summary} [0m x")), "{shown}");
        assert!(shown.ends_with('\u{2026}'), "{shown}");
    }

    fn error_of(text: &str) -> PanelError {
        PanelError {
            code: text.to_string(),
            message: text.to_string(),
            line: None,
            column: None,
            snippet: None,
        }
    }

    fn registered(outbound: &Arc<Outbound>) -> (mpsc::Receiver<Outgoing>, Registration) {
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&HostId("h".to_string()), tx);
        (rx, registration)
    }

    #[test]
    fn a_detail_gesture_names_the_layout_tab_and_the_panels_shown_at_it() {
        let detail = |extra: Value| {
            let mut json = json!({"token":"t","sourcePanel":"issues","firstResultId":"1"});
            json.as_object_mut()
                .expect("an object")
                .extend(extra.as_object().expect("an object").clone());
            serde_json::from_value::<IpcDetailSelection>(json).expect("a detail")
        };
        let value = || combine_protocol::SelectionJson::new("{}".to_string()).expect("JSON");
        for tab in [Some("lt-1"), None] {
            let shown = tab.map(|_| vec!["issues".to_owned()]);
            let mut row = json!({"rowResultId":"1","rowIndex":0});
            let mut related = json!({"related":{"list":"detail","index":0}});
            if let Some(tab) = tab {
                row["layoutTab"] = json!(tab);
                related["layoutTab"] = json!(tab);
                row["shownPanels"] = json!(["issues"]);
                related["shownPanels"] = json!(["issues"]);
            }
            let IpcDetailSelection::Row(row) = detail(row) else {
                panic!("a row")
            };
            let message = row.message(RequestId(1), "/work".into(), "issue".into(), value());
            assert_eq!(message.layout_tab.as_deref(), tab);
            assert_eq!(message.shown_panels, shown);
            let IpcDetailSelection::Related(related) = detail(related) else {
                panic!("a related link")
            };
            let message = related.message(RequestId(1), "/work".into());
            assert_eq!(message.layout_tab.as_deref(), tab);
            assert_eq!(message.shown_panels, shown);
        }
    }

    #[test]
    fn commands_without_a_session_are_not_connected() {
        let outbound = Outbound::default();
        assert_eq!(
            get(
                &outbound,
                "h".to_string(),
                "/work".to_string(),
                "notes".to_string(),
                None,
            ),
            Err("not connected".to_string())
        );
        let render = IpcRenderReport {
            space: "/work".to_string(),
            panel: "notes".to_string(),
            revision: DecimalU64(1),
            status: RenderStatus::Rendered,
            error: None,
        };
        assert_eq!(
            report(&outbound, "h".to_string(), render),
            Err("not connected".to_string())
        );
    }

    #[test]
    fn get_sends_the_panel_request_and_returns_its_id() {
        let outbound = Arc::new(Outbound::default());
        let (rx, _registration) = registered(&outbound);
        let id = get(
            &outbound,
            "h".to_string(),
            "/work".to_string(),
            "notes".to_string(),
            None,
        )
        .expect("sent");
        assert_eq!(id, DecimalU64(1));
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::GetPanel(GetPanel {
                request: RequestId(1),
                space: "/work".to_string(),
                panel: "notes".to_string(),
                from: None
            })))
        );
        assert_eq!(
            outbound.kind_of(&HostId("h".to_string()), RequestId(1)),
            Some(RequestKind::Panel)
        );
    }

    #[test]
    fn close_pin_and_reopen_send_their_requests() {
        let outbound = Arc::new(Outbound::default());
        let (rx, _registration) = registered(&outbound);
        let closed = close(
            &outbound,
            "h".to_string(),
            "/work".to_string(),
            "notes".to_string(),
            DecimalU64(9_007_199_254_740_993),
        )
        .expect("sent");
        let pinned = pin(
            &outbound,
            "h".to_string(),
            "/work".to_string(),
            "notes".to_string(),
        )
        .expect("sent");
        let reopened = reopen(
            &outbound,
            "h".to_string(),
            "/work".to_string(),
            "old".to_string(),
            Some("main".to_string()),
        )
        .expect("sent");
        let reopened_untiled = reopen(
            &outbound,
            "h".to_string(),
            "/work".to_string(),
            "old".to_string(),
            None,
        )
        .expect("sent");
        assert_eq!(
            (closed, pinned, reopened, reopened_untiled),
            (DecimalU64(1), DecimalU64(2), DecimalU64(3), DecimalU64(4))
        );
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::ClosePanel(ClosePanel {
                request: RequestId(1),
                space: "/work".to_string(),
                panel: "notes".to_string(),
                revision: 9_007_199_254_740_993,
            })))
        );
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::PinPanel(PinPanel {
                request: RequestId(2),
                space: "/work".to_string(),
                panel: "notes".to_string(),
            })))
        );
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::ReopenPanel(ReopenPanel {
                request: RequestId(3),
                space: "/work".to_string(),
                panel: "old".to_string(),
                tile: Some("main".to_string()),
            })))
        );
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::ReopenPanel(ReopenPanel {
                request: RequestId(4),
                space: "/work".to_string(),
                panel: "old".to_string(),
                tile: None,
            })))
        );
        for request in [RequestId(1), RequestId(2), RequestId(3), RequestId(4)] {
            assert_eq!(
                outbound.kind_of(&HostId("h".to_string()), request),
                Some(RequestKind::Panel)
            );
        }
    }

    #[test]
    fn get_panel_result_sends_its_request() {
        let outbound = Arc::new(Outbound::default());
        let (rx, _registration) = registered(&outbound);
        let id = get_result(
            &outbound,
            "h".to_string(),
            "/work".to_string(),
            "prs".to_string(),
            DecimalU64(9_007_199_254_740_993),
        )
        .expect("sent");
        assert_eq!(id, DecimalU64(1));
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::GetPanelResult(
                GetPanelResult {
                    request: RequestId(1),
                    space: "/work".to_string(),
                    panel: "prs".to_string(),
                    result_id: 9_007_199_254_740_993,
                }
            )))
        );
        assert_eq!(
            outbound.kind_of(&HostId("h".to_string()), RequestId(1)),
            Some(RequestKind::Panel)
        );
    }

    #[test]
    fn a_file_at_the_base_is_asked_for_as_the_contract_does() {
        let contract = fixture("ipc-contract.json");
        for (name, known, from) in [
            ("getFileBaseInvoke", Some("1f".repeat(20)), None),
            (
                "getFileBasePartInvoke",
                None,
                Some(BasePart {
                    blob: "1f".repeat(20),
                    offset: 1_046_000,
                }),
            ),
        ] {
            let args = &contract[name]["args"];
            let text = |field: &str| args[field].as_str().expect("text").to_string();
            let outbound = Arc::new(Outbound::default());
            let (rx, _registration) = registered(&outbound);
            file_base(
                &outbound,
                "h".to_string(),
                text("space"),
                text("panel"),
                serde_json::from_value(args["known"].clone()).expect("a blob or null"),
                serde_json::from_value(args["from"].clone()).expect("a part or null"),
            )
            .expect("sent");
            assert_eq!(
                rx.try_recv().ok(),
                Some(Outgoing::Message(ClientMessage::GetFileBase(GetFileBase {
                    request: RequestId(1),
                    space: "/work".to_string(),
                    panel: "plan".to_string(),
                    known,
                    from,
                })))
            );
            assert_eq!(
                outbound.kind_of(&HostId("h".to_string()), RequestId(1)),
                Some(RequestKind::Panel)
            );
        }
    }

    #[test]
    fn worktrees_are_asked_for_as_the_contract_does() {
        let contract = fixture("ipc-contract.json");
        let outbound = Arc::new(Outbound::default());
        let (rx, _registration) = registered(&outbound);
        let host = || "h".to_string();
        let args = |invoke: &str| contract[invoke]["args"].clone();
        let text = |args: &serde_json::Value, field: &str| args[field].as_str().map(str::to_string);
        let sent = || match rx.try_recv() {
            Ok(Outgoing::Message(message)) => message,
            other => panic!("nothing sent: {other:?}"),
        };

        let list = args("listWorktreesInvoke");
        worktrees(&outbound, host(), text(&list, "space").unwrap()).expect("sent");
        assert_eq!(
            sent(),
            ClientMessage::ListWorktrees(ListWorktrees {
                request: RequestId(1),
                space: "/work".to_string(),
            })
        );
        let count = args("countWorktreeInvoke");
        let (space, panel) = (text(&count, "space"), text(&count, "panel"));
        let path = text(&count, "path");
        let files = count["files"].as_bool().unwrap();
        worktree_count(
            &outbound,
            host(),
            space.unwrap(),
            panel.unwrap(),
            path,
            files,
        )
        .expect("sent");
        assert_eq!(
            sent(),
            ClientMessage::CountWorktree(CountWorktree {
                request: RequestId(2),
                space: "/work".to_string(),
                panel: "changes".to_string(),
                path: Some("/tmp/fix-login".to_string()),
                files: true,
            })
        );
        let choice = args("chooseWorktreeInvoke");
        let (space, panel) = (text(&choice, "space"), text(&choice, "panel"));
        let path = text(&choice, "path");
        worktree_choice(&outbound, host(), space.unwrap(), panel.unwrap(), path).expect("sent");
        assert_eq!(
            sent(),
            ClientMessage::ChooseWorktree(ChooseWorktree {
                request: RequestId(3),
                space: "/work".to_string(),
                panel: "changes".to_string(),
                path: None,
            })
        );
    }

    #[test]
    fn a_snippet_is_asked_for_as_the_contract_does() {
        let contract = fixture("ipc-contract.json");
        let args = &contract["getSnippetInvoke"]["args"];
        let text = |field: &str| args[field].as_str().expect("text").to_string();
        let outbound = Arc::new(Outbound::default());
        let (rx, _registration) = registered(&outbound);
        snippet(
            &outbound,
            "h".to_string(),
            text("space"),
            text("panel"),
            text("url"),
        )
        .expect("sent");
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::GetSnippet(GetSnippet {
                request: RequestId(1),
                space: "/work".to_string(),
                panel: "plan".to_string(),
                url: text("url"),
            })))
        );
        assert_eq!(
            outbound.kind_of(&HostId("h".to_string()), RequestId(1)),
            Some(RequestKind::Panel)
        );
    }

    #[test]
    fn open_file_and_list_files_send_their_requests() {
        let outbound = Arc::new(Outbound::default());
        let (rx, _registration) = registered(&outbound);
        let (host, space) = ("h".to_string(), "/work".to_string());
        let path = "docs/plan.md".to_string();
        let tile = Some("side".to_string());
        open_at(
            &outbound,
            host.clone(),
            space.clone(),
            path.clone(),
            tile.clone(),
        )
        .expect("sent");
        list_markdown(&outbound, host.clone(), space.clone()).expect("sent");
        let sent = [
            ClientMessage::OpenFile(OpenFile {
                request: RequestId(1),
                space: space.clone(),
                path,
                tile,
            }),
            ClientMessage::ListFiles(ListFiles {
                request: RequestId(2),
                space,
            }),
        ];
        for (request, message) in [RequestId(1), RequestId(2)].into_iter().zip(sent) {
            assert_eq!(rx.try_recv().ok(), Some(Outgoing::Message(message)));
            assert_eq!(
                outbound.kind_of(&HostId(host.clone()), request),
                Some(RequestKind::Panel)
            );
        }
    }

    #[test]
    fn create_and_place_and_save_setting_send_their_requests() {
        let outbound = Arc::new(Outbound::default());
        let (rx, _registration) = registered(&outbound);
        let params = CreateParams(
            [("state".to_string(), ScalarValue::String("open".to_string()))]
                .into_iter()
                .collect(),
        );
        let created = create_place(
            &outbound,
            "h".to_string(),
            "/work".to_string(),
            "gh@1/prs".to_string(),
            params.clone(),
            Some("Pull requests".to_string()),
            None,
        )
        .expect("sent");
        let saved = save(
            &outbound,
            "h".to_string(),
            "/work".to_string(),
            "gh.state".to_string(),
            ScalarValue::String("closed".to_string()),
            None,
        )
        .expect("sent");
        assert_eq!((created, saved), (DecimalU64(1), DecimalU64(2)));
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::CreateAndPlace(
                CreateAndPlace {
                    request: RequestId(1),
                    space: "/work".to_string(),
                    plugin: "gh@1/prs".to_string(),
                    params,
                    title: Some("Pull requests".to_string()),
                    tile: None,
                }
            )))
        );
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::SaveSetting(SaveSetting {
                request: RequestId(2),
                space: "/work".to_string(),
                key: "gh.state".to_string(),
                value: ScalarValue::String("closed".to_string()),
                expected: None,
            })))
        );
        for request in [RequestId(1), RequestId(2)] {
            assert_eq!(
                outbound.kind_of(&HostId("h".to_string()), request),
                Some(RequestKind::Panel)
            );
        }
    }

    #[test]
    fn approve_and_manifest_send_their_requests() {
        let outbound = Arc::new(Outbound::default());
        let (rx, _registration) = registered(&outbound);
        let hash = "cd".repeat(32);
        let manifest = get_manifest(
            &outbound,
            "h".to_string(),
            "/work".to_string(),
            "prs".to_string(),
        )
        .expect("sent");
        let approved = approve(
            &outbound,
            "h".to_string(),
            "/work".to_string(),
            "prs".to_string(),
            hash.clone(),
        )
        .expect("sent");
        assert_eq!((manifest, approved), (DecimalU64(1), DecimalU64(2)));
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::GetExecutionManifest(
                GetExecutionManifest {
                    request: RequestId(1),
                    space: "/work".to_string(),
                    panel: "prs".to_string(),
                }
            )))
        );
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::ApprovePanel(
                ApprovePanel {
                    request: RequestId(2),
                    space: "/work".to_string(),
                    panel: "prs".to_string(),
                    manifest_hash: hash,
                }
            )))
        );
        for request in [RequestId(1), RequestId(2)] {
            assert_eq!(
                outbound.kind_of(&HostId("h".to_string()), request),
                Some(RequestKind::Panel)
            );
        }
    }

    fn failed(error: IpcPanelError) -> IpcRenderReport {
        IpcRenderReport {
            space: "/work".to_string(),
            panel: "classes".to_string(),
            revision: DecimalU64(9_007_199_254_740_993),
            status: RenderStatus::RenderFailed,
            error: Some(error),
        }
    }

    #[test]
    fn report_sends_untracked_and_drops_the_error_of_a_rendered_panel() {
        let outbound = Arc::new(Outbound::default());
        let (rx, _registration) = registered(&outbound);
        let mut rendered = failed(IpcPanelError {
            code: "x".to_string(),
            message: "y".to_string(),
            line: None,
            column: None,
            snippet: None,
        });
        rendered.status = RenderStatus::Rendered;
        report(&outbound, "h".to_string(), rendered).expect("sent");
        assert_eq!(
            rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::ReportRender(
                ReportRender {
                    space: "/work".to_string(),
                    panel: "classes".to_string(),
                    revision: 9_007_199_254_740_993,
                    status: RenderStatus::Rendered,
                    error: None,
                }
            )))
        );
        assert_eq!(
            outbound.kind_of(&HostId("h".to_string()), RequestId(1)),
            None
        );
    }

    #[test]
    fn report_clips_the_error_on_char_boundaries() {
        let outbound = Arc::new(Outbound::default());
        let (rx, _registration) = registered(&outbound);
        // A 3-byte char straddles each limit, so a byte cut would split it.
        let code = format!("{}\u{20AC}", "c".repeat(63));
        let text = format!("{}\u{20AC}", "m".repeat(1023));
        let short = IpcPanelError {
            code: "ok".to_string(),
            message: "fine".to_string(),
            line: Some(3),
            column: Some(4),
            snippet: None,
        };
        report(&outbound, "h".to_string(), failed(short)).expect("sent");
        let long = IpcPanelError {
            code,
            message: text.clone(),
            line: None,
            column: None,
            snippet: Some(text),
        };
        report(&outbound, "h".to_string(), failed(long)).expect("sent");
        let sent = |rx: &mpsc::Receiver<Outgoing>| match rx.try_recv() {
            Ok(Outgoing::Message(ClientMessage::ReportRender(report))) => {
                report.error.expect("error")
            }
            other => panic!("expected a report, got {other:?}"),
        };
        let first = sent(&rx);
        assert_eq!(
            (first.code.as_str(), first.message.as_str(), first.line),
            ("ok", "fine", Some(3))
        );
        let second = sent(&rx);
        assert_eq!(second.code, "c".repeat(63));
        assert_eq!(second.message, "m".repeat(1023));
        assert_eq!(second.snippet, Some("m".repeat(1023)));
    }

    #[test]
    fn render_reports_refuse_unknown_fields() {
        let ok = json!({
            "space": "/work", "panel": "notes", "revision": "12", "status": "rendered",
            "error": null
        });
        let decoded: IpcRenderReport = serde_json::from_value(ok.clone()).expect("decodes");
        assert_eq!(decoded.revision, DecimalU64(12));
        let mut extra = ok;
        extra["extra"] = json!(1);
        assert!(serde_json::from_value::<IpcRenderReport>(extra).is_err());
    }
}
