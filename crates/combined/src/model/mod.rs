//! Plain data shared by core, ports and adapters. No I/O.

mod agent;
mod agent_session;
mod base64;
mod cli_settings;
mod content_hash;
mod event_trigger;
mod events;
mod followed_path;
mod kind_id;
mod layout;
mod local_changes;
mod names;
mod panel;
mod panel_links;
mod permalink;
mod plugin_manifest;
mod selection;
mod space;
mod space_files;
mod strict_json;
mod terminal;
mod thread;
mod time;
mod tracker;
mod trust_file;

pub use agent::{
    cut_json, json_len, AgentKind, AgentState, AgentStatus, APP_MAX_BYTES, MSG_MAX_BYTES,
    STATUS_TITLE_MAX_BYTES, TERMINAL_TITLE_MAX_BYTES, WORD_MAX_BYTES,
};
pub use agent_session::{AgentSession, Foreground, InboxTarget};
pub use base64::base64;
pub use cli_settings::{
    parse_host_settings, valid_mcp_tool, ArgWord, CliEntry, EntryState, HostSettings, McpLaunch,
    McpServer, McpTransport, NotFoundExit, OutputFormat, SettingsError, SettingsErrorKind, Slot,
    SlotPattern, SourceMode, CLI_ARGS_MAX_BYTES, CLI_ARGS_WORDS_MAX, CLI_ENTRIES_MAX, CLI_ENV_MAX,
    CLI_ENV_NAME_MAX_BYTES, CLI_ONE_OF_MAX, CLI_PATTERN_MAX_BYTES, CLI_SLOTS_MAX,
    CLI_TIMEOUT_DEFAULT_MS, CLI_TIMEOUT_MAX_MS, CLI_TTL_DEFAULT_MS, CLI_TTL_MAX_MS,
    CLI_WORD_MAX_BYTES, SETTINGS_MAX_BYTES, SETTINGS_VERSION,
};
pub use content_hash::ContentHash;
pub use event_trigger::{
    parse_on_event, EventTrigger, EVENTS_KEEP_DEFAULT, EVENTS_KEEP_MAX, ON_EVENT_MAX,
};
pub use events::{
    event_title, BusEvent, EventAbout, EventAncestor, EventCause, EventCursor, EventSource,
    Provenance, RefreshAppendRefusal, RefreshedEvent, RefreshedTopic, EVENT_HOPS_MAX,
    EVENT_TITLE_CHARS,
};
pub use followed_path::{names_git, FollowedPath, FollowedPathRefusal, FOLLOWED_PATH_MAX_BYTES};
pub use kind_id::{valid_kind_name, KindId, KindRef};
pub use layout::{
    InvalidId, LayoutRevision, LayoutTab, LayoutTabId, PanelId, SpaceLayout, Split, SplitDir,
    SplitNode, Tile, TileId, ACTIVE_TERMINAL_TAB, TRACKER_TAB, WEB_TAB,
};
pub use local_changes::{
    BaseName, ChangeStatus, ChangedFile, Changes, ChangesCount, ChangesError, ChangesHead,
    ChangesTarget, Checkout, Fingerprint, LetIn, NotABase, Operation, Worktree, Worktrees,
    BASE_MAX_BYTES, WORKTREES_MAX, WORKTREE_PATH_MAX_BYTES,
};
pub(crate) use names::{draws_nothing, is_bidi};
pub use names::{
    folder_name, group_space_name, plain_name, seen_name, terminal_name, NAME_LABEL,
    NAME_LABEL_MAX_BYTES, NAME_MAX_CHARS,
};
pub use panel::{Lifetime, PanelBody, PluginPanelFile, ViewPanelFile};
pub use panel_links::{PanelLinks, PANEL_LINKS_MAX};
pub use permalink::Permalink;
pub use plugin_manifest::{
    check_file_budgets, check_loader_files, file_list_text, param_string_len,
    parse_plugin_manifest, parse_plugin_manifest_with_events, plugin_hash, settings_key_reserved,
    settings_key_shape, valid_cli_label, valid_panel_type, valid_param_name, valid_plugin_name,
    valid_plugin_path, valid_plugin_segment, valid_settings_key, ApprovedPlugin, EventEmitter,
    ManifestError, ManifestErrorKind, PageFileInfo, PageType, PanelType, ParamFormat, ParamKind,
    ParamPattern, ParamProperty, ParamSchema, PluginEvent, PluginManifest, PluginRef,
    RefreshPolicy, Release, APP_URL_KEY, CAPABILITIES_MAX, DESCRIPTION_MAX_BYTES, ENUM_MAX,
    INTERVAL_MAX_SECS, INTERVAL_MIN_SECS, KINDS_MAX, PAGE_BYTES_MAX, PAGE_FILE_MAX_BYTES,
    PANEL_TYPES_MAX, PARAMS_MAX, PARAM_PATTERN_MAX_BYTES, PARAM_STRING_MAX_BYTES, PLUGIN_BYTES_MAX,
    PLUGIN_DEPTH_MAX, PLUGIN_FILES_MAX, PLUGIN_FILE_MAX_BYTES, PLUGIN_MANIFEST_MAX_BYTES,
    PLUGIN_MANIFEST_VERSION, PLUGIN_PATH_MAX_BYTES, PLUGIN_READ_MAX_BYTES, TIME_LIMIT_DEFAULT_SECS,
    TIME_LIMIT_MAX_SECS, TITLE_MAX_BYTES,
};
pub use selection::SelectionContext;
pub use space::{RootKind, Space, SpaceId};
pub use space_files::{
    encode_space_settings, parse_plugin_lock, parse_space_settings, LockEntry, PluginLock,
    SpaceFile, SpaceSettings, PLUGIN_LOCK_ENTRIES_MAX, PLUGIN_LOCK_MAX_BYTES,
    SPACE_SETTINGS_KEYS_MAX, SPACE_SETTINGS_MAX_BYTES,
};
pub use strict_json::{parse_strict, StrictJsonError, StrictValue, STRICT_DEPTH_MAX};
pub use terminal::{
    SpawnSpec, TermEvent, TermGroup, TermInfo, TermState, FOREGROUND_CWD_MAX_BYTES,
    GROUP_KEY_MAX_BYTES,
};
pub use thread::{
    AboutThread, Anchor, Delivery, DiffAnchor, DiffSide, Draft, DraftPlace, ItemText, NoteBlock,
    Only, PanelPresence, PanelRequest, PartAnchor, PartKind, PassageAnchor, QuotedLine, ReplyKind,
    RequestOrigin, RequestPhase, Said, Subject, TextPart, Thread, ThreadAgent, ThreadMessage,
};
pub use time::Millis;
pub use tracker::{DoneBy, ItemDone, ItemLink, ItemStatus, TrackerItem};
pub use trust_file::{
    parse_trust_file, ManifestApproval, Origin, PageGrant, PageRecord, PluginInstall,
    PopupApproval, Scope, TrustFile, TrustFileError, TrustFileErrorKind, ValueApproval,
    APPROVALS_PER_ORIGIN_MAX, APPROVAL_PANEL_MAX_BYTES, APPROVAL_SETTINGS_MAX, INSTALLS_MAX,
    PAGE_FOLDER_MAX_BYTES, PAGE_RECORDS_MAX, POPUP_APPROVALS_MAX, TRUST_MAX_BYTES,
    TRUST_PATH_MAX_BYTES, TRUST_VERSION, VALUE_APPROVALS_MAX, VALUE_APPROVAL_VALUE_MAX_BYTES,
};
