//! The twenty-five tools: their arguments, the wait for a verdict, the remove read-back, the event
//! checks, the loader run, the source list, the subscriptions, the plugin panel refresh, the kind
//! list and lookup, the results and the audit lines.

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use combine_protocol::{
    CreatedBy, JsonRpcMessage, PageHosts, PageTask, PanelError, PanelState, RenderStatus, Renderer,
    SubscriptionDelivery, TermId,
};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::api::{PanelApi, RespondArgs, RespondError};
use super::era::{Caching, Era};
use super::jsonrpc::{
    clip, error_reply, fits, present, quoted, result_reply, INTERNAL_ERROR, SERDE_TEXT_MAX,
};
use super::note_diagrams::{check_note, ChannelClosed, NoteDiagrams};
use super::pages::{act_args, answer_text, ask_page, check_args, name_of, read_args};
use super::{tool_error_code, McpServer};
use crate::core::{
    canonical_json, check_mcp_emit, check_patterns, events_refusal, finish_lines_run, finish_run,
    finish_update_run, followed_path, records_file, stream_mode_of, topics_dts_typed,
    unknown_session_refusal, AgentItem, CallSource, CallerMatch, ClientRender, ColumnSpec,
    Descriptor, DescriptorRefusal, DescriptorSpec, EmitRefusal, EventLimits, ItemFields,
    LastGoodStatus, LastRun, ListedAvailability, ListedKind, PanelApiError, PanelCreate,
    PanelUpdate, PanelView, PatternRefusal, PluginPanelStatus, Problem, RecordTypeRegistry,
    RefreshRefusal, ResolvedCaller, ResolvedParam, ResponsePhase, ResultOutcome, RunFailure,
    RunOutcome, RunReport, RunStatus, SelectedStatusRefusal, SelectionContext,
    SelectionReadRefusal, SelectionRefreshRefusal, StatusSelector, StreamLimits, SubscribeNote,
    SubscribeRefusal, ThreadRefusal, TopicInfo, TopicRefusal, TrackerCall, TrackerRefusal,
    TrustStatus, ValidResult, BUILT_IN_TOPICS, PANELS_DIR, PANEL_ID_MAX_BYTES,
    SELECTION_VALUE_MAX_BYTES, TOPIC_MAX_BYTES,
};
use crate::model::{
    base64, json_len, valid_param_name, AgentSession, ArgWord, DoneBy, EventCursor, ItemLink,
    ItemStatus, KindRef, LayoutTab, Lifetime, PanelBody, PanelId, PluginPanelFile, PluginRef,
    RefreshPolicy, RequestPhase, Slot, SourceMode, SplitDir, SplitNode, Tile, PARAMS_MAX,
    TIME_LIMIT_DEFAULT_SECS, TIME_LIMIT_MAX_SECS, TRACKER_TAB, WEB_TAB,
};
use crate::ports::{
    CatalogEntry, LoaderEngineError, LoaderEvents, LoaderRequest, LoaderRun, McpAccess,
    PageContext, RunErrorCode, SettingsState, SourceCatalog, StreamMode, LOADER_PARAMS_MAX_BYTES,
    LOADER_SOURCE_MAX_BYTES, PAGE_DIR, STREAM_DATA_LINE_MAX_BYTES,
};

const LATER_MILESTONES_SUFFIX: &str =
    "create_panel makes Mermaid, Markdown and records panels, web pages and plugin panels";
const CREATE_ARGUMENTS: &str =
    "create_panel takes renderer and content, or plugin with optional params";
const RECORDS_FIELDS_RULE: &str =
    "records, columns, x_axis and y_axis go only with renderer records";
const HOSTS_RULE: &str = "hosts goes only with renderer web";
const RECORDS_PLACEMENT_RULE: &str = "a records panel opens over the window, not in a tile";
const RECORDS_LIFETIME_RULE: &str =
    "a records panel is a scratch panel; the user pins it to keep it";
const RECORDS_ENVELOPE_RULE: &str =
    "records must be a result envelope {type, records, as_of, errors}";
const PARAMS_NAME_RULE: &str =
    "has a name that isn't 1 to 64 bytes of a-z, 0-9 and _, starting with a letter";
const REFRESH_ARGUMENTS: &str =
    "refresh_panel takes {panel,input?}: panel a string, input {state,last?}, and no other field";
/// Four maximum-size values and 64-byte keys, including quotes, colons, commas and braces.
const FOLLOWED_STATE_MAX_BYTES: usize = 4 * (SELECTION_VALUE_MAX_BYTES + 64 + 3) + 5;
const NOT_A_PLUGIN_PANEL: &str =
    "the panel is a Mermaid or Markdown panel; only a plugin panel has a loader to run";
const SPACE_LOADING: &str =
    "the space's settings and plugin lockfile are still being read; try again";
const UNTRUSTED: &str = "the execution manifest isn't approved on this host";
const RUN_LOADER_ARGUMENTS: &str = "run_loader takes {source, type, params, paging, columns, x_axis, y_axis, plugin, time_limit_secs, lines}: source and type strings, params a JSON object, paging {mode, key}, columns [{id, label, type, highlight}] with highlight an optional boolean, x_axis and plugin strings, y_axis {min, max} of numbers, time_limit_secs an integer, lines an array of strings, and no other field";
/// How many sample lines `run_loader` maps through `onLines`: one stream batch.
const RUN_LOADER_LINES_MAX: usize = 100;
/// The most bytes of the `run_loader` tool result in the request's era, MCP text wrapper included.
const RUN_LOADER_REPLY_MAX: usize = 65_536;
/// The records and errors a `run_loader` reply starts from, before it is cut to fit.
const RUN_LOADER_RECORDS: usize = 20;
const RUN_LOADER_ERRORS: usize = 5;
/// The most bytes of the `list_sources` tool result in the request's era, MCP text wrapper included.
const LIST_SOURCES_MAX: usize = 786_432;
/// The most bytes of the `list_kinds` tool result in the request's era, MCP text wrapper included.
const LIST_KINDS_MAX: usize = 786_432;
const LIST_TILES_MAX: usize = 786_432;
/// How long a call waits for the first read of its space's layout. Not [`McpOptions::wait`],
/// which bounds the wait for a verdict.
///
/// [`McpOptions::wait`]: super::McpOptions::wait
const LAYOUT_WAIT: Duration = Duration::from_secs(5);
const PLACEMENT_NOTE: &str =
    "the panel isn't in a tile now; the user can show it from the command palette";
/// For a file panel that was open already, when the call named no tile.
const FILE_UNPLACED_NOTE: &str = "The panel is open but in no tile. Pass placement to show it.";
const FILE_UNREAD_NOTE: &str = "The file is still being read, so this says nothing of what is in it now. Call show_file again.";
const TILES_NOTE: &str = "Combine doesn't know which tab a user is looking at, and a window can show another panel of a tile than the one listed. Ask the user where to put a panel, then pass that tile's ID as placement.";
const KINDS_LOADING: &str =
    "this space's plugin lockfile or this host's plugins are still being read; try again";
const KIND_REFERENCE_RULE: &str = "kind must be <plugin>@<major>/<kind>, the form a panel type's kind takes; Combine's built-in kinds are combine@1/<kind>";
const SUBSCRIBE_ARGUMENTS: &str =
    "subscribe_events takes {topics}: topics an array of 1 to 16 strings, and no other field";
const UNSUBSCRIBE_ARGUMENTS: &str = "unsubscribe_events takes no arguments";
pub(super) const STANDALONE: &str = ResolvedCaller::STANDALONE;
/// The `agent_program` of a caller that OpenCode's shared service runs.
const SHARED_SERVICE: &str = "opencode";
const RESPOND_REQUESTS_MAX: usize = 20;
const RESPOND_REQUESTS_RULE: &str = "requests must hold 1 to 20 request numbers, each at least 1";
const RESPOND_PHASE_RULE: &str =
    r#"phase must be "start", "progress", "reply", "needs-reply", "done" or "error""#;
const TRACKER_FULL_ADVICE: &str =
    "finish or remove items of yours that are dealt with; if there are none, tell the user";
const REMOVE_CONFLICT: &str = "the panel's files changed outside Combine, so it wasn't removed";

#[derive(Clone, Copy)]
pub(super) enum Tool {
    Create,
    Update,
    Show,
    Status,
    List,
    Remove,
    Emit,
    ListTopics,
    RunLoader,
    ListSources,
    Subscribe,
    Unsubscribe,
    RefreshPanel,
    ListKinds,
    GetKind,
    ListTiles,
    Respond,
    TrackerAdd,
    TrackerUpdate,
    TrackerRemove,
    TrackerList,
    ShowFile,
    PageCheck,
    PageRead,
    PageAct,
}

impl Tool {
    pub(super) fn from_name(name: &str) -> Option<Tool> {
        match name {
            "create_panel" => Some(Tool::Create),
            "update_panel" => Some(Tool::Update),
            "show_diagram" => Some(Tool::Show),
            "panel_status" => Some(Tool::Status),
            "list_panels" => Some(Tool::List),
            "remove_panel" => Some(Tool::Remove),
            "emit_event" => Some(Tool::Emit),
            "list_event_topics" => Some(Tool::ListTopics),
            "run_loader" => Some(Tool::RunLoader),
            "list_sources" => Some(Tool::ListSources),
            "subscribe_events" => Some(Tool::Subscribe),
            "unsubscribe_events" => Some(Tool::Unsubscribe),
            "refresh_panel" => Some(Tool::RefreshPanel),
            "list_kinds" => Some(Tool::ListKinds),
            "get_kind" => Some(Tool::GetKind),
            "list_tiles" => Some(Tool::ListTiles),
            "respond" => Some(Tool::Respond),
            "tracker_add" => Some(Tool::TrackerAdd),
            "tracker_update" => Some(Tool::TrackerUpdate),
            "tracker_remove" => Some(Tool::TrackerRemove),
            "tracker_list" => Some(Tool::TrackerList),
            "show_file" => Some(Tool::ShowFile),
            "page_check" => Some(Tool::PageCheck),
            "page_read" => Some(Tool::PageRead),
            "page_act" => Some(Tool::PageAct),
            _ => None,
        }
    }

    /// Whether the tool's calls write audit lines ([`McpAudit`](super::McpAudit)).
    fn audited(self) -> bool {
        !matches!(
            self,
            Tool::Status
                | Tool::List
                | Tool::ListTopics
                | Tool::ListKinds
                | Tool::GetKind
                | Tool::ListTiles
                | Tool::TrackerList
        )
    }

    fn name(self) -> &'static str {
        match self {
            Tool::Create => "create_panel",
            Tool::Update => "update_panel",
            Tool::Show => "show_diagram",
            Tool::Status => "panel_status",
            Tool::List => "list_panels",
            Tool::Remove => "remove_panel",
            Tool::Emit => "emit_event",
            Tool::ListTopics => "list_event_topics",
            Tool::RunLoader => "run_loader",
            Tool::ListSources => "list_sources",
            Tool::Subscribe => "subscribe_events",
            Tool::Unsubscribe => "unsubscribe_events",
            Tool::RefreshPanel => "refresh_panel",
            Tool::ListKinds => "list_kinds",
            Tool::GetKind => "get_kind",
            Tool::ListTiles => "list_tiles",
            Tool::Respond => "respond",
            Tool::TrackerAdd => "tracker_add",
            Tool::TrackerUpdate => "tracker_update",
            Tool::TrackerRemove => "tracker_remove",
            Tool::TrackerList => "tracker_list",
            Tool::ShowFile => "show_file",
            Tool::PageCheck => "page_check",
            Tool::PageRead => "page_read",
            Tool::PageAct => "page_act",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs<'a> {
    renderer: Option<String>,
    content: Option<String>,
    hosts: Option<Vec<String>>,
    title: Option<String>,
    id: Option<String>,
    lifetime: Option<String>,
    idempotency_key: Option<String>,
    placement: Option<String>,
    plugin: Option<String>,
    #[serde(borrow, default, deserialize_with = "present")]
    records: Option<&'a RawValue>,
    columns: Option<Vec<ColumnArgs>>,
    x_axis: Option<String>,
    y_axis: Option<YAxisArgs>,
    #[serde(borrow, default, deserialize_with = "present")]
    kind: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present")]
    group: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present")]
    loader: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present")]
    sources: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present")]
    refresh: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present")]
    params: Option<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateArgs {
    panel: Option<String>,
    content: Option<String>,
    hosts: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    title: Option<Option<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShowArgs {
    source: Option<String>,
    title: Option<String>,
    id: Option<String>,
    idempotency_key: Option<String>,
    placement: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShowFileArgs {
    path: Option<String>,
    title: Option<String>,
    placement: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatusArgs {
    panel: Option<String>,
    revision: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    connection: Option<NonZeroU64>,
    #[serde(default, deserialize_with = "present")]
    input: Option<FollowedInputArgs>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FollowedInputArgs {
    #[serde(deserialize_with = "followed_state")]
    state: BTreeMap<String, serde_json::Value>,
    last: Option<String>,
}

impl FollowedInputArgs {
    fn context(self) -> Result<SelectionContext, ToolError> {
        if self
            .last
            .as_ref()
            .is_some_and(|key| !self.state.contains_key(key))
        {
            return Err(ToolError::invalid(
                "input.last must name a supplied state key",
            ));
        }
        Ok(SelectionContext {
            state: self.state,
            last: self.last,
        })
    }
}

/// Check the raw object span before allocating its one state tree. Reject repeated keys rather
/// than silently replacing an earlier value; numbers use serde_json's direct number path.
fn followed_state<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, serde_json::Value>, D::Error> {
    use serde::de::Error;
    let raw = <&RawValue>::deserialize(deserializer)?;
    if raw.get().len() > FOLLOWED_STATE_MAX_BYTES {
        return Err(D::Error::custom(format!(
            "input.state exceeds {FOLLOWED_STATE_MAX_BYTES} bytes of JSON text"
        )));
    }
    struct StateVisitor;
    impl<'de> serde::de::Visitor<'de> for StateVisitor {
        type Value = BTreeMap<String, serde_json::Value>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("at most four unique followed keys with non-null JSON values")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            use serde::de::Error;
            let mut state = BTreeMap::new();
            while let Some(key) = map.next_key::<String>()? {
                if state.len() == 4 || !valid_param_name(&key) || state.contains_key(&key) {
                    return Err(A::Error::custom(
                        "input.state takes at most four unique valid keys",
                    ));
                }
                let value = map.next_value::<serde_json::Value>()?;
                if value.is_null() {
                    return Err(A::Error::custom("input.state values must not be null"));
                }
                state.insert(key, value);
            }
            Ok(state)
        }
    }
    let mut deserializer = serde_json::Deserializer::from_str(raw.get());
    serde::de::Deserializer::deserialize_map(&mut deserializer, StateVisitor)
        .map_err(D::Error::custom)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveArgs {
    panel: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetKindArgs {
    kind: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubscribeArgs {
    topics: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnsubscribeArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RefreshArgs {
    panel: Option<String>,
    #[serde(default, deserialize_with = "present")]
    input: Option<FollowedInputArgs>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmitArgs<'a> {
    topic: Option<String>,
    #[serde(borrow, default, deserialize_with = "present")]
    payload: Option<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListTopicsArgs {
    typescript: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunLoaderArgs<'a> {
    source: Option<String>,
    #[serde(rename = "type")]
    record_type: Option<String>,
    #[serde(borrow, default, deserialize_with = "present")]
    params: Option<&'a RawValue>,
    paging: Option<PagingArgs>,
    columns: Option<Vec<LoaderColumnArgs>>,
    x_axis: Option<String>,
    y_axis: Option<YAxisArgs>,
    plugin: Option<String>,
    /// `Some(None)` for an explicit `null`, as for `lines`.
    #[serde(default, deserialize_with = "present")]
    time_limit_secs: Option<Option<u32>>,
    /// `None` when omitted, `Some(None)` for an explicit `null`, which is refused.
    #[serde(default, deserialize_with = "present")]
    lines: Option<Option<Vec<String>>>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct YAxisArgs {
    min: f64,
    max: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PagingArgs {
    mode: String,
    key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ColumnArgs {
    id: String,
    label: String,
    #[serde(rename = "type")]
    column_type: String,
}

/// A column of `run_loader`, which also takes what only a panel type's column has.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoaderColumnArgs {
    id: String,
    label: String,
    #[serde(rename = "type")]
    column_type: String,
    #[serde(default)]
    highlight: bool,
}

/// A panel as a tool result shows it. The field order is part of the contract.
#[derive(Serialize)]
struct PanelResult<'a> {
    panel: &'a str,
    revision: u64,
    state: PanelState,
    error: Option<&'a PanelError>,
    renderer: Option<Renderer>,
    lifetime: &'static str,
    title: Option<&'a str>,
    placement: Option<&'a str>,
    created_by: Option<&'a CreatedBy>,
    file_error: Option<&'a str>,
    read_only: bool,
    superseded: bool,
    /// Set only for a file panel.
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<FileJson<'a>>,
    /// Set only for a web panel.
    #[serde(skip_serializing_if = "Option::is_none")]
    page: Option<PageJson>,
    /// Set only by `panel_status`; every other tool's result omits it.
    #[serde(skip_serializing_if = "Option::is_none")]
    render_status: Option<Vec<RenderEntry<'a>>>,
    /// Set only by a create whose panel ended up in no tile.
    #[serde(skip_serializing_if = "Option::is_none")]
    placement_note: Option<&'static str>,
    /// Set only by `show_file`, when the file wasn't read in time.
    #[serde(skip_serializing_if = "Option::is_none")]
    file_note: Option<&'static str>,
    /// Set only by the waiting tools, for a Markdown panel with Mermaid blocks.
    #[serde(skip_serializing_if = "Option::is_none")]
    diagrams: Option<&'a NoteDiagrams>,
}

/// The folder the files of a web page are in, and the sites it may reach.
#[derive(Serialize)]
struct PageJson {
    folder: String,
    hosts: Vec<String>,
}

/// The project file a file panel shows, and why its text may be old.
#[derive(Serialize)]
struct FileJson<'a> {
    path: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<&'a str>,
}

/// A plugin panel as a tool result shows it: `PanelResult`'s fields, then the scheduler's.
#[derive(Serialize)]
struct PluginPanelResult<'a> {
    panel: &'a str,
    revision: u64,
    state: PanelState,
    error: Option<&'a PanelError>,
    renderer: Option<Renderer>,
    lifetime: &'static str,
    title: Option<&'a str>,
    placement: Option<&'a str>,
    created_by: Option<&'a CreatedBy>,
    file_error: Option<&'a str>,
    read_only: bool,
    superseded: bool,
    plugin: PluginJson<'a>,
    params: Option<Vec<ParamJson<'a>>>,
    trust: Option<TrustJson<'a>>,
    run: Option<RunJson<'a>>,
    problem: Option<ProblemJson<'a>>,
    /// Set only by `panel_status`; every other tool's result omits it.
    #[serde(skip_serializing_if = "Option::is_none")]
    render_status: Option<Vec<RenderEntry<'a>>>,
    /// Set only by a create whose panel ended up in no tile.
    #[serde(skip_serializing_if = "Option::is_none")]
    placement_note: Option<&'static str>,
}

/// Which plugin a panel names, and what became of it.
#[derive(Serialize)]
struct PluginJson<'a> {
    #[serde(rename = "ref")]
    reference: String,
    availability: Option<&'static str>,
    scope: Option<&'static str>,
    release: Option<String>,
    hash: Option<&'a str>,
}

/// One resolved parameter, with the level its value came from.
struct ParamJson<'a>(&'a ResolvedParam);

impl Serialize for ParamJson<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut param = serializer.serialize_struct("ParamJson", 4)?;
        param.serialize_field("name", &self.0.name)?;
        param.serialize_field("value", &self.0.value)?;
        param.serialize_field("from", self.0.from.as_str())?;
        param.serialize_field("setting", &self.0.setting)?;
        param.end()
    }
}

#[derive(Serialize)]
struct TrustJson<'a> {
    state: &'static str,
    manifest_hash: &'a str,
    origin: Option<&'static str>,
    unapproved_settings: &'a [String],
    /// Set only by `panel_status`.
    #[serde(skip_serializing_if = "Option::is_none")]
    manifest: Option<&'a str>,
}

#[derive(Serialize)]
struct RunJson<'a> {
    policy: &'static str,
    interval_secs: Option<u32>,
    on_event: Option<Vec<&'a str>>,
    generation: u64,
    queued: bool,
    deferred: bool,
    running: bool,
    dropped: u32,
    last: Option<LastRunJson<'a>>,
    last_good: Option<LastGoodJson>,
    stream: Option<StreamJson<'a>>,
}

/// A panel's stream, in the daemon's words: never a line or a record.
#[derive(Serialize)]
struct StreamJson<'a> {
    state: &'static str,
    label: &'a str,
    started_ms: Option<u64>,
    retry_in_ms: Option<u64>,
    appended: u64,
    lines_dropped: u64,
    points_skipped: u64,
}

/// The last run, in the daemon's words: never the loader's own message or its records.
#[derive(Serialize)]
struct LastRunJson<'a> {
    generation: u64,
    outcome: &'static str,
    code: Option<&'a str>,
    message: Option<&'a str>,
    finished_ms: u64,
    records: Option<usize>,
    errors: Option<usize>,
    event: Option<CursorJson>,
    recent_through: Option<CursorJson>,
}

#[derive(Serialize)]
struct LastGoodJson {
    result_id: String,
    generation: u64,
    finished_ms: u64,
    records: Option<usize>,
    errors: Option<usize>,
    mark: &'static str,
    event: Option<CursorJson>,
    recent_through: Option<CursorJson>,
}

/// A position in a space's event ring.
#[derive(Serialize)]
struct CursorJson {
    epoch: u64,
    seq: u64,
}

fn cursor_json(cursor: Option<EventCursor>) -> Option<CursorJson> {
    cursor.map(|cursor| CursorJson {
        epoch: cursor.epoch,
        seq: cursor.seq,
    })
}

#[derive(Serialize)]
struct ProblemJson<'a> {
    code: &'static str,
    message: &'a str,
    param: Option<&'a str>,
    level: Option<&'static str>,
    setting: Option<&'a str>,
}

/// What `refresh_panel` answers.
#[derive(Serialize)]
struct RefreshedJson<'a> {
    panel: &'a str,
    revision: u64,
    generation: u64,
}

/// What one client reported drawing of a panel.
#[derive(Serialize)]
struct RenderEntry<'a> {
    revision: u64,
    status: RenderStatus,
    error: Option<&'a PanelError>,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: ErrorDetail<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    panel: Option<ConflictPanel<'a>>,
}

#[derive(Serialize)]
struct ErrorDetail<'a> {
    code: &'a str,
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    field: Option<&'a str>,
}

#[derive(Serialize)]
struct ConflictPanel<'a> {
    id: &'a str,
    revision: u64,
    state: PanelState,
}

fn to_json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
}

fn lifetime_name(lifetime: Lifetime) -> &'static str {
    match lifetime {
        Lifetime::Persistent => "persistent",
        Lifetime::Scratch => "scratch",
    }
}

fn state_name(state: PanelState) -> &'static str {
    match state {
        PanelState::Validating => "validating",
        PanelState::Fetching => "fetching",
        PanelState::Validated => "validated",
        PanelState::ValidatedParserOnly => "validated_parser_only",
        PanelState::Failed => "failed",
        PanelState::Untrusted => "untrusted",
        PanelState::Removed => "removed",
    }
}

/// A panel as the tools show it: the store's view and, for a plugin panel, what the scheduler
/// knows of it, if it knows it yet.
struct Shown {
    view: PanelView,
    scheduled: Option<PluginPanelStatus>,
    /// Its file wasn't read in time.
    unread: bool,
}

/// How the wait for a followed file's read ended.
enum FileRead {
    Ended,
    Late,
    ChannelClosed,
}

impl Shown {
    fn of(view: PanelView) -> Shown {
        Shown {
            view,
            scheduled: None,
            unread: false,
        }
    }

    /// A file panel whose file is still being read: what was found in the earlier text, or why
    /// there was none, may not hold any more.
    fn unread(mut view: PanelView) -> Shown {
        view.state = PanelState::Validating;
        view.error = None;
        view.followed_problem = None;
        Shown {
            unread: true,
            ..Shown::of(view)
        }
    }

    /// The panel's state: a plugin panel's is the scheduler's, `validating` until it has one.
    fn state(&self) -> PanelState {
        match &self.view.file.body {
            PanelBody::Plugin(_) if self.view.state != PanelState::Removed => self
                .scheduled
                .as_ref()
                .map_or(PanelState::Validating, |status| status.state),
            _ => self.view.state,
        }
    }
}

/// `view` with what the scheduler knows of it. A static or removed panel is shown as the store
/// has it.
fn shown(api: &dyn PanelApi, view: PanelView) -> Result<Shown, PanelApiError> {
    if view.file.body.renderer().is_some() || view.state == PanelState::Removed {
        return Ok(Shown::of(view));
    }
    let scheduled = api
        .plugin_panels()?
        .into_iter()
        .find(|status| status.panel == view.id);
    Ok(Shown {
        scheduled,
        ..Shown::of(view)
    })
}

fn outcome_name(outcome: RunOutcome) -> &'static str {
    match outcome {
        RunOutcome::Ok => "ok",
        RunOutcome::Partial => "partial",
        RunOutcome::Failed => "failed",
    }
}

fn last_run_json(last: &LastRun) -> LastRunJson<'_> {
    LastRunJson {
        generation: last.generation,
        outcome: outcome_name(last.outcome),
        code: last.code.as_deref(),
        message: last.message.as_deref(),
        finished_ms: last.finished_unix_ms,
        records: last.records,
        errors: last.errors,
        event: cursor_json(last.event),
        recent_through: cursor_json(last.recent_through),
    }
}

fn last_good_json(good: &LastGoodStatus) -> LastGoodJson {
    LastGoodJson {
        result_id: good.result_id.to_string(),
        generation: good.generation,
        finished_ms: good.finished_unix_ms,
        records: good.records,
        errors: good.errors,
        mark: good.mark.as_str(),
        event: cursor_json(good.event),
        recent_through: cursor_json(good.recent_through),
    }
}

fn run_json(run: &RunStatus) -> RunJson<'_> {
    let (policy, interval_secs) = match &run.policy {
        RefreshPolicy::Manual => ("manual", None),
        RefreshPolicy::Interval { secs } => ("interval", Some(*secs)),
        RefreshPolicy::OnEvent { .. } => ("on_event", None),
    };
    let on_event = match &run.policy {
        RefreshPolicy::OnEvent { triggers } => Some(
            triggers
                .iter()
                .map(|trigger| trigger.topic.as_str())
                .collect(),
        ),
        _ => None,
    };
    RunJson {
        policy,
        interval_secs,
        on_event,
        generation: run.generation,
        queued: run.queued,
        deferred: run.deferred,
        running: run.running,
        dropped: run.dropped,
        last: run.last.as_ref().map(last_run_json),
        last_good: run.last_good.as_ref().map(last_good_json),
        stream: run.stream.as_ref().map(|stream| StreamJson {
            state: stream.state.as_str(),
            label: &stream.label,
            started_ms: stream.started_ms,
            retry_in_ms: stream.retry_in_ms,
            appended: stream.appended,
            lines_dropped: stream.lines_dropped,
            points_skipped: stream.points_skipped,
        }),
    }
}

fn trust_json(trust: &TrustStatus, manifest: bool) -> TrustJson<'_> {
    TrustJson {
        state: if trust.approved {
            "approved"
        } else {
            "untrusted"
        },
        manifest_hash: &trust.manifest_hash,
        origin: trust.origin.map(|origin| origin.as_str()),
        unapproved_settings: &trust.unapproved_settings,
        manifest: manifest.then_some(trust.manifest.as_str()),
    }
}

fn problem_json(problem: &Problem) -> ProblemJson<'_> {
    ProblemJson {
        code: problem.code.as_str(),
        message: &problem.message,
        param: problem.param.as_deref(),
        level: problem.level.map(|level| level.as_str()),
        setting: problem.setting.as_deref(),
    }
}

fn plugin_json<'a>(
    file: &PluginPanelFile,
    scheduled: Option<&'a PluginPanelStatus>,
) -> PluginJson<'a> {
    match scheduled {
        Some(status) => PluginJson {
            reference: status.plugin.reference.clone(),
            availability: status
                .plugin
                .availability
                .map(|available| available.as_str()),
            scope: status.plugin.scope.as_ref().map(|scope| scope.as_str()),
            release: status.plugin.release.map(|release| release.to_string()),
            hash: status.plugin.hash.as_deref(),
        },
        None => PluginJson {
            reference: file.reference.to_string(),
            availability: None,
            scope: None,
            release: None,
            hash: None,
        },
    }
}

/// The result JSON of a panel. A static panel's is what it always was; a plugin panel's adds the
/// scheduler's `plugin`, `params`, `trust`, `run` and `problem`, and `manifest` is shown only
/// when `manifest` is set.
fn panel_json(
    shown: &Shown,
    superseded: bool,
    renders: Option<&[ClientRender]>,
    manifest: bool,
    placement_note: Option<&'static str>,
    diagrams: Option<&NoteDiagrams>,
) -> String {
    let view = &shown.view;
    let render_status = renders.map(|renders| {
        renders
            .iter()
            .map(|render| RenderEntry {
                revision: render.revision,
                status: render.status,
                error: render.error.as_ref(),
            })
            .collect()
    });
    match &view.file.body {
        PanelBody::Static(_) | PanelBody::File(_) | PanelBody::Web(_) => to_json(&PanelResult {
            panel: &view.id,
            revision: view.revision,
            state: view.state,
            error: view.error.as_ref(),
            renderer: view.file.body.renderer(),
            lifetime: lifetime_name(view.lifetime),
            title: view.file.title.as_deref(),
            placement: view.file.placement.as_deref(),
            created_by: view.file.created_by.as_ref(),
            file_error: view.file_error.as_deref(),
            read_only: view.read_only,
            superseded,
            file: match &view.file.body {
                PanelBody::File(path) => Some(FileJson {
                    path: path.as_str(),
                    problem: view
                        .followed_problem
                        .as_ref()
                        .map(|problem| problem.message.as_str()),
                }),
                PanelBody::Static(_) | PanelBody::Plugin(_) | PanelBody::Web(_) => None,
            },
            page: match &view.file.body {
                PanelBody::Web(hosts) => Some(PageJson {
                    folder: format!(
                        "{}/.workspace/{PANELS_DIR}/{}/{PAGE_DIR}",
                        view.space.0.trim_end_matches('/'),
                        view.id
                    ),
                    hosts: hosts.to_list(),
                }),
                PanelBody::Static(_) | PanelBody::Plugin(_) | PanelBody::File(_) => None,
            },
            render_status,
            placement_note,
            file_note: shown.unread.then_some(FILE_UNREAD_NOTE),
            diagrams,
        }),
        PanelBody::Plugin(file) => {
            let scheduled = shown.scheduled.as_ref();
            to_json(&PluginPanelResult {
                panel: &view.id,
                revision: view.revision,
                state: shown.state(),
                error: None,
                renderer: None,
                lifetime: lifetime_name(view.lifetime),
                title: view.file.title.as_deref(),
                placement: view.file.placement.as_deref(),
                created_by: view.file.created_by.as_ref(),
                file_error: view.file_error.as_deref(),
                read_only: view.read_only,
                superseded,
                plugin: plugin_json(file, scheduled),
                params: scheduled
                    .and_then(|status| status.params.as_ref())
                    .map(|params| params.iter().map(ParamJson).collect()),
                trust: scheduled
                    .and_then(|status| status.trust.as_ref())
                    .map(|trust| trust_json(trust, manifest)),
                run: scheduled
                    .and_then(|status| status.run.as_ref())
                    .map(run_json),
                problem: scheduled
                    .and_then(|status| status.problem.as_ref())
                    .map(problem_json),
                render_status,
                placement_note,
            })
        }
    }
}

/// What a tool call answers: the text of the result and whether it is an error.
struct Reply {
    text: String,
    is_error: bool,
}

impl Reply {
    fn panel(
        shown: &Shown,
        superseded: bool,
        placement_note: Option<&'static str>,
        diagrams: Option<&NoteDiagrams>,
    ) -> Reply {
        Reply {
            text: panel_json(shown, superseded, None, false, placement_note, diagrams),
            is_error: false,
        }
    }

    /// The `tools/call` result JSON in the request's era.
    fn result(&self, era: Era) -> String {
        let body = format!(
            r#"{{"content":[{{"type":"text","text":{}}}],"isError":{}}}"#,
            quoted(&self.text),
            self.is_error
        );
        era.result(&body, Caching::Uncached)
    }
}

/// A `tools/call` result of a text and a picture, which is a JPEG.
fn picture_result(text: &str, picture: Option<&[u8]>, era: Era) -> String {
    let image = picture.map_or_else(String::new, |jpeg| {
        format!(
            r#",{{"type":"image","data":"{}","mimeType":"image/jpeg"}}"#,
            base64(jpeg)
        )
    });
    let body = format!(
        r#"{{"content":[{{"type":"text","text":{}}}{image}],"isError":false}}"#,
        quoted(text)
    );
    era.result(&body, Caching::Uncached)
}

pub(super) struct ToolError {
    pub(super) code: &'static str,
    message: String,
    field: Option<&'static str>,
    conflict: Option<(String, u64, PanelState)>,
}

impl ToolError {
    fn new(code: &'static str, message: impl Into<String>) -> ToolError {
        ToolError {
            code,
            message: message.into(),
            field: None,
            conflict: None,
        }
    }

    pub(super) fn invalid(message: impl Into<String>) -> ToolError {
        ToolError::new("invalid_arguments", message)
    }

    pub(super) fn not_supported(message: impl Into<String>) -> ToolError {
        ToolError::new("not_supported", message)
    }

    fn invalid_field(field: &'static str, message: impl Into<String>) -> ToolError {
        ToolError {
            field: Some(field),
            ..ToolError::new("invalid_field", message)
        }
    }

    pub(super) fn required(name: &str) -> ToolError {
        ToolError::invalid(format!("{name} is required"))
    }

    fn api(error: &PanelApiError) -> ToolError {
        ToolError {
            code: tool_error_code(error),
            message: error.to_string(),
            field: match error {
                PanelApiError::InvalidField { field, .. }
                | PanelApiError::InvalidPluginField { field, .. } => Some(field),
                _ => None,
            },
            conflict: None,
        }
    }

    fn reply(&self) -> Reply {
        let panel = self
            .conflict
            .as_ref()
            .map(|(id, revision, state)| ConflictPanel {
                id,
                revision: *revision,
                state: *state,
            });
        Reply {
            text: to_json(&ErrorBody {
                error: ErrorDetail {
                    code: self.code,
                    message: &self.message,
                    field: self.field,
                },
                panel,
            }),
            is_error: true,
        }
    }
}

/// How a mutating call ended, for its audit line.
enum End {
    View { revision: u64, state: PanelState },
    Refreshed { generation: u64 },
    Page { loaded: bool, steps: Option<u32> },
    Error(&'static str),
}

struct Entry {
    panel: Option<String>,
    end: End,
}

/// A tool call's answer (`None` when its connection closed first) and its audit entry.
type Outcome = (Option<Reply>, Entry);

fn refused(error: ToolError, panel: Option<String>) -> Outcome {
    let entry = Entry {
        panel,
        end: End::Error(error.code),
    };
    (Some(error.reply()), entry)
}

fn entry_of(shown: &Shown) -> Entry {
    Entry {
        panel: Some(shown.view.id.clone()),
        end: End::View {
            revision: shown.view.revision,
            state: shown.state(),
        },
    }
}

fn answered(shown: &Shown, superseded: bool) -> Outcome {
    (
        Some(Reply::panel(shown, superseded, None, None)),
        entry_of(shown),
    )
}

fn interrupted(shown: &Shown) -> Outcome {
    (None, entry_of(shown))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RespondInput {
    panel: String,
    requests: Vec<u64>,
    phase: String,
    text: Option<String>,
}

#[derive(Serialize)]
struct RespondedBody<'a> {
    space: &'a str,
    panel: &'a str,
    requests: Vec<RespondedRequest>,
}

#[derive(Serialize)]
struct RespondedRequest {
    id: u64,
    phase: RequestPhase,
}

/// The call `respond`'s arguments ask for, with the phase as they name it.
fn respond_args(
    arguments: Option<&RawValue>,
    by: Option<TermId>,
) -> Result<(RespondArgs, String), ToolError> {
    let input: RespondInput = parse_args(arguments)?;
    let phase = match input.phase.as_str() {
        "start" => ResponsePhase::Start,
        "progress" => ResponsePhase::Progress,
        "reply" => ResponsePhase::Reply,
        "needs-reply" => ResponsePhase::NeedsReply,
        "done" => ResponsePhase::Done,
        "error" => ResponsePhase::Error,
        _ => return Err(ToolError::invalid(RESPOND_PHASE_RULE)),
    };
    let count = input.requests.len();
    if count == 0 || count > RESPOND_REQUESTS_MAX || input.requests.contains(&0) {
        return Err(ToolError::invalid(RESPOND_REQUESTS_RULE));
    }
    let args = RespondArgs {
        panel: input.panel,
        requests: input.requests,
        phase,
        text: input.text,
        by,
    };
    Ok((args, input.phase))
}

fn respond_refusal(error: &RespondError) -> ToolError {
    let (code, refusal) = match *error {
        RespondError::Panel(ref error) => return ToolError::api(error),
        RespondError::UnknownRequest(id) => ("unknown_request", ThreadRefusal::UnknownRequest(id)),
        RespondError::RequestClosed(id) => ("request_closed", ThreadRefusal::RequestClosed(id)),
        RespondError::NotSent(id) => ("request_not_sent", ThreadRefusal::NotSent(id)),
        RespondError::ThreadFull => ("thread_full", ThreadRefusal::ThreadFull),
    };
    ToolError::new(code, refusal.to_string())
}

/// A link of an item as agents write and read it: `{"url": …}`, `{"panel": "<id>"}` or
/// `{"file": "docs/plan.md"}`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AgentLink<T> {
    Url(T),
    Panel(T),
    File(T),
}

impl<'a> AgentLink<&'a str> {
    fn of(link: &'a ItemLink) -> Self {
        match link {
            ItemLink::Url(url) => AgentLink::Url(url),
            ItemLink::Panel { id, .. } => AgentLink::Panel(id),
            ItemLink::File(path) => AgentLink::File(path),
        }
    }
}

fn kept_links(links: Vec<AgentLink<String>>) -> Vec<ItemLink> {
    let kept = links.into_iter().map(|link| match link {
        AgentLink::Url(url) => ItemLink::Url(url),
        AgentLink::Panel(id) => ItemLink::Panel { id, title: None },
        AgentLink::File(path) => ItemLink::File(path),
    });
    kept.collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemAddArgs {
    title: String,
    status: ItemStatus,
    #[serde(default, deserialize_with = "present")]
    detail: Option<String>,
    #[serde(default, deserialize_with = "present")]
    links: Option<Vec<AgentLink<String>>>,
    #[serde(default, deserialize_with = "present")]
    key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemUpdateArgs {
    item: NonZeroU64,
    #[serde(default, deserialize_with = "present")]
    title: Option<String>,
    #[serde(default, deserialize_with = "present")]
    status: Option<ItemStatus>,
    #[serde(default, deserialize_with = "present")]
    detail: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    links: Option<Vec<AgentLink<String>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemRemoveArgs {
    item: NonZeroU64,
}

/// An item as its agents are told it. The list has the fields after `mine` too.
#[derive(Serialize)]
struct ItemBody<'a> {
    id: u64,
    title: &'a str,
    status: ItemStatus,
    done_by: Option<DoneBy>,
    key: Option<&'a str>,
    mine: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<Option<&'a str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    links: Option<Vec<AgentLink<&'a str>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    written_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checked_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    postponed_until_ms: Option<u64>,
}

fn item_json(AgentItem { item, mine }: &AgentItem, listed: bool) -> String {
    to_json(&ItemBody {
        id: item.id,
        title: &item.title,
        status: item.status,
        done_by: item.done.map(|done| done.by),
        key: item.key.as_deref(),
        mine: *mine,
        detail: listed.then_some(item.detail.as_deref()),
        links: listed.then(|| item.links.iter().map(AgentLink::of).collect()),
        written_ms: listed.then_some(item.written_ms),
        checked_ms: listed.then_some(item.checked_ms),
        postponed_until_ms: item.postponed_until_ms.filter(|_| listed),
    })
}

/// Told with an open item that nobody owns, which the caller just added or changed.
const NO_OWNER_NOTE: &str = "This item has no owner: Combine can't tell which terminal this call comes from, so no agent is told when the user answers or starts it. If you run in a terminal of Combine, restart or reconnect this MCP server, then add the item again with the same key. Otherwise ask the user in your own session.";

/// What a tracker tool's arguments ask for.
fn tracker_call(tool: Tool, arguments: Option<&RawValue>) -> Result<TrackerCall, ToolError> {
    Ok(match tool {
        Tool::TrackerAdd => {
            let args: ItemAddArgs = parse_args(arguments)?;
            TrackerCall::Add {
                key: args.key,
                fields: ItemFields {
                    title: Some(args.title),
                    status: Some(args.status),
                    detail: args.detail.map(Some),
                    links: args.links.map(kept_links),
                },
            }
        }
        Tool::TrackerUpdate => {
            let args: ItemUpdateArgs = parse_args(arguments)?;
            TrackerCall::Update {
                id: args.item.get(),
                fields: ItemFields {
                    title: args.title,
                    status: args.status,
                    detail: args.detail,
                    links: args.links.map(kept_links),
                },
            }
        }
        _ => TrackerCall::Remove {
            id: parse_args::<ItemRemoveArgs>(arguments)?.item.get(),
        },
    })
}

fn tracker_refusal(refusal: &TrackerRefusal) -> ToolError {
    // The refusal's own words are the user's, who may finish any item.
    let full = |why: &str| ToolError::new("tracker_full", format!("{why}; {TRACKER_FULL_ADVICE}"));
    match refusal {
        TrackerRefusal::Invalid(_) => ToolError::invalid(refusal.to_string()),
        TrackerRefusal::Panel(error) => ToolError::api(error),
        TrackerRefusal::UnknownItem(_) => ToolError::new("unknown_item", refusal.to_string()),
        TrackerRefusal::ItemDone(_) => ToolError::new("item_done", refusal.to_string()),
        TrackerRefusal::SpaceFull => full("this space has no room for another open item"),
        TrackerRefusal::HostFull => full("this host has no room for another open item"),
        TrackerRefusal::TooLarge => full("the tracker has no room for this much text"),
    }
}

/// `count` when `fit` takes them all, else the most it takes, which may be none.
fn most_that_fit(count: usize, fit: impl Fn(usize) -> bool) -> usize {
    if fit(count) {
        return count;
    }
    let (mut fitting, mut over) = (0, count);
    while over - fitting > 1 {
        let middle = fitting + (over - fitting) / 2;
        if fit(middle) {
            fitting = middle;
        } else {
            over = middle;
        }
    }
    fitting
}

pub(super) fn parse_args<'a, T: Deserialize<'a>>(
    raw: Option<&'a RawValue>,
) -> Result<T, ToolError> {
    let text = raw.map_or("{}", |raw| raw.get());
    if !text.trim_start().starts_with('{') {
        return Err(ToolError::invalid("arguments must be an object"));
    }
    serde_json::from_str(text)
        .map_err(|error| ToolError::invalid(clip(&error.to_string(), SERDE_TEXT_MAX)))
}

/// A tile's rectangle, as shares of its tab.
#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

fn tile_rects<'a>(node: &'a SplitNode, rect: Rect, rects: &mut Vec<(&'a Tile, Rect)>) {
    match node {
        SplitNode::Tile(tile) => rects.push((tile, rect)),
        SplitNode::Split(split) => {
            let (mut a, mut b) = (rect, rect);
            match split.dir {
                SplitDir::H => {
                    a.width = rect.width * split.ratio;
                    b.x = rect.x + a.width;
                    b.width = rect.width - a.width;
                }
                SplitDir::V => {
                    a.height = rect.height * split.ratio;
                    b.y = rect.y + a.height;
                    b.height = rect.height - a.height;
                }
            }
            tile_rects(&split.a, a, rects);
            tile_rects(&split.b, b, rects);
        }
    }
}

/// Where a rectangle is in its tab, in plain words: `top right`, `left`, `center`, `whole tab`.
fn place_words(rect: Rect) -> String {
    const EDGE: f64 = 1e-9;
    let word = |from: f64, to: f64, first, middle, last| match (from <= EDGE, to >= 1.0 - EDGE) {
        (true, true) => None,
        (true, false) => Some(first),
        (false, true) => Some(last),
        (false, false) => Some(middle),
    };
    let vertical = word(rect.y, rect.y + rect.height, "top", "middle", "bottom");
    let horizontal = word(rect.x, rect.x + rect.width, "left", "center", "right");
    match (vertical, horizontal) {
        (None, None) => "whole tab".to_owned(),
        (Some("middle"), Some("center")) => "center".to_owned(),
        (Some(word), None) | (None, Some(word)) => word.to_owned(),
        (Some(vertical), Some(horizontal)) => format!("{vertical} {horizontal}"),
    }
}

/// The `list_tiles` entries of one layout tab, in reading order: by top edge, then left edge.
fn tile_entries(tab: &LayoutTab, panels: &[PanelView]) -> Vec<String> {
    let whole = Rect {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    };
    let mut rects = Vec::new();
    tile_rects(&tab.root, whole, &mut rects);
    // Rounded, so edges that differ only by float error compare equal.
    let edge = |at: f64| (at * 1e6).round() as i64;
    rects.sort_by_key(|(_, rect)| (edge(rect.y), edge(rect.x)));
    rects
        .into_iter()
        .map(|(tile, rect)| {
            let shown = tile.active.as_ref().map_or_else(
                || "null".to_owned(),
                |panel| {
                    format!(
                        r#"{{"panel":{},"title":{}}}"#,
                        quoted(panel.as_str()),
                        quoted_or_null(shown_title(panel, panels).as_deref())
                    )
                },
            );
            format!(
                r#"{{"tile":{},"place":{},"share":{},"shown":{}}}"#,
                quoted(tile.id.as_str()),
                quoted(&place_words(rect)),
                (rect.width * rect.height * 100.0).round(),
                shown
            )
        })
        .collect()
}

/// A panel's title, else a plugin panel's reference. A terminal tab is named for what it shows.
fn shown_title(panel: &PanelId, panels: &[PanelView]) -> Option<String> {
    if *panel == PanelId::active_terminal() {
        return Some("the active terminal".to_owned());
    }
    if panel.as_str() == TRACKER_TAB {
        return Some("the user's tracker".to_owned());
    }
    if panel.as_str() == WEB_TAB {
        return Some("the space's web pages".to_owned());
    }
    if panel.is_terminal_tab() {
        return Some("a pinned terminal".to_owned());
    }
    let view = panels.iter().find(|view| view.id == panel.as_str())?;
    view.file.title.clone().or_else(|| match &view.file.body {
        PanelBody::Plugin(file) => Some(file.reference.to_string()),
        PanelBody::File(path) => Some(path.as_str().to_owned()),
        PanelBody::Static(_) | PanelBody::Web(_) => None,
    })
}

/// The `hosts` of a web page.
fn page_hosts(hosts: &[String]) -> Result<PageHosts, ToolError> {
    PageHosts::parse(hosts).map_err(|why| ToolError::invalid_field("hosts", why.to_string()))
}

/// The `plugin` and `params` of a plugin panel's create: the reference's grammar, and the shape of
/// the values as a `panel.json` checks them. Which parameters the panel type declares is the
/// daemon's check.
fn plugin_body(
    plugin: Option<&str>,
    params: Option<&RawValue>,
) -> Result<PluginPanelFile, ToolError> {
    let reference = PluginRef::parse(plugin.unwrap_or_default())
        .map_err(|why| ToolError::invalid_field("plugin", why))?;
    let params = match params {
        Some(raw) if raw.get().trim_start().starts_with('{') => serde_json::from_str(raw.get())
            .map_err(|_| ToolError::invalid_field("params", "must be an object"))?,
        Some(_) => return Err(ToolError::invalid_field("params", "must be an object")),
        None => BTreeMap::new(),
    };
    let file = PluginPanelFile { reference, params };
    if file.params.len() > PARAMS_MAX {
        return Err(ToolError::invalid_field(
            "params",
            format!(
                "params holds {} values; the limit is {PARAMS_MAX}",
                file.params.len()
            ),
        ));
    }
    if file.params.keys().any(|name| !valid_param_name(name)) {
        return Err(ToolError::invalid_field("params", PARAMS_NAME_RULE));
    }
    for (name, value) in &file.params {
        if !(value.is_string() || value.is_number() || value.is_boolean()) {
            return Err(ToolError::invalid_field(
                "params",
                format!("params.{name} must be a string, number or boolean"),
            ));
        }
    }
    Ok(file)
}

/// The tool error of a refused refresh. The scheduler's `Untrusted` carries no text: the message
/// is the panel's problem, which the scheduler states.
fn refresh_error(refusal: RefreshRefusal, panel: &str, api: &dyn PanelApi) -> ToolError {
    match refusal {
        RefreshRefusal::Api(error) => ToolError::api(&error),
        RefreshRefusal::NotPluginPanel => ToolError::new("not_a_plugin_panel", NOT_A_PLUGIN_PANEL),
        RefreshRefusal::Pending => ToolError::new("space_loading", SPACE_LOADING),
        RefreshRefusal::Untrusted => {
            let message = api.plugin_panels().ok().and_then(|statuses| {
                statuses
                    .into_iter()
                    .find(|status| status.panel == panel)
                    .and_then(|status| status.problem)
                    .map(|problem| problem.message)
            });
            ToolError::new("untrusted", message.unwrap_or_else(|| UNTRUSTED.to_owned()))
        }
        RefreshRefusal::PluginUnavailable(message) => ToolError::new("plugin_unavailable", message),
        RefreshRefusal::InvalidParams(message) => ToolError::new("invalid_params", message),
        RefreshRefusal::FollowedInputRequired => {
            ToolError::invalid_field("input", "followed input is required")
        }
    }
}

/// The text of the records file a records panel's arguments make: the descriptor from the
/// envelope's type, `columns`, `x_axis` and `y_axis`, and the envelope checked as a loader's result is.
fn records_content(args: &CreateArgs<'_>) -> Result<String, ToolError> {
    let envelope = || ToolError::invalid_field("records", RECORDS_ENVELOPE_RULE);
    let records = args.records.ok_or_else(envelope)?.get();
    if !records.starts_with('{') {
        return Err(envelope());
    }
    #[derive(Deserialize)]
    struct Envelope<'a> {
        #[serde(rename = "type")]
        record_type: Option<&'a str>,
    }
    let record_type = serde_json::from_str::<Envelope<'_>>(records)
        .ok()
        .and_then(|envelope| envelope.record_type)
        .ok_or_else(envelope)?;
    let columns = args.columns.as_ref().map(|columns| {
        columns
            .iter()
            .map(|column| ColumnSpec {
                id: &column.id,
                label: &column.label,
                column_type: &column.column_type,
                highlight: false,
            })
            .collect()
    });
    let descriptor = Descriptor::check(&DescriptorSpec {
        record_type,
        paging: None,
        columns,
        x_axis: args.x_axis.as_deref(),
        y_axis: args.y_axis.map(|range| (range.min, range.max)),
        plugin: None,
    })
    .map_err(|refusal| {
        let field = match refusal {
            DescriptorRefusal::UnknownType => "records",
            DescriptorRefusal::XAxisMissing
            | DescriptorRefusal::XAxisNotSeries
            | DescriptorRefusal::XAxisValue => "x_axis",
            DescriptorRefusal::YAxisNotSeries | DescriptorRefusal::YAxisValue => "y_axis",
            _ => "columns",
        };
        ToolError::invalid_field(field, refusal.records_message())
    })?;
    let registry = RecordTypeRegistry::shipped().map_err(|error| {
        ToolError::new(
            "loader_unavailable",
            format!("the record types failed to load: {error}"),
        )
    })?;
    records_file(registry, &descriptor, records).map_err(|refusal| {
        let summary = match refusal.index {
            Some(index) if !refusal.pointer.is_empty() => {
                format!("record {index} at {}: {}", refusal.pointer, refusal.summary)
            }
            None if !refusal.pointer.is_empty() => {
                format!("{}: {}", refusal.pointer, refusal.summary)
            }
            _ => refusal.summary,
        };
        ToolError::invalid_field("records", summary)
    })
}

fn refused_arguments(args: &CreateArgs<'_>) -> Option<ToolError> {
    if args.kind.is_some() {
        return Some(ToolError::invalid(
            "kind isn't a create_panel argument: only a plugin panel type fills a kind; create a plugin panel with plugin instead",
        ));
    }
    if args.group.is_some() {
        return Some(ToolError::invalid(
            "group isn't a create_panel argument: there are no panel groups, so each panel is placed on its own",
        ));
    }
    None
}

fn later_milestone(args: &CreateArgs<'_>) -> Option<ToolError> {
    let refusals: [(bool, &str); 3] = [
        (
            args.loader.is_some(),
            "loaders come with milestone M3 (loaders and data panels)",
        ),
        (
            args.sources.is_some(),
            "live sources come with milestone M3 (loaders and data panels)",
        ),
        (
            args.refresh.is_some(),
            "refresh policies come with milestone M3 (loaders and data panels)",
        ),
    ];
    refusals
        .iter()
        .find(|(present, _)| *present)
        .map(|(_, what)| ToolError::not_supported(format!("{what}; {LATER_MILESTONES_SUFFIX}")))
}

impl McpServer {
    pub(super) fn run_tool(
        &self,
        tool: Tool,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        closed: &AtomicBool,
        id: &str,
        era: Era,
    ) -> Option<JsonRpcMessage> {
        let answer = |result: String| result_reply(Some(id), &result);
        let (reply, entry) = match tool {
            Tool::Create => self.create(arguments, api, closed),
            Tool::Update => self.update(arguments, api, closed),
            Tool::Show => self.show(arguments, api, closed),
            Tool::ShowFile => self.show_file(arguments, api, closed),
            Tool::PageCheck | Tool::PageRead | Tool::PageAct => {
                return self
                    .use_page(tool, arguments, api, closed, (id, era))
                    .map(answer)
            }
            Tool::Remove => self.remove(arguments, api, closed),
            Tool::Status => return Some(answer(self.status(arguments, api).result(era))),
            Tool::List => return Some(answer(self.list(arguments, api, id, era))),
            Tool::Emit => return Some(answer(self.emit_event(arguments, api, era))),
            Tool::ListTopics => return Some(self.list_event_topics(arguments, api, id, era)),
            Tool::RunLoader => return Some(answer(self.run_loader(arguments, api, era))),
            Tool::ListSources => return Some(answer(self.list_sources(arguments, api, id, era))),
            Tool::Subscribe => return Some(answer(self.subscribe_events(arguments, api, era))),
            Tool::Unsubscribe => return Some(answer(self.unsubscribe_events(arguments, api, era))),
            Tool::ListKinds => return Some(answer(self.list_kinds(arguments, api, id, era))),
            Tool::GetKind => return Some(answer(self.get_kind(arguments, api, era))),
            Tool::RefreshPanel => self.refresh_panel(arguments, api),
            Tool::ListTiles => return self.list_tiles(arguments, api, closed, id, era).map(answer),
            Tool::Respond => return Some(answer(self.respond(arguments, api, era))),
            Tool::TrackerAdd | Tool::TrackerUpdate | Tool::TrackerRemove => {
                return Some(answer(self.change_item(tool, arguments, api, era)))
            }
            Tool::TrackerList => return Some(answer(self.list_items(arguments, api, id, era))),
        };
        self.audit_call(tool, &entry);
        reply.map(|reply| answer(reply.result(era)))
    }

    /// A tool that uses a web page. Its audit line has the panel and what became of the call, and
    /// nothing that comes from the page.
    fn use_page(
        &self,
        tool: Tool,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        closed: &AtomicBool,
        (id, era): (&str, Era),
    ) -> Option<String> {
        let refused = |error: ToolError, panel: Option<String>| {
            let end = End::Error(error.code);
            self.audit_call(tool, &Entry { panel, end });
            Some(error.reply().result(era))
        };
        let call = match tool {
            Tool::PageRead => read_args(arguments),
            Tool::PageAct => act_args(arguments),
            _ => check_args(arguments),
        };
        let call = match call {
            Ok(call) => call,
            Err((error, panel)) => return refused(error, panel),
        };
        let page = call.page.clone();
        let with_text = !matches!(call.task, PageTask::Read { text: false, .. });
        let named = name_of(&page);
        let mut done = match ask_page(call, api, closed, self.options.poll) {
            Some(Ok(done)) => done,
            Some(Err(why)) => {
                return refused(ToolError::new(why.code(), why.to_string()), Some(named))
            }
            None => return None,
        };
        let end = End::Page {
            loaded: done.report.loaded,
            steps: done.report.steps_done,
        };
        self.audit_call(
            tool,
            &Entry {
                panel: Some(named),
                end,
            },
        );
        // The page's words take more room as JSON in JSON than their limits count.
        loop {
            let text = answer_text(&page, &done, with_text);
            let result = picture_result(&text, done.picture.as_deref(), era);
            if fits(Some(id), &result) || !done.report.shorten() {
                return Some(result);
            }
        }
    }

    /// Answers `unknown_space` to a call that ignores its terminal claim and whose folder is in
    /// no space. A tool that writes audit lines gets one.
    pub(super) fn refuse_no_folder(&self, tool: Tool, id: &str, era: Era) -> JsonRpcMessage {
        let error = ToolError::api(&PanelApiError::UnknownSpace);
        if tool.audited() {
            self.audit.record(&format!(
                "mcp {} space=null error={}",
                tool.name(),
                error.code
            ));
        }
        result_reply(Some(id), &error.reply().result(era))
    }

    fn audit_call(&self, tool: Tool, entry: &Entry) {
        let slot = self
            .caller
            .slot
            .as_deref()
            .map_or_else(|| "null".to_owned(), |slot| format!("{slot:?}"));
        let panel = entry.panel.as_deref().map_or_else(
            || "null".to_owned(),
            |panel| format!("{:?}", clip(panel, PANEL_ID_MAX_BYTES)),
        );
        let end = match &entry.end {
            End::View { revision, state } => {
                format!("revision={revision} state={}", state_name(*state))
            }
            End::Refreshed { generation } => format!("generation={generation}"),
            End::Page {
                loaded,
                steps: None,
            } => format!("loaded={loaded}"),
            End::Page {
                steps: Some(steps), ..
            } => format!("steps={steps}"),
            End::Error(code) => format!("error={code}"),
        };
        self.audit.record(&format!(
            "mcp {} space={:?} slot={slot} panel={panel} {end}",
            tool.name(),
            self.space().0
        ));
    }

    fn create(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        closed: &AtomicBool,
    ) -> Outcome {
        let args: CreateArgs<'_> = match parse_args(arguments) {
            Ok(args) => args,
            Err(error) => return refused(error, None),
        };
        let named = args.id.clone();
        if let Some(error) = refused_arguments(&args) {
            return refused(error, named);
        }
        if let Some(error) = later_milestone(&args) {
            return refused(error, named);
        }
        match (args.renderer.is_some(), args.plugin.is_some()) {
            (true, false) => {}
            (false, true) => return self.create_plugin(args, named, api, closed),
            _ => return refused(ToolError::invalid(CREATE_ARGUMENTS), named),
        }
        if args.hosts.is_some() && args.renderer.as_deref() != Some("web") {
            return refused(ToolError::invalid(HOSTS_RULE), named);
        }
        let renderer = match args.renderer.as_deref() {
            Some("web") => return self.create_web(args, named, api, closed),
            Some("mermaid") => Renderer::Mermaid,
            Some("markdown") => Renderer::Markdown,
            Some("records") => return self.create_records(args, named, api, closed),
            Some("terminal") => {
                return refused(
                    ToolError::not_supported(
                        "terminals can't be created through MCP; the user starts terminals from Add terminal",
                    ),
                    named,
                )
            }
            _ => {
                return refused(
                    ToolError::invalid(r#"renderer must be "mermaid", "markdown", "records" or "web""#),
                    named,
                )
            }
        };
        let Some(content) = args.content else {
            return refused(ToolError::required("content"), named);
        };
        if args.params.is_some() {
            return refused(ToolError::invalid("params goes only with plugin"), named);
        }
        if args.records.is_some()
            || args.columns.is_some()
            || args.x_axis.is_some()
            || args.y_axis.is_some()
        {
            return refused(ToolError::invalid(RECORDS_FIELDS_RULE), named);
        }
        let lifetime = match args.lifetime.as_deref() {
            None | Some("persistent") => Lifetime::Persistent,
            Some("scratch") => Lifetime::Scratch,
            Some(_) => {
                return refused(
                    ToolError::invalid(r#"lifetime must be "persistent" or "scratch""#),
                    named,
                )
            }
        };
        let request = PanelCreate {
            id: args.id,
            lifetime,
            body: PanelBody::Static(renderer),
            title: args.title,
            idempotency_key: args.idempotency_key,
            created_by: Some(self.created_by()),
            placement: args.placement,
            content,
        };
        self.create_and_wait(request, named, api, closed)
    }

    /// The records form of `create_panel`: the checks of a records panel that the arguments alone
    /// decide, then the records file, built and checked as a loader's result is.
    fn create_records(
        &self,
        args: CreateArgs<'_>,
        named: Option<String>,
        api: &dyn PanelApi,
        closed: &AtomicBool,
    ) -> Outcome {
        if args.content.is_some() {
            return refused(
                ToolError::invalid("a records panel takes records, not content"),
                named,
            );
        }
        if args.params.is_some() {
            return refused(ToolError::invalid("params goes only with plugin"), named);
        }
        if args.placement.is_some() {
            return refused(
                ToolError::invalid_field("placement", RECORDS_PLACEMENT_RULE),
                named,
            );
        }
        match args.lifetime.as_deref() {
            None | Some("scratch") => {}
            Some("persistent") => {
                return refused(
                    ToolError::invalid_field("lifetime", RECORDS_LIFETIME_RULE),
                    named,
                )
            }
            Some(_) => {
                return refused(
                    ToolError::invalid(r#"lifetime must be "persistent" or "scratch""#),
                    named,
                )
            }
        }
        let content = match records_content(&args) {
            Ok(content) => content,
            Err(error) => return refused(error, named),
        };
        let request = PanelCreate {
            id: args.id,
            lifetime: Lifetime::Scratch,
            body: PanelBody::Static(Renderer::Records),
            title: args.title,
            idempotency_key: args.idempotency_key,
            created_by: Some(self.created_by()),
            placement: None,
            content,
        };
        self.create_and_wait(request, named, api, closed)
    }

    /// The web form of `create_panel`: `content` is the page's first file, and the answer names the
    /// folder the agent writes the others in.
    fn create_web(
        &self,
        args: CreateArgs<'_>,
        named: Option<String>,
        api: &dyn PanelApi,
        closed: &AtomicBool,
    ) -> Outcome {
        let Some(content) = args.content else {
            return refused(ToolError::required("content"), named);
        };
        if args.params.is_some() {
            return refused(ToolError::invalid("params goes only with plugin"), named);
        }
        if args.records.is_some()
            || args.columns.is_some()
            || args.x_axis.is_some()
            || args.y_axis.is_some()
        {
            return refused(ToolError::invalid(RECORDS_FIELDS_RULE), named);
        }
        match args.lifetime.as_deref() {
            None | Some("persistent") => {}
            Some(_) => {
                return refused(
                    ToolError::invalid_field("lifetime", "a web page is persistent"),
                    named,
                )
            }
        }
        let hosts = match page_hosts(args.hosts.as_deref().unwrap_or_default()) {
            Ok(hosts) => hosts,
            Err(error) => return refused(error, named),
        };
        let request = PanelCreate {
            id: args.id,
            lifetime: Lifetime::Persistent,
            body: PanelBody::Web(hosts),
            title: args.title,
            idempotency_key: args.idempotency_key,
            created_by: Some(self.created_by()),
            placement: args.placement,
            content,
        };
        self.create_and_wait(request, named, api, closed)
    }

    /// The plugin form of `create_panel`: the checks of a plugin panel that the arguments alone
    /// decide. Its plugin and params are checked against the installs when the daemon creates it.
    fn create_plugin(
        &self,
        args: CreateArgs<'_>,
        named: Option<String>,
        api: &dyn PanelApi,
        closed: &AtomicBool,
    ) -> Outcome {
        if args.content.is_some() {
            return refused(ToolError::invalid("a plugin panel has no content"), named);
        }
        if args.hosts.is_some() {
            return refused(ToolError::invalid(HOSTS_RULE), named);
        }
        if args.records.is_some()
            || args.columns.is_some()
            || args.x_axis.is_some()
            || args.y_axis.is_some()
        {
            return refused(ToolError::invalid(RECORDS_FIELDS_RULE), named);
        }
        match args.lifetime.as_deref() {
            None | Some("persistent") => {}
            Some("scratch") => {
                return refused(
                    ToolError::invalid_field("lifetime", "a plugin panel is persistent"),
                    named,
                )
            }
            Some(_) => {
                return refused(
                    ToolError::invalid(r#"lifetime must be "persistent" or "scratch""#),
                    named,
                )
            }
        }
        let body = match plugin_body(args.plugin.as_deref(), args.params) {
            Ok(body) => body,
            Err(error) => return refused(error, named),
        };
        let request = PanelCreate {
            id: args.id,
            lifetime: Lifetime::Persistent,
            body: PanelBody::Plugin(body),
            title: args.title,
            idempotency_key: args.idempotency_key,
            created_by: Some(self.created_by()),
            placement: args.placement,
            content: String::new(),
        };
        self.create_and_wait(request, named, api, closed)
    }

    fn show(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        closed: &AtomicBool,
    ) -> Outcome {
        let args: ShowArgs = match parse_args(arguments) {
            Ok(args) => args,
            Err(error) => return refused(error, None),
        };
        let named = args.id.clone();
        let Some(content) = args.source else {
            return refused(ToolError::required("source"), named);
        };
        let request = PanelCreate {
            id: args.id,
            lifetime: Lifetime::Scratch,
            body: PanelBody::Static(Renderer::Mermaid),
            title: args.title,
            idempotency_key: args.idempotency_key,
            created_by: Some(self.created_by()),
            placement: args.placement,
            content,
        };
        self.create_and_wait(request, named, api, closed)
    }

    /// The panel of a project file: the one that shows it already, else a new one.
    fn show_file(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        closed: &AtomicBool,
    ) -> Outcome {
        let args: ShowFileArgs = match parse_args(arguments) {
            Ok(args) => args,
            Err(error) => return refused(error, None),
        };
        let Some(path) = args.path else {
            return refused(ToolError::required("path"), None);
        };
        let path = match followed_path(&self.space().0, &path) {
            Ok(path) => path,
            Err(why) => return refused(ToolError::invalid_field("path", why.to_string()), None),
        };
        let request = PanelCreate {
            id: None,
            lifetime: Lifetime::Persistent,
            body: PanelBody::File(path),
            title: args.title,
            idempotency_key: None,
            created_by: Some(self.created_by()),
            placement: args.placement,
            content: String::new(),
        };
        self.create_and_wait(request, None, api, closed)
    }

    /// The caller's terminal when the call is known to come from it. An OpenCode server's claim
    /// may be another agent's, unless the server runs for one agent alone.
    fn proven_terminal(&self) -> Option<TermId> {
        let own = matches!(
            self.caller.agent_program.as_deref(),
            None | Some(STANDALONE)
        );
        self.caller
            .terminal
            .clone()
            .filter(|_| own && self.caller.by == CallerMatch::Terminal)
    }

    /// The result JSON of `respond`, with its audit line written: it names the requests and
    /// the phase, never the text.
    fn respond(&self, arguments: Option<&RawValue>, api: &dyn PanelApi, era: Era) -> String {
        let parsed = respond_args(arguments, self.proven_terminal());
        let named = parsed.as_ref().ok().map(|(args, phase)| {
            (
                format!("{:?}", clip(&args.panel, PANEL_ID_MAX_BYTES)),
                format!("{:?}", args.requests).replace(' ', ""),
                phase.clone(),
            )
        });
        let responded = parsed.and_then(|(args, _)| {
            let panel = args.panel.clone();
            let done = api.respond(args).map_err(|error| respond_refusal(&error))?;
            Ok(Reply {
                text: to_json(&RespondedBody {
                    space: &self.space().0,
                    panel: &panel,
                    requests: done
                        .requests
                        .iter()
                        .map(|&(id, phase)| RespondedRequest { id, phase })
                        .collect(),
                }),
                is_error: false,
            })
        });
        let (end, reply) = match responded {
            Ok(reply) => (String::new(), reply),
            Err(error) => (format!(" error={}", error.code), error.reply()),
        };
        let (panel, requests, phase) =
            named.unwrap_or_else(|| ("null".into(), "null".into(), "null".into()));
        let slot = self
            .caller
            .slot
            .as_deref()
            .map_or_else(|| "null".to_owned(), |slot| format!("{slot:?}"));
        self.audit.record(&format!(
            "mcp respond space={:?} slot={slot} panel={panel} requests={requests} phase={phase}{end}",
            self.space().0
        ));
        reply.result(era)
    }

    /// The result JSON of `tracker_add`, `tracker_update` and `tracker_remove`, with its audit
    /// line written: it has the item's number and status, never its words.
    fn change_item(
        &self,
        tool: Tool,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        era: Era,
    ) -> String {
        let parsed = tracker_call(tool, arguments);
        let asked = match &parsed {
            Ok(TrackerCall::Add { fields, .. }) => (None, fields.status),
            Ok(TrackerCall::Update { id, fields }) => (Some(*id), fields.status),
            Ok(TrackerCall::Remove { id }) => (Some(*id), None),
            Err(_) => (None, None),
        };
        let changed = parsed.and_then(|call| {
            api.tracker(self.proven_terminal(), call)
                .map_err(|error| ToolError::api(&error))?
                .map_err(|refusal| tracker_refusal(&refusal))
        });
        let ((item, status), end, reply) = match changed {
            Ok(changed) => {
                let item = &changed.item;
                let unowned = item.owner.is_none()
                    && item.status != ItemStatus::Done
                    && !matches!(tool, Tool::TrackerRemove);
                let note = if unowned {
                    format!(r#","note":{}"#, quoted(NO_OWNER_NOTE))
                } else {
                    String::new()
                };
                let text = format!(
                    r#"{{"space":{},"item":{}{note}}}"#,
                    quoted(&self.space().0),
                    item_json(&changed, false)
                );
                let reply = Reply {
                    text,
                    is_error: false,
                };
                let named = (Some(changed.item.id), Some(changed.item.status));
                (named, String::new(), reply)
            }
            Err(error) => (asked, format!(" error={}", error.code), error.reply()),
        };
        let slot = self
            .caller
            .slot
            .as_deref()
            .map_or_else(|| "null".to_owned(), |slot| format!("{slot:?}"));
        self.audit.record(&format!(
            "mcp {} space={:?} slot={slot} item={} status={}{end}",
            tool.name(),
            self.space().0,
            to_json(&item),
            to_json(&status).trim_matches('"')
        ));
        reply.result(era)
    }

    /// The result JSON of `tracker_list`. Items past what one frame holds are left out from the
    /// end, and `truncated` says so. It writes no audit line.
    fn list_items(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        id: &str,
        era: Era,
    ) -> String {
        let listed = parse_args::<ListArgs>(arguments).and_then(|_| {
            api.tracker_list(self.proven_terminal())
                .map_err(|error| ToolError::api(&error))
        });
        let items: Vec<String> = match listed {
            Ok(items) => items.iter().map(|item| item_json(item, true)).collect(),
            Err(error) => return error.reply().result(era),
        };
        let count = items.len();
        let result_of = |kept: usize| {
            let text = format!(
                r#"{{"space":{},"items":[{}],"count":{count},"truncated":{}}}"#,
                quoted(&self.space().0),
                items[..kept].join(","),
                kept < count
            );
            Reply {
                text,
                is_error: false,
            }
            .result(era)
        };
        result_of(most_that_fit(count, |kept| {
            fits(Some(id), &result_of(kept))
        }))
    }

    fn created_by(&self) -> CreatedBy {
        CreatedBy::Agent {
            slot: self.caller.slot.clone(),
        }
    }

    fn create_and_wait(
        &self,
        request: PanelCreate,
        named: Option<String>,
        api: &dyn PanelApi,
        closed: &AtomicBool,
    ) -> Outcome {
        let unplaced_note = match (&request.placement, &request.body) {
            (Some(_), _) => Some(PLACEMENT_NOTE),
            (None, PanelBody::File(_)) => Some(FILE_UNPLACED_NOTE),
            (None, PanelBody::Static(_) | PanelBody::Plugin(_) | PanelBody::Web(_)) => None,
        };
        let creator = self.proven_terminal();
        let create = || api.create_by(request.clone(), creator.clone());
        match self.past_first_read(closed, create) {
            Some(Ok(view)) => {
                let deadline = Instant::now() + self.options.wait;
                if matches!(request.body, PanelBody::Web(_)) {
                    // Its first write is over by now, and gave way to files it found there.
                    let kept = api.status(&view.id);
                    if !kept.is_ok_and(|now| now.state != PanelState::Removed) {
                        let why = format!(
                            ".workspace/{PANELS_DIR}/{} already holds files, so no page was made; choose another id",
                            view.id
                        );
                        return refused(ToolError::new("id_taken", why), Some(view.id));
                    }
                }
                if !matches!(request.body, PanelBody::File(_)) {
                    return self.wait(view, unplaced_note, api, deadline, closed);
                }
                // A panel that was open shows what the last reported change left: the file is
                // read now, so that the answer is about what is on disk.
                match self.await_read(&view.id, api, deadline, closed) {
                    FileRead::Ended => match api.status(&view.id) {
                        Ok(view) => self.wait(view, unplaced_note, api, deadline, closed),
                        Err(error) => refused(ToolError::api(&error), Some(view.id)),
                    },
                    FileRead::Late => answered(&Shown::unread(view), false),
                    FileRead::ChannelClosed => interrupted(&Shown::of(view)),
                }
            }
            Some(Err(error)) => refused(ToolError::api(&error), named),
            None => {
                let entry = Entry {
                    panel: named,
                    end: End::Error(tool_error_code(&PanelApiError::LayoutLoading)),
                };
                (None, entry)
            }
        }
    }

    /// Waits until `deadline` for the panel's file to be read again.
    fn await_read(
        &self,
        id: &str,
        api: &dyn PanelApi,
        deadline: Instant,
        closed: &AtomicBool,
    ) -> FileRead {
        let ended = api.read_file(id);
        loop {
            if closed.load(Ordering::SeqCst) {
                return FileRead::ChannelClosed;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match ended.recv_timeout(self.options.poll.min(left)) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return FileRead::Ended,
                Err(RecvTimeoutError::Timeout) if left.is_zero() => return FileRead::Late,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// Calls again every poll while the space's layout is still being read, for
    /// [`LAYOUT_WAIT`]. A call refused that way made nothing, so it is safe to repeat. `None`
    /// when the channel closed.
    fn past_first_read<T>(
        &self,
        closed: &AtomicBool,
        mut call: impl FnMut() -> Result<T, PanelApiError>,
    ) -> Option<Result<T, PanelApiError>> {
        let deadline = Instant::now() + LAYOUT_WAIT;
        loop {
            let answer = call();
            let now = Instant::now();
            if !matches!(answer, Err(PanelApiError::LayoutLoading)) || now >= deadline {
                return Some(answer);
            }
            if closed.load(Ordering::SeqCst) {
                return None;
            }
            std::thread::sleep(self.options.poll.min(deadline - now));
            if closed.load(Ordering::SeqCst) {
                return None;
            }
        }
    }

    fn update(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        closed: &AtomicBool,
    ) -> Outcome {
        let args: UpdateArgs = match parse_args(arguments) {
            Ok(args) => args,
            Err(error) => return refused(error, None),
        };
        let Some(panel) = args.panel else {
            return refused(ToolError::required("panel"), None);
        };
        let update = PanelUpdate {
            content: args.content,
            title: args.title,
        };
        let hosts = match args.hosts.as_deref().map(page_hosts).transpose() {
            Ok(hosts) => hosts,
            Err(error) => return refused(error, Some(panel)),
        };
        let updated = match hosts {
            None => api.update(&panel, update),
            Some(hosts) => api.update_page(&panel, update, hosts),
        };
        match updated {
            Ok(view) => {
                let deadline = Instant::now() + self.options.wait;
                self.wait(view, None, api, deadline, closed)
            }
            Err(error) => refused(ToolError::api(&error), Some(panel)),
        }
    }

    /// Reads the panel again at once, then every poll, until its state isn't `validating` or the
    /// wait is over. The first read is what makes the answer true when the call gave way to an
    /// outside edit. The closed flag is checked only between panel calls. The answer carries
    /// `unplaced_note` when the panel isn't in a tile, and for a Markdown panel what is left of the
    /// wait goes to its Mermaid blocks.
    fn wait(
        &self,
        first: PanelView,
        unplaced_note: Option<&'static str>,
        api: &dyn PanelApi,
        deadline: Instant,
        closed: &AtomicBool,
    ) -> Outcome {
        let (id, revision) = (first.id.clone(), first.revision);
        let mut last = Shown::of(first);
        let answered = |mut seen: Shown, mut superseded| {
            let mut diagrams = None;
            if seen.view.file.body.renderer() == Some(Renderer::Markdown) {
                // The text and the revision it belongs to: the panel may have moved on since.
                if let Ok((view, text)) = api.content(&seen.view.id) {
                    superseded = view.revision != revision;
                    // An outside edit may have made it another kind of panel meanwhile.
                    let note = view.file.body.renderer() == Some(Renderer::Markdown);
                    seen = match shown(api, view) {
                        Ok(seen) => seen,
                        Err(error) => {
                            return refused(ToolError::api(&error), Some(seen.view.id.clone()))
                        }
                    };
                    if note {
                        match check_note(&text, api, deadline, self.options.poll, closed) {
                            Ok(found) => diagrams = found,
                            Err(ChannelClosed) => return interrupted(&seen),
                        }
                    }
                }
            }
            let note = unplaced_note.filter(|_| {
                let placed = || api.is_placed(&seen.view.id);
                seen.state() != PanelState::Removed
                    && matches!(self.past_first_read(closed, placed), Some(Ok(false)))
            });
            (
                Some(Reply::panel(&seen, superseded, note, diagrams.as_ref())),
                entry_of(&seen),
            )
        };
        loop {
            if closed.load(Ordering::SeqCst) {
                return interrupted(&last);
            }
            let seen = match api.status(&id).and_then(|view| shown(api, view)) {
                Ok(seen) => seen,
                Err(error) => return refused(ToolError::api(&error), Some(id)),
            };
            if seen.view.revision != revision {
                return answered(seen, true);
            }
            let now = Instant::now();
            if seen.state() != PanelState::Validating || now >= deadline {
                return answered(seen, false);
            }
            last = seen;
            if closed.load(Ordering::SeqCst) {
                return interrupted(&last);
            }
            std::thread::sleep(self.options.poll.min(deadline - now));
        }
    }

    fn remove(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        closed: &AtomicBool,
    ) -> Outcome {
        let args: RemoveArgs = match parse_args(arguments) {
            Ok(args) => args,
            Err(error) => return refused(error, None),
        };
        let Some(panel) = args.panel else {
            return refused(ToolError::required("panel"), None);
        };
        let removed = match api.remove(&panel) {
            Ok(view) => view,
            Err(error) => return refused(ToolError::api(&error), Some(panel)),
        };
        if removed.lifetime == Lifetime::Scratch {
            return answered(&Shown::of(removed), false);
        }
        if closed.load(Ordering::SeqCst) {
            return interrupted(&Shown::of(removed));
        }
        match api.status(&panel) {
            Err(error) => refused(ToolError::api(&error), Some(panel)),
            Ok(view) if view.state == PanelState::Removed => answered(&Shown::of(view), false),
            Ok(view) => {
                let mut error = ToolError::new("remove_conflict", REMOVE_CONFLICT);
                error.conflict = Some((view.id.clone(), view.revision, view.state));
                refused(error, Some(view.id))
            }
        }
    }

    fn status(&self, arguments: Option<&RawValue>, api: &dyn PanelApi) -> Reply {
        let args: StatusArgs = match parse_args(arguments) {
            Ok(args) => args,
            Err(error) => return error.reply(),
        };
        let Some(panel) = args.panel else {
            return ToolError::required("panel").reply();
        };
        let selector = match (args.connection, args.input) {
            (Some(_), Some(_)) => {
                return ToolError::invalid("connection and input are mutually exclusive").reply()
            }
            (Some(connection), None) => {
                StatusSelector::Connection(crate::core::ConnectionId(connection.get()))
            }
            (None, Some(input)) => match input.context() {
                Ok(input) => StatusSelector::Input(input),
                Err(error) => return error.reply(),
            },
            (None, None) => StatusSelector::Default,
        };
        match api.selected_status(&panel, args.revision, selector) {
            Err(SelectedStatusRefusal::Api(error)) => ToolError::api(&error).reply(),
            Err(SelectedStatusRefusal::UnknownRevision { asked, current }) => ToolError::new(
                "unknown_revision",
                format!(
                    "the panel {panel} has no revision {asked}; its current revision is {}",
                    current
                ),
            )
            .reply(),
            Ok(status) => {
                let seen = Shown {
                    scheduled: status.scheduled,
                    ..Shown::of(status.view)
                };
                Reply {
                    text: panel_json(
                        &seen,
                        status.superseded,
                        Some(&status.renders),
                        true,
                        None,
                        None,
                    ),
                    is_error: false,
                }
            }
        }
    }

    /// The result JSON of `list_panels`: the largest prefix of the panels, sorted by id, that
    /// fits one frame.
    fn list(&self, arguments: Option<&RawValue>, api: &dyn PanelApi, id: &str, era: Era) -> String {
        if let Err(error) = parse_args::<ListArgs>(arguments) {
            return error.reply().result(era);
        }
        let list = match api.list() {
            Ok(list) => list,
            Err(error) => return ToolError::api(&error).reply().result(era),
        };
        let dropped = match api.layout_dropped() {
            Ok(Some(notice)) => to_json(&notice),
            Ok(None) => "null".to_owned(),
            Err(error) => return ToolError::api(&error).reply().result(era),
        };
        let mut views: Vec<&PanelView> = list.panels.iter().collect();
        views.sort_by(|a, b| a.id.cmp(&b.id));
        let scheduled = if views.iter().any(|view| view.file.body.renderer().is_none()) {
            match api.plugin_panels() {
                Ok(scheduled) => scheduled,
                Err(error) => return ToolError::api(&error).reply().result(era),
            }
        } else {
            Vec::new()
        };
        let panels: Vec<String> = views
            .iter()
            .map(|view| {
                let seen = Shown {
                    scheduled: scheduled
                        .iter()
                        .find(|status| status.panel == view.id)
                        .cloned(),
                    ..Shown::of((*view).clone())
                };
                panel_json(&seen, false, None, false, None, None)
            })
            .collect();
        let skipped = to_json(&list.skipped);
        let error = list
            .error
            .as_deref()
            .map_or_else(|| "null".to_owned(), quoted);
        let count = panels.len();
        let result_of = |kept: usize| {
            let text = format!(
                r#"{{"space":{},"panels":[{}],"skipped":{skipped},"error":{error},"dropped":{dropped},"count":{count},"truncated":{}}}"#,
                quoted(&self.space().0),
                panels[..kept].join(","),
                kept < count
            );
            Reply {
                text,
                is_error: false,
            }
            .result(era)
        };
        result_of(most_that_fit(count, |kept| {
            fits(Some(id), &result_of(kept))
        }))
    }

    /// Writes the one audit line of an `emit_event` call: its topic cut to `TOPIC_MAX_BYTES`
    /// and quoted, then the seq it got or the code it was refused with. Never the payload.
    fn audit_emit(&self, topic: Option<&str>, end: Result<u64, &'static str>) {
        let slot = self
            .caller
            .slot
            .as_deref()
            .map_or_else(|| "null".to_owned(), |slot| format!("{slot:?}"));
        let topic = topic.map_or_else(
            || "null".to_owned(),
            |topic| format!("{:?}", clip(topic, TOPIC_MAX_BYTES)),
        );
        let end = match end {
            Ok(seq) => format!("seq={seq}"),
            Err(code) => format!("error={code}"),
        };
        self.audit.record(&format!(
            "mcp emit_event space={:?} slot={slot} topic={topic} {end}",
            self.space().0
        ));
    }

    /// The result JSON of `emit_event`, with its audit line written.
    fn emit_event(&self, arguments: Option<&RawValue>, api: &dyn PanelApi, era: Era) -> String {
        let text = arguments.map_or("{}", |raw| raw.get());
        let parsed: Result<EmitArgs<'_>, ToolError> = if text.trim_start().starts_with('{') {
            serde_json::from_str(text).map_err(|_| ToolError::invalid(EMIT_ARGUMENTS))
        } else {
            Err(ToolError::invalid("arguments must be an object"))
        };
        let args = match parsed {
            Ok(args) => args,
            Err(error) => return self.emit_refused(None, error, era),
        };
        let topic = args.topic.as_deref();
        let Some(named) = topic else {
            return self.emit_refused(None, ToolError::required("topic"), era);
        };
        let Some(raw) = args.payload else {
            return self.emit_refused(topic, ToolError::required("payload"), era);
        };
        let payload = raw.get();
        if let Err(refusal) = check_mcp_emit(named, payload, &self.events) {
            return self.emit_refused(topic, emit_refusal(refusal, &self.events), era);
        }
        let source = CallSource {
            terminal: self.caller.terminal.clone(),
            session: self.stamp.clone(),
        };
        match api.emit(named, payload, &source) {
            Ok(Ok(cursor)) => {
                self.audit_emit(topic, Ok(cursor.seq));
                Reply {
                    text: format!(
                        r#"{{"space":{},"cursor":{{"epoch":{},"seq":{}}}}}"#,
                        quoted(&self.space().0),
                        cursor.epoch,
                        cursor.seq
                    ),
                    is_error: false,
                }
                .result(era)
            }
            Ok(Err(refusal)) => self.emit_refused(topic, emit_refusal(refusal, &self.events), era),
            Err(error) => self.emit_refused(topic, ToolError::api(&error), era),
        }
    }

    fn emit_refused(&self, topic: Option<&str>, error: ToolError, era: Era) -> String {
        self.audit_emit(topic, Err(error.code));
        error.reply().result(era)
    }

    /// Writes the one audit line of a `subscribe_events` call: the caller's terminal, then its
    /// accepted patterns, each quoted and uncut (an accepted pattern is at most 128 bytes), or
    /// `null` when the arguments or a pattern were refused; then the code of a refusal.
    fn audit_subscribe(&self, patterns: Option<&[String]>, error: Option<&'static str>) {
        let topics = patterns.map_or_else(
            || "null".to_owned(),
            |patterns| {
                let quoted: Vec<String> = patterns.iter().map(|p| format!("{p:?}")).collect();
                format!("[{}]", quoted.join(","))
            },
        );
        let end = error.map_or_else(String::new, |code| format!(" error={code}"));
        self.audit.record(&format!(
            "mcp subscribe_events space={:?} terminal={} topics={topics}{}{end}",
            self.space().0,
            self.audit_terminal(),
            self.audit_agent()
        ));
    }

    fn audit_terminal(&self) -> String {
        self.caller
            .terminal
            .as_ref()
            .map_or_else(|| "null".to_owned(), |terminal| format!("{:?}", terminal.0))
    }

    /// The result JSON of `subscribe_events`, with its audit line written.
    fn subscribe_events(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        era: Era,
    ) -> String {
        let text = arguments.map_or("{}", |raw| raw.get());
        let parsed: Result<SubscribeArgs, ToolError> = if text.trim_start().starts_with('{') {
            serde_json::from_str(text).map_err(|_| ToolError::invalid(SUBSCRIBE_ARGUMENTS))
        } else {
            Err(ToolError::invalid("arguments must be an object"))
        };
        let args = match parsed {
            Ok(args) => args,
            Err(error) => return self.subscribe_refused(None, error, era),
        };
        let Some(patterns) = args.topics else {
            return self.subscribe_refused(None, ToolError::required("topics"), era);
        };
        if let Err(refusal) = check_patterns(&patterns) {
            return self.subscribe_refused(None, pattern_refusal(refusal), era);
        }
        let source = match self.subscriber() {
            Ok(source) => source,
            Err(error) => return self.subscribe_refused(Some(&patterns), error, era),
        };
        match api.subscribe(&source, &patterns) {
            Ok(Ok(subscribed)) => {
                self.audit_subscribe(Some(&patterns), None);
                let topics: Vec<String> = subscribed.topics.iter().map(|t| quoted(t)).collect();
                Reply {
                    text: format!(
                        r#"{{"space":{},"terminal":{},"topics":[{}],"cursor":{{"epoch":{},"seq":{}}},"delivery":{},"note":{}}}"#,
                        quoted(&subscribed.space.0),
                        quoted_or_null(subscribed.terminal.as_ref().map(|terminal| terminal.0.as_str())),
                        topics.join(","),
                        subscribed.cursor.epoch,
                        subscribed.cursor.seq,
                        quoted(delivery_word(subscribed.delivery)),
                        quoted(subscribe_note(subscribed.note))
                    ),
                    is_error: false,
                }
                .result(era)
            }
            Ok(Err(refusal)) => {
                self.subscribe_refused(Some(&patterns), subscribe_refusal(refusal), era)
            }
            Err(error) => self.subscribe_refused(Some(&patterns), ToolError::api(&error), era),
        }
    }

    /// Who a `subscribe_events` call subscribes. A call OpenCode stamped is its session, which
    /// only the shared service can be posted to. An unstamped one from an OpenCode server is
    /// nobody's. Any other is its own terminal, with the inbox its environment names.
    fn subscriber(&self) -> Result<CallSource, ToolError> {
        if let Some(session) = &self.stamp {
            return match self.caller.agent_program.as_deref() {
                Some(SHARED_SERVICE) => Ok(CallSource {
                    terminal: None,
                    session: Some(session.clone()),
                }),
                Some(STANDALONE) => Err(ToolError::not_supported(
                    "Combine can't deliver events to opencode --standalone. Run opencode without it.",
                )),
                _ => Err(ToolError::new(
                    "inbox_unavailable",
                    "Combine couldn't confirm that this agent runs in OpenCode's shared service, so it can't deliver events to it. Restart this MCP server and try again.",
                )),
            };
        }
        if self.codex {
            return Err(ToolError::not_supported(events_refusal(Some("codex"))));
        }
        // Whatever terminal an OpenCode server claims may be another agent's.
        let claim = self
            .caller
            .terminal
            .as_ref()
            .filter(|_| self.caller.agent_program.is_none());
        match (claim, self.caller.by) {
            (Some(terminal), CallerMatch::Terminal) => Ok(CallSource {
                terminal: Some(terminal.clone()),
                session: self
                    .caller
                    .agent_socket
                    .clone()
                    .map(|socket| AgentSession::ClaudeCode { socket }),
            }),
            _ => {
                let mut why = unknown_session_refusal();
                if self.caller.agent_program.is_none() {
                    why.push_str(" If you run in a terminal of Combine, restart or reconnect this MCP server and subscribe again.");
                }
                Err(ToolError::new("caller_not_terminal", why))
            }
        }
    }

    /// The `agent=` field of the audit line of a call an agent's harness stamped.
    fn audit_agent(&self) -> &'static str {
        match (&self.stamp, self.codex) {
            (Some(_), _) => " agent=opencode",
            (None, true) => " agent=codex",
            (None, false) => "",
        }
    }

    fn subscribe_refused(&self, patterns: Option<&[String]>, error: ToolError, era: Era) -> String {
        self.audit_subscribe(patterns, Some(error.code));
        error.reply().result(era)
    }

    /// The result JSON of `unsubscribe_events`, with its audit line written.
    fn unsubscribe_events(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        era: Era,
    ) -> String {
        let text = arguments.map_or("{}", |raw| raw.get());
        let parsed: Result<UnsubscribeArgs, ToolError> = if text.trim_start().starts_with('{') {
            serde_json::from_str(text).map_err(|_| ToolError::invalid(UNSUBSCRIBE_ARGUMENTS))
        } else {
            Err(ToolError::invalid("arguments must be an object"))
        };
        let ended = parsed.and_then(|UnsubscribeArgs {}| {
            // A stamped call ends its own session's, never the terminal's its channel claims,
            // and an OpenCode server's unstamped call ends nothing.
            let own_terminal = self.stamp.is_none() && self.caller.agent_program.is_none();
            let source = CallSource {
                terminal: self.caller.terminal.clone().filter(|_| own_terminal),
                session: self.stamp.clone(),
            };
            if source == CallSource::default() {
                return Ok(false);
            }
            api.unsubscribe(&source)
                .map_err(|error| ToolError::api(&error))
        });
        let (end, reply) = match ended {
            Ok(ended) => (
                format!("ended={ended}"),
                Reply {
                    text: format!(r#"{{"ended":{ended}}}"#),
                    is_error: false,
                }
                .result(era),
            ),
            Err(error) => (format!("error={}", error.code), error.reply().result(era)),
        };
        self.audit.record(&format!(
            "mcp unsubscribe_events space={:?} terminal={}{} {end}",
            self.space().0,
            self.audit_terminal(),
            self.audit_agent()
        ));
        reply
    }

    /// The result JSON of `refresh_panel`: a request to run a plugin panel's loader now, answered
    /// at once with the panel's revision and the run's generation.
    fn refresh_panel(&self, arguments: Option<&RawValue>, api: &dyn PanelApi) -> Outcome {
        let args: RefreshArgs = match parse_args(arguments) {
            Ok(args) => args,
            Err(_) => return refused(ToolError::invalid(REFRESH_ARGUMENTS), None),
        };
        let Some(panel) = args.panel else {
            return refused(ToolError::required("panel"), None);
        };
        let input = match args.input.map(FollowedInputArgs::context).transpose() {
            Ok(input) => input,
            Err(error) => return refused(error, Some(panel)),
        };
        match api.refresh_selected(&panel, input) {
            Ok(refreshed) => {
                let text = to_json(&RefreshedJson {
                    panel: &refreshed.panel,
                    revision: refreshed.revision,
                    generation: refreshed.generation,
                });
                let entry = Entry {
                    panel: Some(refreshed.panel),
                    end: End::Refreshed {
                        generation: refreshed.generation,
                    },
                };
                (
                    Some(Reply {
                        text,
                        is_error: false,
                    }),
                    entry,
                )
            }
            Err(refusal) => {
                let error = match refusal {
                    SelectionRefreshRefusal::Evaluation(refusal) => {
                        refresh_error(refusal, &panel, api)
                    }
                    SelectionRefreshRefusal::Input(SelectionReadRefusal::NotReady) => {
                        ToolError::api(&PanelApiError::SelectionLoading)
                    }
                    SelectionRefreshRefusal::Input(_) => {
                        ToolError::invalid_field("input", "invalid followed input for this panel")
                    }
                    SelectionRefreshRefusal::Busy => {
                        ToolError::new("busy", "an explicit refresh is already in flight")
                    }
                    SelectionRefreshRefusal::Exhausted => {
                        ToolError::new("internal", "the scheduler cannot admit a run")
                    }
                };
                refused(error, Some(panel))
            }
        }
    }

    /// The result JSON of `run_loader`, with its audit line written.
    fn run_loader(&self, arguments: Option<&RawValue>, api: &dyn PanelApi, era: Era) -> String {
        let mut record_type = None;
        let (reply, end) = match self.run_loader_call(arguments, api, &mut record_type, era) {
            Ok(done) => done,
            Err(error) => {
                let end = LoaderEnd::Refused(error.code);
                (error.reply(), end)
            }
        };
        self.audit_run_loader(record_type, &end);
        reply.result(era)
    }

    /// Checks the arguments in order, runs the loader and shapes the reply. `record_type` is set
    /// once the declaration passes.
    fn run_loader_call(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        record_type: &mut Option<&'static str>,
        era: Era,
    ) -> Result<(Reply, LoaderEnd), ToolError> {
        let args: RunLoaderArgs<'_> = {
            let text = arguments.map_or("{}", |raw| raw.get());
            if !text.trim_start().starts_with('{') {
                return Err(ToolError::invalid("arguments must be an object"));
            }
            serde_json::from_str(text).map_err(|_| ToolError::invalid(RUN_LOADER_ARGUMENTS))?
        };
        let source = args.source.ok_or_else(|| ToolError::required("source"))?;
        let named = args
            .record_type
            .ok_or_else(|| ToolError::required("type"))?;
        if source.len() > LOADER_SOURCE_MAX_BYTES {
            return Err(ToolError::invalid(format!(
                "source is {} bytes; the limit is {LOADER_SOURCE_MAX_BYTES}",
                source.len()
            )));
        }
        let params = args.params.map_or("{}", |raw| raw.get());
        if params.len() > LOADER_PARAMS_MAX_BYTES {
            return Err(ToolError::invalid(format!(
                "params is {} bytes of JSON text; the limit is {LOADER_PARAMS_MAX_BYTES}",
                params.len()
            )));
        }
        if !params.starts_with('{') {
            return Err(ToolError::invalid("params must be a JSON object"));
        }
        let lines = match args.lines {
            None => None,
            Some(None) => {
                return Err(ToolError::invalid(
                    "lines must be an array of 1 to 100 strings; omit it to run load",
                ))
            }
            Some(Some(lines)) => {
                check_sample_lines(&lines, &named)?;
                Some(lines)
            }
        };
        let time_limit_secs = args
            .time_limit_secs
            .unwrap_or(Some(TIME_LIMIT_DEFAULT_SECS))
            .filter(|secs| (TIME_LIMIT_DEFAULT_SECS..=TIME_LIMIT_MAX_SECS).contains(secs))
            .ok_or_else(|| {
                ToolError::invalid(format!(
                    "time_limit_secs must be from {TIME_LIMIT_DEFAULT_SECS} to {TIME_LIMIT_MAX_SECS}"
                ))
            })?;
        if lines.is_some() && args.time_limit_secs.is_some() {
            return Err(ToolError::invalid(
                "time_limit_secs can't go with lines: onLines has a limit of its own",
            ));
        }
        let columns = args.columns.as_ref().map(|columns| {
            columns
                .iter()
                .map(|column| ColumnSpec {
                    id: &column.id,
                    label: &column.label,
                    column_type: &column.column_type,
                    highlight: column.highlight,
                })
                .collect()
        });
        let descriptor = Descriptor::check(&DescriptorSpec {
            record_type: &named,
            paging: args
                .paging
                .as_ref()
                .map(|paging| (paging.mode.as_str(), paging.key.as_str())),
            columns,
            x_axis: args.x_axis.as_deref(),
            y_axis: args.y_axis.map(|range| (range.min, range.max)),
            plugin: args.plugin.as_deref(),
        })
        .map_err(|refusal| ToolError::invalid(refusal.message()))?;
        *record_type = Some(descriptor.record_type.name());
        let registry = RecordTypeRegistry::shipped().map_err(|error| {
            ToolError::new(
                "loader_unavailable",
                format!("the record types failed to load: {error}"),
            )
        })?;
        let mode = stream_mode_of(&descriptor);
        if lines.is_some() && mode == StreamMode::Off {
            return Err(ToolError::invalid(
                "lines can't go with paging: a paged table doesn't stream",
            ));
        }
        let request = LoaderRequest {
            checkout: None,
            page: descriptor.paging.as_ref().map(|_| PageContext::default()),
            source,
            params: params.to_owned(),
            selection: None,
            allowed_cli: None,
            mcp_access: McpAccess::Denied,
            events: LoaderEvents::default(),
            stream_mode: crate::ports::StreamMode::Off,
            time_limit_secs,
            record_schema: Some(descriptor.record_type.record_schema()),
        };
        let (run, report) = match &lines {
            Some(lines) => {
                let run = api
                    .run_lines(request, lines, mode)
                    .map_err(|error| loader_engine_error(&error))?;
                let report = match mode {
                    StreamMode::Log | StreamMode::Off => {
                        finish_lines_run(registry, &descriptor, &run)
                    }
                    StreamMode::Points | StreamMode::Replace => {
                        finish_update_run(registry, &descriptor, &run)
                    }
                };
                (run, report)
            }
            None => {
                let run = api
                    .run_loader(request)
                    .map_err(|error| loader_engine_error(&error))?;
                let report = finish_run(registry, &descriptor, &run);
                (run, report)
            }
        };
        Ok(loader_reply(
            &report,
            &run,
            descriptor.record_type.name(),
            era,
        ))
    }

    /// Writes the one audit line of a `run_loader` call: its record type once it named a shipped
    /// one, then the outcome and counts or the code. Never the source, params or result text.
    fn audit_run_loader(&self, record_type: Option<&str>, end: &LoaderEnd) {
        let slot = self
            .caller
            .slot
            .as_deref()
            .map_or_else(|| "null".to_owned(), |slot| format!("{slot:?}"));
        let record_type = record_type.map_or_else(|| "null".to_owned(), |name| format!("{name:?}"));
        let end = match end {
            LoaderEnd::Ran {
                partial,
                records,
                errors,
            } => format!(
                "outcome={} records={records} errors={errors}",
                if *partial { "partial" } else { "ok" }
            ),
            LoaderEnd::Failed(code) => format!("outcome=failed error={code}"),
            LoaderEnd::Refused(code) => format!("error={code}"),
        };
        self.audit.record(&format!(
            "mcp run_loader space={:?} slot={slot} type={record_type} {end}",
            self.space().0
        ));
    }

    /// Writes the one audit line of a `list_sources` call: how many sources the reply holds, or
    /// the code the call was refused with. Never a label, a program or any other source text.
    fn audit_list_sources(&self, end: Result<usize, &'static str>) {
        let slot = self
            .caller
            .slot
            .as_deref()
            .map_or_else(|| "null".to_owned(), |slot| format!("{slot:?}"));
        let end = match end {
            Ok(sources) => format!("sources={sources}"),
            Err(code) => format!("error={code}"),
        };
        self.audit.record(&format!(
            "mcp list_sources space={:?} slot={slot} {end}",
            self.space().0
        ));
    }

    /// The result JSON of `list_sources`: the settings state and the largest prefix of the sources
    /// whose encoded result stays under the cap and fits one frame. Env names, never values.
    fn list_sources(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        id: &str,
        era: Era,
    ) -> String {
        if let Err(error) = parse_args::<ListArgs>(arguments) {
            self.audit_list_sources(Err(error.code));
            return error.reply().result(era);
        }
        let catalog = api.list_sources();
        let sources: Vec<_> = catalog
            .sources
            .iter()
            .map(|entry| SourceJson::Cli(CliSourceJson::of(entry)))
            .chain(catalog.mcp_sources.iter().map(|entry| {
                SourceJson::Mcp(McpSourceJson {
                    label: &entry.label,
                    kind: "mcp",
                    state: entry.state.as_str(),
                    transport: entry.transport,
                    tools: &entry.tools,
                })
            }))
            .collect();
        let settings = SettingsJson::of(&catalog);
        let result_of = |kept: usize| {
            Reply {
                text: to_json(&SourcesReply {
                    settings: &settings,
                    sources: &sources[..kept],
                    truncated: kept < sources.len(),
                }),
                is_error: false,
            }
            .result(era)
        };
        let ok = |result: &str| result.len() < LIST_SOURCES_MAX && fits(Some(id), result);
        let count = sources.len();
        let full = result_of(count);
        let (kept, result) = if ok(&full) {
            (count, full)
        } else {
            let (mut fitting, mut over) = (0, count);
            while over - fitting > 1 {
                let middle = fitting + (over - fitting) / 2;
                if ok(&result_of(middle)) {
                    fitting = middle;
                } else {
                    over = middle;
                }
            }
            (fitting, result_of(fitting))
        };
        self.audit_list_sources(Ok(kept));
        result
    }

    /// The result JSON of `list_kinds`: the built-in kinds and the largest prefix of the plugin
    /// kinds whose encoded result stays under the cap and fits one frame. It writes no audit line.
    fn list_kinds(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        id: &str,
        era: Era,
    ) -> String {
        if let Err(error) = parse_args::<ListArgs>(arguments) {
            return error.reply().result(era);
        }
        let listed = match api.list_kinds() {
            Ok(listed) => listed,
            Err(error) => return kinds_refusal(&error).reply().result(era),
        };
        let entries: Vec<String> = listed.iter().map(kind_entry_json).collect();
        let built_ins = listed
            .iter()
            .take_while(|entry| entry.availability.is_none())
            .count();
        let count = entries.len();
        let result_of = |kept: usize| {
            Reply {
                text: format!(
                    r#"{{"space":{},"kinds":[{}],"truncated":{}}}"#,
                    quoted(&self.space().0),
                    entries[..kept].join(","),
                    kept < count
                ),
                is_error: false,
            }
            .result(era)
        };
        let ok = |result: &str| result.len() < LIST_KINDS_MAX && fits(Some(id), result);
        let full = result_of(count);
        if ok(&full) {
            return full;
        }
        let (mut fitting, mut over) = (built_ins.min(count), count);
        while over - fitting > 1 {
            let middle = fitting + (over - fitting) / 2;
            if ok(&result_of(middle)) {
                fitting = middle;
            } else {
                over = middle;
            }
        }
        result_of(fitting)
    }

    /// The result JSON of `list_tiles`: the space's layout tabs and the largest prefix of their
    /// tiles whose encoded result stays under the cap and fits one frame. `None` when the channel
    /// closed. It writes no audit line.
    fn list_tiles(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        closed: &AtomicBool,
        id: &str,
        era: Era,
    ) -> Option<String> {
        if let Err(error) = parse_args::<ListArgs>(arguments) {
            return Some(error.reply().result(era));
        }
        let listed = self
            .past_first_read(closed, || api.layout())?
            .and_then(|layout| Ok((layout, api.list()?.panels)));
        let (layout, panels) = match listed {
            Ok(listed) => listed,
            Err(error) => return Some(ToolError::api(&error).reply().result(era)),
        };
        let tabs: Vec<Vec<String>> = layout
            .tabs
            .iter()
            .map(|tab| tile_entries(tab, &panels))
            .collect();
        let count = tabs.iter().map(Vec::len).sum();
        let result_of = |kept: usize| {
            let mut left = kept;
            let listed: Vec<String> = layout
                .tabs
                .iter()
                .zip(&tabs)
                .enumerate()
                .map(|(index, (tab, tiles))| {
                    let take = left.min(tiles.len());
                    left -= take;
                    format!(
                        r#"{{"tab":{},"position":{},"name":{},"tiles":[{}]}}"#,
                        quoted(tab.id.as_str()),
                        index + 1,
                        quoted_or_null(tab.name.as_deref()),
                        tiles[..take].join(",")
                    )
                })
                .collect();
            Reply {
                text: format!(
                    r#"{{"space":{},"tabs":[{}],"truncated":{},"note":{}}}"#,
                    quoted(&self.space().0),
                    listed.join(","),
                    kept < count,
                    quoted(TILES_NOTE)
                ),
                is_error: false,
            }
            .result(era)
        };
        let ok = |result: &str| result.len() < LIST_TILES_MAX && fits(Some(id), result);
        let full = result_of(count);
        if ok(&full) {
            return Some(full);
        }
        let (mut fitting, mut over) = (0, count);
        while over - fitting > 1 {
            let middle = fitting + (over - fitting) / 2;
            if ok(&result_of(middle)) {
                fitting = middle;
            } else {
                over = middle;
            }
        }
        Some(result_of(fitting))
    }

    /// The result JSON of `get_kind`: the kind's definition as canonical JSON, with its
    /// selection and hashes. A kind file is at most 64 KiB, so the result always fits one frame.
    /// It writes no audit line.
    fn get_kind(&self, arguments: Option<&RawValue>, api: &dyn PanelApi, era: Era) -> String {
        let args: GetKindArgs = match parse_args(arguments) {
            Ok(args) => args,
            Err(error) => return error.reply().result(era),
        };
        let Some(text) = args.kind else {
            return ToolError::required("kind").reply().result(era);
        };
        let Some(reference) = KindRef::parse(&text) else {
            return ToolError::invalid_field("kind", KIND_REFERENCE_RULE)
                .reply()
                .result(era);
        };
        let kind = match api.space_kind(&reference) {
            Ok(Ok(kind)) => kind,
            Ok(Err(reason)) => {
                return ToolError::new(
                    "unknown_kind",
                    format!("{reference} isn't a kind this space can fill: {reason}"),
                )
                .reply()
                .result(era)
            }
            Err(error) => return kinds_refusal(&error).reply().result(era),
        };
        let selection = kind.selection().map_or_else(
            || "null".to_owned(),
            |selection| {
                format!(
                    r#"{{"sets":{},"value":{},"schema":{},"reads":{}}}"#,
                    quoted_or_null(selection.sets()),
                    quoted_or_null(selection.value()),
                    selection
                        .schema()
                        .map_or_else(|| "null".to_owned(), |schema| canonical_json(schema.json())),
                    quoted_or_null(selection.reads())
                )
            },
        );
        let paging = kind
            .paging_json()
            .map_or_else(|| "null".to_owned(), canonical_json);
        Reply {
            text: format!(
                r#"{{"kind":{},"plugin":{},"major":{},"record_type":{},"kind_hash":{},"contract_hash":{},"selection":{},"paging":{},"definition":{}}}"#,
                quoted(&reference.to_string()),
                quoted(&reference.plugin),
                reference.major,
                quoted(&kind.record_type_name()),
                quoted(kind.kind_hash()),
                quoted(kind.contract_hash()),
                selection,
                paging,
                canonical_json(kind.definition())
            ),
            is_error: false,
        }
        .result(era)
    }

    /// The built-ins and the largest prefix of plugin and listened `agent/` topics whose
    /// encoded result stays under the cap and fits one frame.
    fn list_event_topics(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        id: &str,
        era: Era,
    ) -> JsonRpcMessage {
        let args: ListTopicsArgs = match parse_args(arguments) {
            Ok(args) => args,
            Err(error) => return result_reply(Some(id), &error.reply().result(era)),
        };
        let list = match api.list_topics() {
            Ok(list) => list,
            Err(error) => {
                return result_reply(Some(id), &ToolError::api(&error).reply().result(era))
            }
        };
        let typescript = args.typescript == Some(true);
        let count = list.topics.len();
        let minimum = BUILT_IN_TOPICS.len().min(count);
        let cap = self.events.list_topics_max;
        let mut raw_bytes = 0;
        let entries: Vec<_> = list
            .topics
            .iter()
            .map(topic_json)
            .take_while(|row| {
                raw_bytes += row.len();
                raw_bytes < cap
            })
            .collect();
        let overflow = || {
            error_reply(
                Some(id),
                INTERNAL_ERROR,
                "Internal error: built-in event topics cannot fit in the result",
            )
        };
        if entries.len() < minimum {
            return overflow();
        }
        let result_of = |kept: usize| {
            let mut text = format!(
                r#"{{"space":{},"topics":[{}],"truncated":{}"#,
                quoted(&list.space.0),
                entries[..kept].join(","),
                kept < count
            );
            if typescript {
                text.push_str(&format!(
                    r#","types":{}"#,
                    quoted(&topics_dts_typed(&list.topics[..kept], &list.payload_types))
                ));
            }
            text.push('}');
            Reply {
                text,
                is_error: false,
            }
            .result(era)
        };
        let ok = |result: &str| result.len() < cap && fits(Some(id), result);
        // The raw rows are a lower bound. Search their best prefix using the actual era wrapper
        // and the generated types, which can both add considerable escaping overhead.
        let largest = result_of(entries.len());
        if ok(&largest) {
            return result_reply(Some(id), &largest);
        }
        let (mut fitting, mut over) = (minimum, entries.len());
        let mut best = result_of(fitting);
        if !ok(&best) {
            return overflow();
        }
        while over - fitting > 1 {
            let middle = fitting + (over - fitting) / 2;
            let result = result_of(middle);
            if ok(&result) {
                fitting = middle;
                best = result;
            } else {
                over = middle;
            }
        }
        result_reply(Some(id), &best)
    }
}

const EMIT_ARGUMENTS: &str = "emit_event takes {topic, payload}: topic a string and payload a JSON object, and no other field";

/// The tool error of a refused event. The text is fixed and holds numbers only: never the topic
/// or any payload byte, except a refusal by a panel's trigger, which names the panel, the topic
/// and the pointer to the failing node, whose key can come from the payload.
fn emit_refusal(refusal: EmitRefusal, events: &EventLimits) -> ToolError {
    match refusal {
        EmitRefusal::Rejected(rejection) => ToolError::new("invalid_payload", rejection.message()),
        EmitRefusal::TooLarge { bytes, max } => ToolError::new(
            "payload_too_large",
            format!("the payload is {bytes} bytes of JSON text; the limit is {max}"),
        ),
        EmitRefusal::NotJson => ToolError::new("invalid_payload", "the payload isn't valid JSON"),
        EmitRefusal::NotAnObject => {
            ToolError::new("invalid_payload", "the payload must be a JSON object")
        }
        EmitRefusal::InvalidPluginPayload => ToolError::new("invalid_payload", "invalid event payload"),
        EmitRefusal::PluginEmitterForbidden => ToolError::new(
            "forbidden_topic", "the plugin's declaration doesn't allow agents to emit this topic",
        ),
        EmitRefusal::SpaceLoading => ToolError::new(
            "space_loading", "the space's plugin lockfile is still being read; try again",
        ),
        EmitRefusal::Topic(TopicRefusal::Invalid) => ToolError::invalid(
            "a topic is agent/<name>, where <name> is 1 to 64 bytes of a-z, 0-9, _, . and -",
        ),
        EmitRefusal::InvalidPluginTopic => ToolError::invalid(
            "a plugin topic is plugin/<plugin>/<name>, with a valid plugin name and 1 to 64 bytes of a-z, 0-9, _, . and - for <name>",
        ),
        EmitRefusal::Topic(TopicRefusal::Forbidden) => ToolError::new(
            "forbidden_topic",
            "agent, terminal, panel, layout and space topics are built in: only the daemon emits them",
        ),
        EmitRefusal::Topic(TopicRefusal::Unknown) => ToolError::new(
            "unknown_topic",
            "an agent emits agent/<name> or declared plugin/<plugin>/<name> topics",
        ),
        EmitRefusal::ChannelRateLimited => ToolError::new(
            "rate_limited",
            format!(
                "more than {} emit_event calls a second (burst {}) on this connection; try again later",
                events.emit_per_sec, events.emit_burst
            ),
        ),
        EmitRefusal::RateLimited => ToolError::new(
            "rate_limited",
            format!(
                "the space's events went past {} a second (burst {}); try again later",
                events.appends_per_sec, events.append_burst
            ),
        ),
    }
}

/// The tool error of a refused pattern list. The text is fixed: never a pattern.
fn pattern_refusal(refusal: PatternRefusal) -> ToolError {
    ToolError::invalid(match refusal {
        PatternRefusal::Count => "topics holds 1 to 16 patterns",
        PatternRefusal::Length => "each pattern is 1 to 128 bytes",
        PatternRefusal::Grammar => "a pattern is an exact topic, or a prefix ending in .* or /*, of a-z, 0-9, _, ., - and /, starting with a letter or digit",
    })
}

/// The tool error of a refused subscription. The text never quotes a pattern or an app.
fn subscribe_refusal(refusal: SubscribeRefusal) -> ToolError {
    match refusal {
        SubscribeRefusal::Invalid(refusal) => pattern_refusal(refusal),
        SubscribeRefusal::Unsupported => ToolError::not_supported(
            "this daemon's terminal backend can't deliver events: it reports no agent status or can't send prompts",
        ),
        SubscribeRefusal::NoAgentStatus => ToolError::new(
            "no_agent_status",
            "this terminal reports no agent status, so Combine can't tell when it is blocked; subscribe again once it reports status",
        ),
        SubscribeRefusal::UnverifiedApp(why) => ToolError::not_supported(why),
        SubscribeRefusal::EventStreamOpen => ToolError::new(
            "delivery_mode_active",
            "this agent receives events through an events/stream push; an agent gets events through subscribe_events or by push, not both: cancel the stream (notifications/cancelled) first, then subscribe",
        ),
        SubscribeRefusal::OtherSession => ToolError::new(
            "caller_not_terminal",
            "This Claude Code session isn't the one in its terminal, so Combine can't deliver events to it.",
        ),
        SubscribeRefusal::UnknownSession => {
            ToolError::new("caller_not_terminal", unknown_session_refusal())
        }
        SubscribeRefusal::Subagent => ToolError::not_supported(
            "A subagent's session can't subscribe; the main agent can.",
        ),
        SubscribeRefusal::Unconfirmed(name) => ToolError::new(
            "inbox_unavailable",
            format!("Combine couldn't confirm this session with {name}, so it can't deliver events to it. Try again."),
        ),
    }
}

/// `delivery` in the reply of `subscribe_events`.
fn delivery_word(delivery: SubscriptionDelivery) -> &'static str {
    match delivery {
        SubscriptionDelivery::Inbox => "inbox",
        SubscriptionDelivery::Prompt | SubscriptionDelivery::Stream => "prompt",
    }
}

/// `note` in the reply of `subscribe_events`: how events reach the agent.
fn subscribe_note(note: SubscribeNote) -> &'static str {
    match note {
        SubscribeNote::Inbox => "Events are written to this session's inbox. Combine can't confirm that a delivery was read.",
        SubscribeNote::Queued => "Events are queued in this session's inbox.",
        SubscribeNote::Bypass => "This session bypasses permission prompts, so its inbox would hold the events. They are typed into the terminal instead.",
        SubscribeNote::Unproven => "This session's inbox couldn't be confirmed, so events are typed into the terminal instead.",
        SubscribeNote::Typed => "Events are typed into this terminal as prompts.",
    }
}

/// The tool error of a kind call the server loop couldn't answer.
fn kinds_refusal(error: &PanelApiError) -> ToolError {
    match error {
        PanelApiError::SpaceLoading => ToolError::new("space_loading", KINDS_LOADING),
        other => ToolError::api(other),
    }
}

/// One entry of `list_kinds`: the metamodel's accessors only.
fn kind_entry_json(entry: &ListedKind) -> String {
    let kind = &entry.kind;
    let selection = kind.selection();
    let availability = match entry.availability {
        None => "built_in",
        Some(ListedAvailability::Available) => "available",
        Some(ListedAvailability::LockfileMismatch) => "lockfile_mismatch",
        Some(ListedAvailability::LockfileUnusable) => "lockfile_unusable",
        Some(ListedAvailability::PluginUnavailable) => "plugin_unavailable",
    };
    format!(
        r#"{{"kind":{},"plugin":{},"major":{},"title":{},"description":{},"record_type":{},"sets":{},"reads":{},"kind_hash":{},"contract_hash":{},"availability":{}}}"#,
        quoted(&entry.reference.to_string()),
        quoted(&entry.reference.plugin),
        entry.reference.major,
        quoted(kind.title()),
        quoted_or_null(kind.description()),
        quoted(&kind.record_type_name()),
        quoted_or_null(selection.and_then(|selection| selection.sets())),
        quoted_or_null(selection.and_then(|selection| selection.reads())),
        quoted(kind.kind_hash()),
        quoted(kind.contract_hash()),
        quoted(availability)
    )
}

/// One topic of `list_event_topics`. The schema is the topic's own JSON text.
fn topic_json(info: &TopicInfo) -> String {
    let names = |names: &[String]| {
        let items: Vec<String> = names.iter().map(|name| quoted(name)).collect();
        format!("[{}]", items.join(","))
    };
    format!(
        r#"{{"topic":{},"owner":{},"description":{},"schema":{},"to":{},"emitters":{},"listeners":{{"panels":{},"loaders":{},"agents":{}}}}}"#,
        quoted(&info.topic),
        quoted(&info.owner),
        quoted(&info.description),
        info.schema.as_deref().unwrap_or("null"),
        quoted(&info.to),
        names(&info.emitters),
        names(&info.listeners.panels),
        names(&info.listeners.loaders),
        names(&info.listeners.agents),
    )
}

/// The `list_sources` result. The field order is the contract.
#[derive(Serialize)]
struct SourcesReply<'a> {
    settings: &'a SettingsJson<'a>,
    sources: &'a [SourceJson<'a>],
    truncated: bool,
}

#[derive(Serialize)]
struct SettingsJson<'a> {
    state: &'static str,
    error: Option<SettingsErrorJson<'a>>,
}

/// A refused settings.json: the kind and the daemon's detail, which holds no file text.
#[derive(Serialize)]
struct SettingsErrorJson<'a> {
    kind: &'static str,
    message: &'a str,
}

impl<'a> SettingsJson<'a> {
    fn of(catalog: &'a SourceCatalog) -> SettingsJson<'a> {
        let error = match &catalog.settings {
            SettingsState::Invalid(error) => Some(SettingsErrorJson {
                kind: error.kind.as_str(),
                message: &error.detail,
            }),
            SettingsState::Missing | SettingsState::Loaded => None,
        };
        SettingsJson {
            state: catalog.settings.as_str(),
            error,
        }
    }
}

enum SourceJson<'a> {
    Cli(CliSourceJson<'a>),
    Mcp(McpSourceJson<'a>),
}

impl Serialize for SourceJson<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Cli(row) => row.serialize(serializer),
            Self::Mcp(row) => row.serialize(serializer),
        }
    }
}

#[derive(Serialize)]
struct McpSourceJson<'a> {
    label: &'a str,
    kind: &'static str,
    state: &'static str,
    transport: &'static str,
    tools: &'a [String],
}

#[derive(Serialize)]
struct CliSourceJson<'a> {
    label: &'a str,
    kind: &'static str,
    state: &'static str,
    program: &'a str,
    args: Vec<String>,
    slots: BTreeMap<&'a str, SlotJson<'a>>,
    env: &'a [String],
    mode: &'static str,
    /// `None` for a stream entry, which takes none of the three.
    output: Option<&'static str>,
    timeout_ms: Option<u64>,
    ttl_ms: Option<u64>,
    cache: CacheJson,
}

impl<'a> CliSourceJson<'a> {
    fn of(entry: &'a CatalogEntry) -> CliSourceJson<'a> {
        let run = entry.mode == SourceMode::Run;
        CliSourceJson {
            label: &entry.label,
            kind: "cli",
            state: entry.state.as_str(),
            program: &entry.program,
            args: entry
                .args
                .iter()
                .map(|word| match word {
                    ArgWord::Literal(text) => text.clone(),
                    ArgWord::Slot(name) => format!("{{{name}}}"),
                })
                .collect(),
            slots: entry
                .slots
                .iter()
                .map(|(name, slot)| (name.as_str(), SlotJson::of(slot)))
                .collect(),
            env: &entry.env_names,
            mode: entry.mode.as_str(),
            output: run.then(|| entry.output.as_str()),
            timeout_ms: run.then_some(entry.timeout_ms),
            ttl_ms: run.then_some(entry.ttl_ms),
            cache: CacheJson {
                fresh: entry.cache.fresh,
                fetching: entry.cache.fetching,
                backing_off: entry.cache.backing_off,
                retry_in_ms: entry.cache.retry_in_ms,
            },
        }
    }
}

/// One slot's type. A plain struct, so the fields keep this order and the unused ones are left
/// out.
#[derive(Serialize)]
struct SlotJson<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pattern: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    values: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max: Option<i64>,
}

impl<'a> SlotJson<'a> {
    fn of(slot: &'a Slot) -> SlotJson<'a> {
        let none = SlotJson {
            kind: "",
            pattern: None,
            values: None,
            min: None,
            max: None,
        };
        match slot {
            Slot::String(pattern) => SlotJson {
                kind: "string",
                pattern: Some(pattern.text()),
                ..none
            },
            Slot::OneOf(values) => SlotJson {
                kind: "one_of",
                values: Some(values),
                ..none
            },
            Slot::Integer { min, max } => SlotJson {
                kind: "integer",
                min: Some(*min),
                max: Some(*max),
                ..none
            },
        }
    }
}

#[derive(Serialize)]
struct CacheJson {
    fresh: usize,
    fetching: usize,
    backing_off: usize,
    retry_in_ms: Option<u64>,
}

/// How a `run_loader` call ended, for its audit line.
enum LoaderEnd {
    Ran {
        partial: bool,
        records: usize,
        errors: usize,
    },
    Failed(&'static str),
    Refused(&'static str),
}

/// `run_loader`'s sample lines: 1 to [`RUN_LOADER_LINES_MAX`] of them, none holding a line end,
/// and only for a log, a chart or a table, whose `onLines` they test. A chart's or a table's are as
/// many and as long as its stream takes at once.
fn check_sample_lines(lines: &[String], record_type: &str) -> Result<(), ToolError> {
    let limits = StreamLimits::production();
    let most =
        match record_type {
            "combine/log@1" => RUN_LOADER_LINES_MAX,
            "combine/series@1" | "combine/row@1" => limits.data_inbox_lines,
            _ => return Err(ToolError::invalid(
                "lines goes only with type combine/log@1, combine/series@1 or combine/row@1: it \
                 tests a streaming loader's onLines",
            )),
        };
    if lines.is_empty() || lines.len() > most {
        return Err(ToolError::invalid(format!(
            "lines holds {} lines; onLines maps 1 to {most} at a time",
            lines.len()
        )));
    }
    if record_type != "combine/log@1" {
        if let Some(index) = lines
            .iter()
            .position(|line| line.len() > STREAM_DATA_LINE_MAX_BYTES)
        {
            return Err(ToolError::invalid(format!(
                "lines[{index}] is {} bytes; a stream drops a line over \
                 {STREAM_DATA_LINE_MAX_BYTES}",
                lines[index].len()
            )));
        }
        let bytes: usize = lines.iter().map(|line| json_len(line)).sum();
        if bytes > limits.data_inbox_bytes {
            return Err(ToolError::invalid(format!(
                "lines are {bytes} bytes of JSON together; onLines maps at most {} at a time",
                limits.data_inbox_bytes
            )));
        }
    }
    if let Some(index) = lines.iter().position(|line| line.contains(['\r', '\n'])) {
        return Err(ToolError::invalid(format!(
            "lines[{index}] holds a line end (CR or LF); a stream ends a line there, so give each \
             line as its own string"
        )));
    }
    Ok(())
}

fn loader_engine_error(error: &LoaderEngineError) -> ToolError {
    match error {
        LoaderEngineError::Busy { .. } | LoaderEngineError::LongBusy => {
            ToolError::new("busy", error.to_string())
        }
        // run_loader's runs have no fence, so this never comes; it isn't busy.
        LoaderEngineError::Unavailable(_) | LoaderEngineError::Cancelled => {
            ToolError::new("loader_unavailable", error.to_string())
        }
    }
}

fn quoted_or_null(text: Option<&str>) -> String {
    text.map_or_else(|| "null".to_owned(), quoted)
}

/// The reply of a run that reached the engine: a result with `isError: false`, even for a failed
/// run. The field order is part of the contract.
fn loader_reply(
    report: &RunReport,
    run: &LoaderRun,
    record_type: &str,
    era: Era,
) -> (Reply, LoaderEnd) {
    let trace = run.trace.to_json();
    let (outcome, error, valid, end) = match report {
        RunReport::Failed(failure) => (
            "failed",
            run_error_json(failure),
            None,
            LoaderEnd::Failed(failure.code.as_str()),
        ),
        RunReport::Valid(valid) => match valid.outcome() {
            ResultOutcome::Complete => (
                "ok",
                "null".to_owned(),
                Some(valid),
                LoaderEnd::Ran {
                    partial: false,
                    records: valid.records.len(),
                    errors: valid.errors.len(),
                },
            ),
            ResultOutcome::Partial => (
                "partial",
                "null".to_owned(),
                Some(valid),
                LoaderEnd::Ran {
                    partial: true,
                    records: valid.records.len(),
                    errors: valid.errors.len(),
                },
            ),
            ResultOutcome::EmptyWithErrors => (
                "failed",
                empty_with_errors_json(valid.errors.len()),
                Some(valid),
                LoaderEnd::Failed(RunErrorCode::EmptyWithErrors.as_str()),
            ),
        },
    };
    let (counts, page, as_of) = match valid {
        Some(valid) => (
            format!(
                r#"{{"records":{},"errors":{}}}"#,
                valid.records.len(),
                valid.errors.len()
            ),
            valid
                .page
                .as_ref()
                .map_or_else(|| "null".to_owned(), to_json),
            quoted(&valid.as_of),
        ),
        None => ("null".to_owned(), "null".to_owned(), "null".to_owned()),
    };
    let records = sample(valid, RUN_LOADER_RECORDS, |valid| &valid.records);
    let errors = sample(valid, RUN_LOADER_ERRORS, |valid| &valid.errors);
    let head = format!(
        r#"{{"outcome":"{outcome}","type":{},"error":{error},"counts":{counts},"page":{page},"as_of":{as_of},"trace":{trace},"#,
        quoted(record_type)
    );
    let text_with = |k: usize, j: usize| Reply {
        text: format!(
            r#"{head}"shown":{{"records":{k},"errors":{j}}},"records":[{}],"errors":[{}]}}"#,
            records[..k].join(","),
            errors[..j].join(",")
        ),
        is_error: false,
    };
    let mut k = records.len();
    let mut j = errors.len();
    while text_with(k, j).result(era).len() > RUN_LOADER_REPLY_MAX && k > 0 {
        k -= 1;
    }
    while text_with(k, j).result(era).len() > RUN_LOADER_REPLY_MAX && j > 0 {
        j -= 1;
    }
    (text_with(k, j), end)
}

/// The encoded text of the first records or errors a reply may carry.
fn sample<T: Serialize>(
    valid: Option<&ValidResult>,
    limit: usize,
    pick: fn(&ValidResult) -> &Vec<T>,
) -> Vec<String> {
    valid
        .map(|valid| pick(valid).iter().take(limit).map(to_json).collect())
        .unwrap_or_default()
}

fn run_error_json(failure: &RunFailure) -> String {
    format!(
        r#"{{"code":"{}","message":{},"loader_message":{},"index":{},"pointer":{}}}"#,
        failure.code.as_str(),
        quoted(&failure.summary),
        quoted_or_null(failure.loader_message.as_deref()),
        failure
            .index
            .map_or_else(|| "null".to_owned(), |index| index.to_string()),
        quoted_or_null(failure.pointer.as_deref())
    )
}

fn empty_with_errors_json(errors: usize) -> String {
    format!(
        r#"{{"code":"empty_with_errors","message":{},"loader_message":null,"index":null,"pointer":null}}"#,
        quoted(&format!(
            "the loader returned no records and {errors} errors: a panel shows this as a failure and keeps its last good result"
        ))
    )
}
