//! Daemon core: spaces, attachment logs, ownership and the driver; no I/O.

mod agent_programs;
mod app_urls;
mod caller;
mod canonical;
mod change_checks;
mod config;
mod driver;
mod effects;
mod event_bus;
mod event_delivery;
mod event_projection;
mod event_reads;
mod event_streams;
mod event_topics;
mod event_triggers;
mod image_paste;
mod kinds;
mod layout;
mod layout_sync;
mod log;
mod machine;
mod names;
mod note_diagrams;
mod ownership;
mod page_drives;
mod page_trust;
mod panel_file;
mod panel_store;
mod panel_wire;
mod panels;
mod params;
mod phone_tests;
mod plugin_listing;
mod plugin_pages;
mod plugins;
mod questions;
mod records;
mod records_panel;
mod render_status;
mod scheduler;
mod scheduler_cache;
mod selection;
mod settings_edit;
mod snippet_source;
mod source_approval;
mod sources;
mod spaces;
mod spawn;
mod status_push;
mod stream_data;
mod stream_updates;
mod streams;
mod terminal_actions;
mod terminal_list;
mod threads;
mod tracker;
mod trust;
mod watch_pause;
mod web_pages;
mod worktree_list;

pub use crate::model::SelectionContext;
pub use change_checks::{
    BaseTicket, ChangeJob, ChangeJobs, ChangesKey, CountFate, CountTicket, Ended, JobTicket,
    ReadFate,
};
pub use combine_protocol::Dollar;

pub use phone_tests::{
    PhoneDo, PhoneDone, PhoneEnd, PhoneError, PhoneLook, PhonePicture, PhoneTests, PhoneWork,
    TestApp,
};

pub use worktree_list::WorktreeTimes;

pub use agent_programs::{
    agent_program, describe_refusal, dollar, events_refusal, message_box_refusal, typed_text,
    unknown_session_refusal, unseen_refusal, AgentProgram, MessageBox, AGENT_PROGRAMS,
};
pub use app_urls::{
    app_url_allowed, app_url_approval, app_url_list, app_url_standing, app_urls_typed,
    forward_refusal, Forward, Forwards, StreamOut, StreamRefusal, FORWARDS_MAX,
};
pub use caller::{ignores_claim, resolve_caller, CallSource, CallerMatch, ResolvedCaller};
pub use canonical::{canonical_json, sha256_hex};
pub use config::{ConfigError, CoreConfig, EVENT_OVERHEAD};
pub use driver::{Driver, MAX_QUEUED_COMMANDS};
pub use effects::{BackendCommand, ConnectionId, Effect, RefusedCommand};
pub use event_bus::{
    check_emit, classify_topic, AppendTime, BuiltIn, BuiltInNote, EmitRefusal, EventBus,
    EventLimits, EventRead, StatusChange, TokenBucket, TopicRefusal, BUILT_IN_PAYLOAD_MAX,
    BUILT_IN_TEXT_MAX, CUT_MARK, RESERVED_NAMESPACES, TOPIC_MAX_BYTES, TOPIC_NAME_MAX_BYTES,
};
pub(crate) use event_bus::{check_mcp_emit, CheckedPluginEvent, EventAttribution};
pub use event_delivery::{
    check_patterns, check_prompt_text, escape_text, event_from, event_line, one_line_json,
    pattern_matches, prompt_header, prompt_timeout_message, DeliveryEffect, DeliveryFacts,
    DeliveryLimits, DeliveryReport, DeliveryResult, DeliveryView, EventDelivery, PatternRefusal,
    PromptRefusal, PromptStart, SendTicket, SendTo, SlotView, SubscribeNote, SubscribeRefusal,
    SubscribeRequest, Subscribed, SubscriptionView, PATTERNS_MAX, PATTERN_MAX_BYTES,
    SPACE_SHOWN_MAX_BYTES, TERMINAL_SHOWN_MAX_BYTES, UNREADABLE_PAYLOAD,
};
pub use event_projection::{
    parse_topics_param, projection_line, render, select, LineParts, Projection, ProjectionInput,
    ProjectionLine, TopicsRefusal, LINE_TEXT_MAX_BYTES, PAYLOAD_PIECE_CHARS,
};
pub use event_reads::{
    check_agent_patterns, AgentPatternRefusal, EventFilter, EventPoll, EventType, AGENT_EVENTS_TYPE,
};
pub use event_streams::{
    EventStreamEnded, EventStreamOpened, EventStreamOut, EventStreamRefusal, EventStreamSpec,
    EventStreams,
};
pub use event_topics::{
    merge_listened, payload_type, schema_ts, topic_list, topics_dts_typed, BuiltInTopic,
    ListenedTopic, Listeners, TopicInfo, TopicList, AGENT_TOPIC_DESCRIPTION, BUILT_IN_TOPICS,
    BUILT_IN_TYPES, CTX_TYPES, TYPES_END,
};
pub use event_triggers::{
    check_on_event, check_payload, classify_trigger_topic, compile_triggers, covering, covers,
    loader_events, on_answer, payload_passes, select_recent, trigger_listeners, trigger_schemas,
    CompiledTrigger, EventGate, GateDecision, OnAnswer, TableEntry, TriggerClass, TriggerCursor,
    TriggerEvent, TriggerListeners, TriggerRejection, Undeclared, EVENT_RUN_GAP_MS,
    REJECTION_MAX_BYTES, REJECTION_MESSAGE_MAX_BYTES, REJECTION_POINTER_MAX_BYTES,
};
pub use image_paste::{
    check_paste_path, check_paste_size, paste_audit_line, paste_file_name, ImageUpload,
    PasteRefusal, Pushed, IMAGE_PASTES_MAX, PASTE_PATH_MAX_BYTES,
};
pub(crate) use kinds::{
    check_kind_view, parse_plugin_kinds, shipped_kinds, KindViewRefusal, KIND_VIEW_BUDGET,
};
pub use kinds::{
    check_plugin_kinds, parse_kind, resolve_panel_kinds, space_kind, Kind, KindError, KindIndex,
    KindNotFound, KindRecord, KindRefusal, KindRegistry, KindSelection, RegisterRefusal,
    BUILT_IN_KINDS, BUILT_IN_KIND_MAJOR, KIND_FILE_MAX_BYTES,
};
pub use layout::{
    apply_ops, default_layout, diff_fields, encode_layout, first_tile, has_tile, identity_origins,
    parse_layout, tab_tile_holding, target_tile, tile_holding, touched_with_origins,
    validate_layout, AppliedOps, FieldPath, LayoutError, LayoutOp, OpReach, Origins, SplitKey,
    LAYOUT_MAX_BYTES, LAYOUT_MAX_DEPTH, LAYOUT_MAX_TABS, LAYOUT_TAB_NAME_MAX_BYTES,
};
pub use layout_sync::{
    dropped_notice, layout_snapshot, ops_from_wire, DroppedBatch, LayoutEffect, LayoutRead,
    LayoutReply, LayoutTiming, LayoutUnread, LayoutWritten, Layouts, MutateError,
    SpaceLayoutStatus, WatchError, WriteStart, LAYOUT_FILE, MAX_WIRE_OPS,
};
pub use log::{AckError, Appended, EventLog, LogEnd, LogLimits, LogStats, ResumeError};
pub use machine::{Core, OwnershipState};
pub use names::{
    folder_name, group_space_name, plain_name, terminal_name, NAME_LABEL, NAME_LABEL_MAX_BYTES,
    NAME_MAX_CHARS,
};
pub use note_diagrams::{
    mermaid_blocks, one_line_message, MermaidBlock, MermaidScan, NoteDiagramLimits,
    BLOCK_SOURCE_REFUSED, DIAGRAMS_REFUSED, NOTE_DIAGRAM_LIMITS, NOTE_SOURCE_REFUSED,
    NOTE_SVG_REFUSED,
};
pub use ownership::{OwnershipChange, TerminalOwnership};
pub use page_drives::{
    AskedPage, EndedRun, PageDone, PageDriveEnd, PageDriveError, PageDrives, RunOf, RunPage,
    Withdrawn, PAGE_RUNS_PER_APP,
};
pub use page_trust::{
    page_clicked, page_made, page_narrowed, page_sites_set, page_standing, PageAsk,
    PageClickRefusal, PageNow, PageRecords, PageStanding,
};
pub use panel_file::{
    clip_text, content_file, content_name, created_by_refusal, encode_scratch_meta,
    encode_view_panel, followed_path, panel_file_bound, panel_reply_len, parse_scratch_meta,
    parse_view_panel, valid_idempotency_key, valid_placement, valid_slot, valid_title, ScratchMeta,
    CONTENT_READ_MAX_BYTES, DS_STORE, FOLLOWED_MAX_BYTES, IDEMPOTENCY_KEY_MAX_BYTES, MARKDOWN_FILE,
    MERMAID_FILE, PAGE_INDEX_FILE, PANEL_ERROR_TEXT_MAX, RECORDS_FILE, SCRATCH_FILE,
    SCRATCH_FILE_MAX_BYTES, SOURCE_MAX_BYTES, TITLE_MAX_BYTES,
};
pub use panel_store::{
    CreateLanding, CreateOutcome, DeleteFailure, FileWrite, IdSource, OpenLanding, PanelApiError,
    PanelCreate, PanelEffect, PanelEvent, PanelFolder, PanelList, PanelStore, PanelTiming,
    PanelUpdate, PanelView, PluginPanelEntry, ReopenRefusal, SaveEnd, SaveReport, SaveTicket,
    MAX_CHECKS_IN_FLIGHT, REMOVED_IDS_MAX, SCRATCH_ID_OPEN, SCRATCH_LIST_MAX, SCRATCH_TTL_MS,
};
pub use panel_wire::{
    changes_type_listing, closed_summary, events_type_listing, execution_manifest_reply,
    file_base_reply, github_failure, github_snippet, panel_error_code, panel_part, panel_reply,
    panel_result, panel_summary, panels_loading, panels_message, panels_message_with_settings,
    pin_answer, snippet_reply, snippet_unapproved, snippet_unsourced, space_plugins,
    CLOSED_TRIMMED, PANELS_LOADING, PART_REFUSED, PIN_UNDONE, PLUGINS_TRIMMED_REASON,
    PLUGINS_UNFRAMEABLE, SKIPPED_TRIMMED, TRIMMED_REASON,
};
pub use panels::{
    normalize_cwd, panel_folder_refusal, parse_terminal_panel, shell_spec, template_info,
    template_spec, valid_panel_folder, CwdRefusal, PanelSkip, TerminalTemplate, DEFAULT_COLS,
    DEFAULT_ROWS, MAX_PANELS, PANELS_DIR, PANELS_ENTRIES, PANEL_FILE, PANEL_ID_MAX_BYTES,
    PANEL_LIST_MAX, PANEL_MAX_BYTES, REASON_MAX_BYTES,
};
pub use params::{
    check_panel_params, check_value, resolve_params, ParamLevel, ParamResolution, ParamsProblem,
    ResolvedParam, SettingsInput, RESOLVED_PARAMS_MAX_BYTES,
};
pub use plugin_listing::{
    list_kinds, list_plugins, ListedAvailability, ListedKind, ListedPlugin, ListedType,
    SettingsView, SpaceListing,
};
pub use plugin_pages::{
    plugin_data_file, PageDenied, PagePanel, PageRun, PageStore, PluginPage, PluginPages,
    RunningPage,
};
pub use plugins::{
    check_plugin, chosen_install, events_descriptor, events_facts, events_param_schema,
    events_params_digest, is_changes_reference, is_events_reference, kind_descriptor,
    panel_descriptor, resolve, usable_install, Availability, EventDeclaration, EventInstall,
    LockInput, PluginEventTopics, PluginFacts, Resolved, EVENTS_REFERENCE,
};
pub use questions::{
    cut_text, open_questions, question_title, short_line, OpenQuestion, QUESTIONS_MAX,
    QUESTION_CUTS, QUESTION_TITLE_BYTES,
};
pub use records::{
    check_result, check_result_records, descriptor_canonical, descriptor_hash,
    empty_with_errors_summary, finish_lines_run, finish_run, finish_scheduled_run,
    finish_update_run, format_rfc3339_ms, paging_of, parse_rfc3339_ms, result_problem, valid_url,
    Column, ColumnSpec, ColumnType, Descriptor, DescriptorRefusal, DescriptorSpec, InvalidOutput,
    Paging, PagingMode, PreparedScheduledResult, RecordType, RecordTypeRegistry, ResultOutcome,
    ResultPage, ResultShape, RunDescriptor, RunFailure, RunReport, ScheduledPreparation, Schema,
    SchemaError, SchemaRefusal, SchemaRoot, ValidResult, Violation, XAxis, CELLS_MAX,
    CELL_TEXT_MAX_BYTES, CHECK_STATES, EXT_MAX_BYTES, FIRST_ERROR_CHARS_MAX, ISSUE_STATES,
    LIMITED_SCHEMA_DEPTH_MAX, LIMITED_SCHEMA_ENUM_MAX, LIMITED_SCHEMA_PATTERN_MAX_BYTES,
    LIMITED_SCHEMA_PROPERTIES_MAX, LIMITED_SCHEMA_TEXT_MAX_BYTES, POINTER_MAX_BYTES,
    PULL_REQUEST_STATES, RECORD_MAX_BYTES, RESULT_MAX_BYTES, RESULT_MAX_DEPTH, SCHEMA_KEYWORDS,
    TABLE_RECORDS_MAX, TAGS_MAX, TAG_MAX_BYTES,
};
pub use records_panel::{
    check_records_file, records_file, records_parts, result_descriptor,
    RECORDS_PANEL_AS_OF_BOUND_MS,
};
pub use render_status::{
    ClientRender, RenderRecorded, RenderStatuses, RENDER_ERROR_CODE_MAX,
    RENDER_STATUS_MAX_PER_CONNECTION,
};
pub(crate) use scheduler::{
    is_reviews, DetailApproval, DetailRoute, RelatedDetailRef, RelatedDetailRoute,
};
pub use scheduler::{
    AcceptedSelectionTurn, AnnouncedResult, ApproveRefusal, Audience, ChangesOrder, ChangesSummary,
    ClientView, CreateRefusal, ExplicitStatus, KeptPage, LastGood, LastGoodMark, LastGoodStatus,
    LastRun, ManifestRefusal, ManifestView, PageRefusal, PageRunState, PanelAnnouncement,
    PluginPanelStatus, Priority, ProjectOrder, PublicationContext, RefDigest, RefreshRefusal,
    Refreshed, ResultKind, ResultRefusal, RowTitles, RunDone, RunOrder, RunOutcome, RunStatus,
    RunTicket, ScheduledResult, Scheduler, SchedulerEffect, SchedulerLimits, SchedulerSettings,
    SchedulerTiming, SelectedPanelStatus, SelectedStatusRefusal, SelectionReadRefusal,
    SelectionRefreshRefusal, StatusSelector, TrustStatus, UserApproval,
    ValidatedScheduledCompletion, APPROVAL_OVERLAY_MAX, BUSY_RETRY_MS, JUMP_STREAK_MAX,
    MANIFEST_STILL_READING, PAGES_MAX, QUEUE_MAX, RESTORE_PAGES_MAX, RESULTS_MAX_BYTES,
    SPEC_HOST_RUNS, SPEC_SPACE_RUNS, UPDATED_PANELS_BYTES_MAX,
};
#[cfg(feature = "test-support")]
pub use scheduler_cache::{DependentCache, DependentCacheLimits, RetainedOutcome, RetainedResult};
pub(crate) use selection::WindowShows;
pub use selection::{
    AutomaticClear, ClearReason, NonNullSelectionValue, NotLoaded, RefKey, SelectedEvent,
    SelectionInitError, SelectionOperation, SelectionOutcome, SelectionRefusal, SelectionStore,
    SelectionTurn, SelectionView, SelectionViewError, SELECTION_VALUE_MAX_BYTES,
};
pub use settings_edit::{
    check_setting, edit_app_urls, edit_setting, same_setting_value, SaveRefusal, SettingEdit,
};
pub use snippet_source::{
    snippet_args, snippet_entry, snippet_plugin, snippet_reply_whole, SNIPPET_SOURCE,
};
pub use sources::{
    McpAdmission, McpClock, McpOutcome, McpPending, McpRetire, McpStart, McpTimeoutNotice,
    McpWaiter, SourceBroker, SourceLimits, SourceParts, WeakSourceBroker, BACKOFF_FIRST_MS,
    BACKOFF_FORGET_MS, BACKOFF_MAX_MS, SOURCE_BACKOFF_MAX_KEYS, SOURCE_CACHE_ENTRY_OVERHEAD_BYTES,
    SOURCE_CACHE_MAX_BYTES, SOURCE_CACHE_MAX_ENTRIES, SOURCE_PERMITS,
};
pub use spaces::Spaces;
pub use spawn::{PanelRead, SpawnEffect, SpawnTicket, Spawns, MAX_SPAWN_IN_FLIGHT};
pub use status_push::{status_push, StatusPush, STATUS_PUSH_INTERVAL};
pub use stream_data::{Admitted, Committed, PointLimits, Points, Replaced};
pub use stream_updates::{
    stream_mode_of, Change, PendingUpdates, StreamReport, Update, UPDATE_FRAME_MAX_BYTES,
};
pub use streams::{
    line_text, sample_data_lines_json, sample_lines_json, Append, AppendMessage, Line,
    PendingAppends, RunInputs, StreamEffect, StreamInbox, StreamKey, StreamLimits, StreamResult,
    StreamState, StreamStatus, StreamWorld, Streams,
};
pub use terminal_actions::{
    ActionEffect, ActionFacts, ActionTicket, TerminalAction, TerminalActions,
    MAX_TERMINAL_ACTIONS_IN_FLIGHT,
};
pub use terminal_list::{Departure, ListChange, TerminalList};
pub use threads::{
    add_draft, add_request, add_request_in, anchor_worktree, answer_question, close_request,
    comment_sent, decode_thread, edit_draft, encode_thread, finish_send, hold, is_worktree_path,
    keyed, oldest_queued, other_program, release, remove, respond, restore_thread, rewrite_draft,
    send_drafts, sent_differs, take_answer, take_prompt, take_start, taken_out, Batch, Hold,
    HoldFacts, Keyed, Parts, Responded, Response, ResponsePhase, SendOutcome, ThreadRefusal,
    DRAFTS_MAX, FINISHED_REQUESTS_MAX, HELD_MAX_AGE_MS, HIDDEN_THREADS_MAX, HIDDEN_THREAD_MS,
    OPEN_REQUESTS_MAX, REQUEST_TEXT_MAX_BYTES, THREAD_AGENT_MAX_BYTES, THREAD_MAX_BYTES,
};
pub use tracker::{
    decode_items, encode_items, start_text, user_message, AgentItem, ItemCall, ItemFields,
    ItemThread, Tracker, TrackerCall, TrackerRefusal, ANSWER_CUTS, DONE_ITEMS_MAX,
    DONE_ITEM_MAX_AGE_MS, ITEM_DETAIL_MAX_BYTES, ITEM_LINKS_MAX, ITEM_LINK_MAX_BYTES,
    ITEM_TITLE_MAX_BYTES, OPEN_ITEMS_HOST_MAX, OPEN_ITEMS_SPACE_MAX, TRACKER_MAX_BYTES,
};
pub use trust::{
    agent_approval, creation_approval, input_hash, popup_approval, user_approval,
    ExecutionManifest, ManifestKind, ManifestRead, PanelKinds, Problem, ProblemCode, TrustView,
    UpdateAdds, EXECUTION_MANIFEST_VERSION, VALUE_DERIVE_CANDIDATES_MAX,
};
pub use watch_pause::{WatchChanges, WatchPause, WATCH_GRACE};
pub use web_pages::{
    page_version, PageMade, VersionFiles, WebPageRefusal, WebPageStatus, WebPages,
    PAGE_CHANGED_MAX, PAGE_QUIET_MS, PAGE_WAIT_MAX_MS,
};
