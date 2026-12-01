//! The twelve tools: their arguments, the wait for a verdict, the remove read-back, the event
//! checks, the loader run, the source list, the subscriptions, the results and the audit lines.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use combine_protocol::{CreatedBy, PanelError, PanelState, RenderStatus, Renderer};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::api::PanelApi;
use super::jsonrpc::{clip, fits, present, quoted, SERDE_TEXT_MAX};
use super::{tool_error_code, McpServer};
use crate::core::{
    check_emit, check_patterns, finish_run, topics_dts, unverified_app_message, CallerMatch,
    ClientRender, ColumnSpec, Descriptor, DescriptorSpec, EmitRefusal, EventLimits, PanelApiError,
    PanelCreate, PanelUpdate, PanelView, PatternRefusal, RecordTypeRegistry, ResultOutcome,
    RunFailure, RunReport, SubscribeRefusal, TopicInfo, TopicRefusal, ValidResult, BUILT_IN_TOPICS,
    PANEL_ID_MAX_BYTES, TOPIC_MAX_BYTES, VERIFIED_APPS,
};
use crate::model::{ArgWord, Lifetime, PanelBody, Slot};
use crate::ports::{
    CatalogEntry, LoaderEngineError, LoaderRequest, LoaderRun, RunErrorCode, SettingsState,
    SourceCatalog, LOADER_PARAMS_MAX_BYTES, LOADER_SOURCE_MAX_BYTES,
};

const LATER_MILESTONES_SUFFIX: &str = "create_panel makes static Mermaid and Markdown panels";
const RUN_LOADER_ARGUMENTS: &str = "run_loader takes {source, type, params, paging, columns, x_axis, plugin}: source and type strings, params a JSON object, paging {mode, key}, columns [{id, label, type}], x_axis and plugin strings, and no other field";
/// The most bytes of the encoded `run_loader` tool result, MCP text wrapper included.
const RUN_LOADER_REPLY_MAX: usize = 65_536;
/// The records and errors a `run_loader` reply starts from, before it is cut to fit.
const RUN_LOADER_RECORDS: usize = 20;
const RUN_LOADER_ERRORS: usize = 5;
/// The most bytes of the encoded `list_sources` tool result, MCP text wrapper included.
const LIST_SOURCES_MAX: usize = 786_432;
const SUBSCRIBE_ARGUMENTS: &str =
    "subscribe_events takes {topics}: topics an array of 1 to 16 strings, and no other field";
const UNSUBSCRIBE_ARGUMENTS: &str = "unsubscribe_events takes no arguments";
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
            _ => None,
        }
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
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs<'a> {
    renderer: Option<String>,
    content: Option<String>,
    title: Option<String>,
    id: Option<String>,
    lifetime: Option<String>,
    idempotency_key: Option<String>,
    placement: Option<String>,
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
struct StatusArgs {
    panel: Option<String>,
    revision: Option<u64>,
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
struct SubscribeArgs {
    topics: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnsubscribeArgs {}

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
    columns: Option<Vec<ColumnArgs>>,
    x_axis: Option<String>,
    plugin: Option<String>,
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
    /// Set only by `panel_status`; every other tool's result omits it.
    #[serde(skip_serializing_if = "Option::is_none")]
    render_status: Option<Vec<RenderEntry<'a>>>,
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

fn panel_json(view: &PanelView, superseded: bool, renders: Option<&[ClientRender]>) -> String {
    to_json(&PanelResult {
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
        render_status: renders.map(|renders| {
            renders
                .iter()
                .map(|render| RenderEntry {
                    revision: render.revision,
                    status: render.status,
                    error: render.error.as_ref(),
                })
                .collect()
        }),
    })
}

/// What a tool call answers: the text of the result and whether it is an error.
struct Reply {
    text: String,
    is_error: bool,
}

impl Reply {
    fn panel(view: &PanelView, superseded: bool) -> Reply {
        Reply::panel_with(view, superseded, None)
    }

    fn panel_with(view: &PanelView, superseded: bool, renders: Option<&[ClientRender]>) -> Reply {
        Reply {
            text: panel_json(view, superseded, renders),
            is_error: false,
        }
    }

    /// The `tools/call` result JSON.
    fn result(&self) -> String {
        format!(
            r#"{{"content":[{{"type":"text","text":{}}}],"isError":{}}}"#,
            quoted(&self.text),
            self.is_error
        )
    }
}

struct ToolError {
    code: &'static str,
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

    fn invalid(message: impl Into<String>) -> ToolError {
        ToolError::new("invalid_arguments", message)
    }

    fn not_supported(message: impl Into<String>) -> ToolError {
        ToolError::new("not_supported", message)
    }

    fn required(name: &str) -> ToolError {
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

fn entry_of(view: &PanelView) -> Entry {
    Entry {
        panel: Some(view.id.clone()),
        end: End::View {
            revision: view.revision,
            state: view.state,
        },
    }
}

fn answered(view: &PanelView, superseded: bool) -> Outcome {
    (Some(Reply::panel(view, superseded)), entry_of(view))
}

fn interrupted(view: &PanelView) -> Outcome {
    (None, entry_of(view))
}

fn parse_args<'a, T: Deserialize<'a>>(raw: Option<&'a RawValue>) -> Result<T, ToolError> {
    let text = raw.map_or("{}", |raw| raw.get());
    if !text.trim_start().starts_with('{') {
        return Err(ToolError::invalid("arguments must be an object"));
    }
    serde_json::from_str(text)
        .map_err(|error| ToolError::invalid(clip(&error.to_string(), SERDE_TEXT_MAX)))
}

fn later_milestone(args: &CreateArgs<'_>) -> Option<ToolError> {
    let refusals: [(bool, &str); 6] = [
        (
            args.kind.is_some(),
            "kind panels come with milestone M4 (panel kinds and the view language)",
        ),
        (args.group.is_some(), "panel groups come with milestone M4"),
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
        (
            args.params.is_some(),
            "panel params come with milestone M3 (loaders and data panels)",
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
    ) -> Option<String> {
        let (reply, entry) = match tool {
            Tool::Create => self.create(arguments, api, closed),
            Tool::Update => self.update(arguments, api, closed),
            Tool::Show => self.show(arguments, api, closed),
            Tool::Remove => self.remove(arguments, api, closed),
            Tool::Status => return Some(self.status(arguments, api).result()),
            Tool::List => return Some(self.list(arguments, api, id)),
            Tool::Emit => return Some(self.emit_event(arguments, api)),
            Tool::ListTopics => return Some(self.list_event_topics(arguments, api, id)),
            Tool::RunLoader => return Some(self.run_loader(arguments, api)),
            Tool::ListSources => return Some(self.list_sources(arguments, api, id)),
            Tool::Subscribe => return Some(self.subscribe_events(arguments, api)),
            Tool::Unsubscribe => return Some(self.unsubscribe_events(arguments, api)),
        };
        self.audit_call(tool, &entry);
        reply.map(|reply| reply.result())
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
            End::Error(code) => format!("error={code}"),
        };
        self.audit.record(&format!(
            "mcp {} space={:?} slot={slot} panel={panel} {end}",
            tool.name(),
            self.caller.space.0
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
        if let Some(error) = later_milestone(&args) {
            return refused(error, named);
        }
        let renderer = match args.renderer.as_deref() {
            None => {
                return refused(
                    ToolError::invalid(r#"renderer is required: "mermaid" or "markdown""#),
                    named,
                )
            }
            Some("mermaid") => Renderer::Mermaid,
            Some("markdown") => Renderer::Markdown,
            Some("terminal") => {
                return refused(
                    ToolError::not_supported(
                        "terminals can't be created through MCP; the user starts terminals from Add terminal",
                    ),
                    named,
                )
            }
            Some(_) => {
                return refused(
                    ToolError::invalid(r#"renderer must be "mermaid" or "markdown""#),
                    named,
                )
            }
        };
        let Some(content) = args.content else {
            return refused(ToolError::required("content"), named);
        };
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
        match api.create(request) {
            Ok(view) => self.wait(view, api, closed),
            Err(error) => refused(ToolError::api(&error), named),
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
        match api.update(&panel, update) {
            Ok(view) => self.wait(view, api, closed),
            Err(error) => refused(ToolError::api(&error), Some(panel)),
        }
    }

    /// Reads the panel again at once, then every poll, until its state isn't `validating` or the
    /// wait is over. The first read is what makes the answer true when the call gave way to an
    /// outside edit. The closed flag is checked only between panel calls.
    fn wait(&self, first: PanelView, api: &dyn PanelApi, closed: &AtomicBool) -> Outcome {
        let (id, revision) = (first.id.clone(), first.revision);
        let deadline = Instant::now() + self.options.wait;
        let mut last = first;
        loop {
            if closed.load(Ordering::SeqCst) {
                return interrupted(&last);
            }
            let view = match api.status(&id) {
                Ok(view) => view,
                Err(error) => return refused(ToolError::api(&error), Some(id)),
            };
            if view.revision != revision {
                return answered(&view, true);
            }
            let now = Instant::now();
            if view.state != PanelState::Validating || now >= deadline {
                return answered(&view, false);
            }
            last = view;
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
            return answered(&removed, false);
        }
        if closed.load(Ordering::SeqCst) {
            return interrupted(&removed);
        }
        match api.status(&panel) {
            Err(error) => refused(ToolError::api(&error), Some(panel)),
            Ok(view) if view.state == PanelState::Removed => answered(&view, false),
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
        let view = match api.status(&panel) {
            Ok(view) => view,
            Err(error) => return ToolError::api(&error).reply(),
        };
        match args.revision {
            Some(asked) if asked > view.revision => ToolError::new(
                "unknown_revision",
                format!(
                    "the panel {panel} has no revision {asked}; its current revision is {}",
                    view.revision
                ),
            )
            .reply(),
            asked => match api.render_status(&panel) {
                Ok(renders) => Reply::panel_with(
                    &view,
                    asked.is_some_and(|asked| asked < view.revision),
                    Some(&renders),
                ),
                Err(error) => ToolError::api(&error).reply(),
            },
        }
    }

    /// The result JSON of `list_panels`: the largest prefix of the panels, sorted by id, that
    /// fits one frame.
    fn list(&self, arguments: Option<&RawValue>, api: &dyn PanelApi, id: &str) -> String {
        if let Err(error) = parse_args::<ListArgs>(arguments) {
            return error.reply().result();
        }
        let list = match api.list() {
            Ok(list) => list,
            Err(error) => return ToolError::api(&error).reply().result(),
        };
        let dropped = match api.layout_dropped() {
            Ok(Some(notice)) => to_json(&notice),
            Ok(None) => "null".to_owned(),
            Err(error) => return ToolError::api(&error).reply().result(),
        };
        let mut views: Vec<&PanelView> = list.panels.iter().collect();
        views.sort_by(|a, b| a.id.cmp(&b.id));
        let panels: Vec<String> = views
            .iter()
            .map(|view| panel_json(view, false, None))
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
                quoted(&self.caller.space.0),
                panels[..kept].join(","),
                kept < count
            );
            Reply {
                text,
                is_error: false,
            }
            .result()
        };
        let full = result_of(count);
        if fits(Some(id), &full) {
            return full;
        }
        let (mut fitting, mut over) = (0, count);
        while over - fitting > 1 {
            let middle = fitting + (over - fitting) / 2;
            if fits(Some(id), &result_of(middle)) {
                fitting = middle;
            } else {
                over = middle;
            }
        }
        result_of(fitting)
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
            self.caller.space.0
        ));
    }

    /// The result JSON of `emit_event`, with its audit line written.
    fn emit_event(&self, arguments: Option<&RawValue>, api: &dyn PanelApi) -> String {
        let text = arguments.map_or("{}", |raw| raw.get());
        let parsed: Result<EmitArgs<'_>, ToolError> = if text.trim_start().starts_with('{') {
            serde_json::from_str(text).map_err(|_| ToolError::invalid(EMIT_ARGUMENTS))
        } else {
            Err(ToolError::invalid("arguments must be an object"))
        };
        let args = match parsed {
            Ok(args) => args,
            Err(error) => return self.emit_refused(None, error),
        };
        let topic = args.topic.as_deref();
        let Some(named) = topic else {
            return self.emit_refused(None, ToolError::required("topic"));
        };
        let Some(raw) = args.payload else {
            return self.emit_refused(topic, ToolError::required("payload"));
        };
        let payload = raw.get();
        if let Err(refusal) = check_emit(named, payload, &self.events) {
            return self.emit_refused(topic, emit_refusal(refusal, &self.events));
        }
        if !self.take_emit_token() {
            let error = ToolError::new(
                "rate_limited",
                format!(
                    "more than {} emit_event calls a second (burst {}) on this connection; try again later",
                    self.events.emit_per_sec, self.events.emit_burst
                ),
            );
            return self.emit_refused(topic, error);
        }
        match api.emit(named, payload, self.caller.terminal.as_ref()) {
            Ok(Ok(cursor)) => {
                self.audit_emit(topic, Ok(cursor.seq));
                Reply {
                    text: format!(
                        r#"{{"space":{},"cursor":{{"epoch":{},"seq":{}}}}}"#,
                        quoted(&self.caller.space.0),
                        cursor.epoch,
                        cursor.seq
                    ),
                    is_error: false,
                }
                .result()
            }
            Ok(Err(refusal)) => self.emit_refused(topic, emit_refusal(refusal, &self.events)),
            Err(error) => self.emit_refused(topic, ToolError::api(&error)),
        }
    }

    fn emit_refused(&self, topic: Option<&str>, error: ToolError) -> String {
        self.audit_emit(topic, Err(error.code));
        error.reply().result()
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
            "mcp subscribe_events space={:?} terminal={} topics={topics}{end}",
            self.caller.space.0,
            self.audit_terminal()
        ));
    }

    fn audit_terminal(&self) -> String {
        self.caller
            .terminal
            .as_ref()
            .map_or_else(|| "null".to_owned(), |terminal| format!("{:?}", terminal.0))
    }

    /// The result JSON of `subscribe_events`, with its audit line written.
    fn subscribe_events(&self, arguments: Option<&RawValue>, api: &dyn PanelApi) -> String {
        let text = arguments.map_or("{}", |raw| raw.get());
        let parsed: Result<SubscribeArgs, ToolError> = if text.trim_start().starts_with('{') {
            serde_json::from_str(text).map_err(|_| ToolError::invalid(SUBSCRIBE_ARGUMENTS))
        } else {
            Err(ToolError::invalid("arguments must be an object"))
        };
        let args = match parsed {
            Ok(args) => args,
            Err(error) => return self.subscribe_refused(None, error),
        };
        let Some(patterns) = args.topics else {
            return self.subscribe_refused(None, ToolError::required("topics"));
        };
        if let Err(refusal) = check_patterns(&patterns) {
            return self.subscribe_refused(None, pattern_refusal(refusal));
        }
        let terminal = match (&self.caller.terminal, self.caller.by) {
            (Some(terminal), CallerMatch::Terminal) => terminal,
            _ => {
                let error = ToolError::new(
                    "caller_not_terminal",
                    "only an agent matched by its own terminal (HC_TERMINAL_ID and HC_TERMINAL_SOCKET) can subscribe; this caller was matched by its working directory",
                );
                return self.subscribe_refused(Some(&patterns), error);
            }
        };
        match api.subscribe(terminal, &patterns) {
            Ok(Ok(subscribed)) => {
                self.audit_subscribe(Some(&patterns), None);
                let topics: Vec<String> = subscribed.topics.iter().map(|t| quoted(t)).collect();
                Reply {
                    text: format!(
                        r#"{{"space":{},"terminal":{},"topics":[{}],"cursor":{{"epoch":{},"seq":{}}}}}"#,
                        quoted(&subscribed.space.0),
                        quoted(&subscribed.terminal.0),
                        topics.join(","),
                        subscribed.cursor.epoch,
                        subscribed.cursor.seq
                    ),
                    is_error: false,
                }
                .result()
            }
            Ok(Err(refusal)) => self.subscribe_refused(Some(&patterns), subscribe_refusal(refusal)),
            Err(error) => self.subscribe_refused(Some(&patterns), ToolError::api(&error)),
        }
    }

    fn subscribe_refused(&self, patterns: Option<&[String]>, error: ToolError) -> String {
        self.audit_subscribe(patterns, Some(error.code));
        error.reply().result()
    }

    /// The result JSON of `unsubscribe_events`, with its audit line written.
    fn unsubscribe_events(&self, arguments: Option<&RawValue>, api: &dyn PanelApi) -> String {
        let text = arguments.map_or("{}", |raw| raw.get());
        let parsed: Result<UnsubscribeArgs, ToolError> = if text.trim_start().starts_with('{') {
            serde_json::from_str(text).map_err(|_| ToolError::invalid(UNSUBSCRIBE_ARGUMENTS))
        } else {
            Err(ToolError::invalid("arguments must be an object"))
        };
        let ended = parsed.and_then(|UnsubscribeArgs {}| match &self.caller.terminal {
            Some(terminal) => api
                .unsubscribe(terminal)
                .map_err(|error| ToolError::api(&error)),
            None => Ok(false),
        });
        let (end, reply) = match ended {
            Ok(ended) => (
                format!("ended={ended}"),
                Reply {
                    text: format!(r#"{{"ended":{ended}}}"#),
                    is_error: false,
                }
                .result(),
            ),
            Err(error) => (format!("error={}", error.code), error.reply().result()),
        };
        self.audit.record(&format!(
            "mcp unsubscribe_events space={:?} terminal={} {end}",
            self.caller.space.0,
            self.audit_terminal()
        ));
        reply
    }

    /// The result JSON of `run_loader`, with its audit line written.
    fn run_loader(&self, arguments: Option<&RawValue>, api: &dyn PanelApi) -> String {
        let mut record_type = None;
        let (reply, end) = match self.run_loader_call(arguments, api, &mut record_type) {
            Ok(done) => done,
            Err(error) => {
                let end = LoaderEnd::Refused(error.code);
                (error.reply(), end)
            }
        };
        self.audit_run_loader(record_type, &end);
        reply.result()
    }

    /// Checks the arguments in order, runs the loader and shapes the reply. `record_type` is set
    /// once the declaration passes.
    fn run_loader_call(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        record_type: &mut Option<&'static str>,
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
        let columns = args.columns.as_ref().map(|columns| {
            columns
                .iter()
                .map(|column| ColumnSpec {
                    id: &column.id,
                    label: &column.label,
                    column_type: &column.column_type,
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
        let run = api
            .run_loader(LoaderRequest {
                source,
                params: params.to_owned(),
                allowed_cli: None,
            })
            .map_err(|error| loader_engine_error(&error))?;
        Ok(loader_reply(
            &finish_run(registry, &descriptor, &run),
            &run,
            descriptor.record_type.name(),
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
            self.caller.space.0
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
            self.caller.space.0
        ));
    }

    /// The result JSON of `list_sources`: the settings state and the largest prefix of the sources
    /// whose encoded result stays under the cap and fits one frame. Env names, never values.
    fn list_sources(&self, arguments: Option<&RawValue>, api: &dyn PanelApi, id: &str) -> String {
        if let Err(error) = parse_args::<ListArgs>(arguments) {
            self.audit_list_sources(Err(error.code));
            return error.reply().result();
        }
        let catalog = api.list_sources();
        let sources: Vec<SourceJson<'_>> = catalog.sources.iter().map(SourceJson::of).collect();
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
            .result()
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

    /// The result JSON of `list_event_topics`: the built-in topics and the largest prefix of the
    /// listened `agent/` topics whose encoded result stays under the cap and fits one frame.
    fn list_event_topics(
        &self,
        arguments: Option<&RawValue>,
        api: &dyn PanelApi,
        id: &str,
    ) -> String {
        let args: ListTopicsArgs = match parse_args(arguments) {
            Ok(args) => args,
            Err(error) => return error.reply().result(),
        };
        let list = match api.list_topics() {
            Ok(list) => list,
            Err(error) => return ToolError::api(&error).reply().result(),
        };
        let typescript = args.typescript == Some(true);
        let entries: Vec<String> = list.topics.iter().map(topic_json).collect();
        let count = entries.len();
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
                    quoted(&topics_dts(&list.topics[..kept]))
                ));
            }
            text.push('}');
            Reply {
                text,
                is_error: false,
            }
            .result()
        };
        let ok =
            |result: &str| result.len() < self.events.list_topics_max && fits(Some(id), result);
        let full = result_of(count);
        if ok(&full) {
            return full;
        }
        let (mut fitting, mut over) = (BUILT_IN_TOPICS.len().min(count), count);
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
}

const EMIT_ARGUMENTS: &str = "emit_event takes {topic, payload}: topic a string and payload a JSON object, and no other field";

/// The tool error of a refused event. The text is fixed and holds numbers only: never the topic
/// or any payload byte.
fn emit_refusal(refusal: EmitRefusal, events: &EventLimits) -> ToolError {
    match refusal {
        EmitRefusal::TooLarge { bytes, max } => ToolError::new(
            "payload_too_large",
            format!("the payload is {bytes} bytes of JSON text; the limit is {max}"),
        ),
        EmitRefusal::NotJson => ToolError::new("invalid_payload", "the payload isn't valid JSON"),
        EmitRefusal::NotAnObject => {
            ToolError::new("invalid_payload", "the payload must be a JSON object")
        }
        EmitRefusal::Topic(TopicRefusal::Invalid) => ToolError::invalid(
            "a topic is agent/<name>, where <name> is 1 to 64 bytes of a-z, 0-9, _, . and -",
        ),
        EmitRefusal::Topic(TopicRefusal::Forbidden) => ToolError::new(
            "forbidden_topic",
            "agent, terminal, panel, layout and space topics are built in: only the daemon emits them",
        ),
        EmitRefusal::Topic(TopicRefusal::Unknown) => ToolError::new(
            "unknown_topic",
            "an agent emits agent/<name> topics; plugin topics come with milestone M4",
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

/// The tool error of a refused subscription. The text is fixed: never a pattern or an app.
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
        SubscribeRefusal::UnverifiedApp => {
            ToolError::not_supported(unverified_app_message(VERIFIED_APPS))
        }
    }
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

#[derive(Serialize)]
struct SourceJson<'a> {
    label: &'a str,
    kind: &'static str,
    state: &'static str,
    program: &'a str,
    args: Vec<String>,
    slots: BTreeMap<&'a str, SlotJson<'a>>,
    env: &'a [String],
    output: &'static str,
    timeout_ms: u64,
    ttl_ms: u64,
    cache: CacheJson,
}

impl<'a> SourceJson<'a> {
    fn of(entry: &'a CatalogEntry) -> SourceJson<'a> {
        SourceJson {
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
            output: entry.output.as_str(),
            timeout_ms: entry.timeout_ms,
            ttl_ms: entry.ttl_ms,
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

fn loader_engine_error(error: &LoaderEngineError) -> ToolError {
    match error {
        LoaderEngineError::Busy { .. } => ToolError::new("busy", error.to_string()),
        LoaderEngineError::Unavailable(_) => {
            ToolError::new("loader_unavailable", error.to_string())
        }
    }
}

fn quoted_or_null(text: Option<&str>) -> String {
    text.map_or_else(|| "null".to_owned(), quoted)
}

/// The reply of a run that reached the engine: a result with `isError: false`, even for a failed
/// run. The field order is part of the contract.
fn loader_reply(report: &RunReport, run: &LoaderRun, record_type: &str) -> (Reply, LoaderEnd) {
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
    while text_with(k, j).result().len() > RUN_LOADER_REPLY_MAX && k > 0 {
        k -= 1;
    }
    while text_with(k, j).result().len() > RUN_LOADER_REPLY_MAX && j > 0 {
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
