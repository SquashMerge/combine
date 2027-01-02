//! The wire protocol between Combine clients and daemons: frames, messages and
//! a blocking codec over a byte stream the caller provides.
//!
//! A frame is `u32 length | u8 kind | payload`, with every integer big-endian.
//! The length counts the kind byte and the payload and is at most
//! [`MAX_FRAME_LEN`]. Control messages are JSON objects (kind 1); terminal
//! output, typed input and automatic replies are binary kinds.
//!
//! Memory per decoded control frame is bounded by a constant factor of the
//! frame cap: within the 32 MiB bound, the frame buffer for unknown values and
//! unescaped keys. An unknown key containing an escape can grow serde_json's
//! key scratch buffer to about twice that key. An `mcp` frame's message is kept
//! as its JSON text, never as a tree, so it stays within that bound too.
//!
//! Nested known structs (`cursor`, `options`, `display`) accept JSON array
//! form, as serde does by default: `{"type":"ack","cursor":[7,4,9]}` decodes.
//! The top-level message must still be an object.
#![forbid(unsafe_code)]

mod app_urls;
mod client;
mod codec;
mod daemon;
mod display;
mod error;
mod frame;
mod handshake;
mod ids;
mod layout;
mod mcp;
mod mention;
mod object;
mod page_drives;
mod page_hosts;
mod page_store;
mod pages;
mod panels;
mod plugin_management;
mod plugins;
mod results;
mod space_management;
mod spawn;
mod stream;
mod terminals;
mod threads;
mod tracker;
mod try_helper;

pub use app_urls::{
    parse_app_urls, AppAddress, AppUrl, AppUrlApproved, AppUrlEntry, AppUrlError, AppUrls,
    AppUrlsSaved, ApproveAppUrl, ForwardEndReason, ForwardEnded, ForwardStarted, OpenStream,
    SaveAppUrls, StartForward, StopForward, StreamClosed, StreamData, StreamEnd, StreamOpened,
    StreamRoom, StreamsArrived, APP_URLS_MAX, APP_URL_MAX_BYTES, APP_URL_NAME_MAX,
    APP_URL_PORTS_MAX, STREAMS_MAX, STREAMS_UP_MAX, STREAM_CHUNK, STREAM_HEADER, STREAM_WINDOW,
};
pub use client::{
    Ack, ApprovePanel, Attach, AttachRequestOptions, AutomaticReply, BasePart, ChooseWorktree,
    ChosenIn, ClientMessage, ClosePanel, CountWorktree, CreateAndPlace, Detach, EmitEvent,
    EndSubscription, EndTerminal, EventPayload, Focus, GetExecutionManifest, GetFileBase, GetKind,
    GetPanel, GetPanelResult, GetSnippet, Hello, ImageData, ImageFormat, Input, ListFiles,
    ListTemplates, ListWorktrees, McpOpen, MutateLayout, OpenFile, PanelPart,
    PanelRefreshProvenance, PasteImage, PinPanel, RemoveTerminal, RenameTerminal, ReopenPanel,
    ReportRender, RequestOwnership, RequestPage, RequestPanelRefresh, Resize, Resume, SaveSetting,
    SelectionJson, SelectionReason, SendPrompt, SetDisplay, SetSelection, SpawnTerminal,
    UnwatchLayout, WatchLayout, WatchTerminals, MAX_EVENT_PAYLOAD_BYTES, MAX_IMAGE_PASTE_BYTES,
};
pub use client::{
    RelatedDetailList, RelatedDetailLocator, RetireDetailModal, SelectDetailRow,
    SelectRelatedDetail, SHOWN_PANELS_MAX,
};
pub use codec::WireMessage;
pub use daemon::{
    Attached, CloseReason, Closed, DaemonMessage, Data, ErrorCode, ErrorMessage, EventCursor,
    EventEmitted, ExecutionManifest, Facts, Fidelity, FileBase, FileBaseResult, Files, Gap,
    ImagePasted, Kind, KindDefinition, Layout, Lost, McpOpened, Ownership, PageRefusalCode,
    PageRequested, PageRequestedOutcome, Panel, PanelApproved, PanelClosed, PanelCreated,
    PanelPinned, PanelRefreshRequested, PanelRefreshRequestedOutcome, PanelReopened, PanelResult,
    PanelResultAppend, PanelResultReplace, PanelStreamState, Panels, PromptOutcome, PromptSent,
    Resized, Resumed, Resynced, SelectionClearReason, SelectionCleared, SelectionRefusalCode,
    SelectionSet, SelectionSetOutcome, SettingSaved, Snippet, SnippetFrom, SnippetResult, Spawned,
    Started, SubscriptionEnded, Templates, TerminalEnded, TerminalRemoved, TerminalRenamed,
    Terminals, Welcome, Worktree, WorktreeChosen, WorktreeChosenResult, WorktreeCount,
    WorktreeCountResult, WorktreeReviews, Worktrees, WorktreesResult,
};
pub use daemon::{
    ChangesReviews, DetailModalState, DetailOutcome, DetailRowSelected, DetailRowSelectedOutcome,
};
pub use display::Display;
pub use error::{DecodeError, EncodeError, ReadError, WriteError};
pub use frame::{
    MAX_AUTOMATIC_REPLY, MAX_DATA_CHUNK, MAX_ERROR_DETAIL, MAX_FRAME_LEN, MAX_IMAGE_CHUNK,
    MAX_INPUT_CHUNK, MAX_PAGE_CHUNK,
};
pub use handshake::{
    answer_hello, check_welcome, client_handshake, daemon_handshake, HandshakeError,
    VersionMismatch, PROTOCOL_VERSION,
};
pub use ids::{
    AttachmentId, BackendGeneration, Cursor, Epoch, HostId, OwnershipGeneration, RequestId, Seq,
    TermId,
};
pub use layout::{
    DroppedNotice, LayoutNode, LayoutOp, LayoutSnapshot, LayoutTab, Ratio, SplitDirection,
};
pub use mcp::{JsonRpcMessage, Mcp, McpCaller};
pub use mention::{in_skill_name, mention, Dollar, DOLLAR_ESCAPE};
pub use page_drives::{
    AppUsed, DrivePage, DrivenPage, PageAgentGone, PageAt, PageControl, PageDriven, PageEnd,
    PageLine, PageOutcome, PagePart, PagePartArrived, PagePicture, PageRefusal, PageReport,
    PageScheme, PageStep, PageTarget, PageTask, PageView, StopPageDrive, PAGE_ADDRESS_MAX_BYTES,
    PAGE_CONTROLS_MAX, PAGE_CONTROL_MAX_BYTES, PAGE_LINES_MAX, PAGE_LINE_MAX_BYTES, PAGE_PART_MAX,
    PAGE_PICTURE_MAX, PAGE_SIDE_MAX, PAGE_SIDE_MIN, PAGE_STEPS_MAX, PAGE_STEPS_WAIT_MAX_MS,
    PAGE_STEP_TEXT_MAX_BYTES, PAGE_TEXT_MAX_BYTES, PAGE_TITLE_MAX_BYTES, PAGE_WORDS_MAX,
};
pub use page_hosts::{PageHosts, PageHostsError, PAGE_HOSTS_MAX, PAGE_HOST_MAX_BYTES};
pub use page_store::{
    LoadPageData, PageDataArrived, PageDataPart, PageDataSaved, SavePageData, PAGE_ASKS_MAX,
    PAGE_SAVE_PART, PAGE_STORE_MAX,
};
pub use pages::{
    AllowPageChanges, ApprovePage, PageApproved, PageAskReason, PageChanged, PageData,
    PageFileInfo, PageFiles, PagePlugin, PageProblem, PageRevoked, PageSummary, PageVersion,
    ReadPageFile, RevokePage,
};
pub use panels::{
    detail_handle_parts, DetailModalView, DETAIL_HANDLE_PREFIX, DETAIL_TITLE_MAX, REVIEWS_HANDLE,
    REVIEWS_HANDLE_PREFIX,
};
pub use panels::{
    ClosedPanel, CreatedBy, FollowedFile, PanelError, PanelKind, PanelLifetime, PanelRefresh,
    PanelState, PanelSummary, PluginPanel, RefreshKind, RenderStatus, Renderer,
};
pub use plugin_management::{
    CopyFix, CopyState, FileChange, InstallAction, InstalledPlugin, KeptSources, MissingProgram,
    NotApprovedReason, PanelManifest, PanelNotApproved, PluginHelperAction, PluginHelperReply,
    PluginHelperRequest, PluginHome, PluginManagement, PluginManagementResult, PluginOp,
    PluginOutcome, PluginPreview, PluginRefusalCode, PluginReview, PluginTarget, ProjectState,
    RemovedSource, ReviewFile, ReviewNote, ReviewPanel, SourceKind, SourceReview, SourceState,
    StarterRow, ToolReview, UpdatedPanel, UpdatedPanels, NEEDS_APPROVAL_NAMES_MAX,
    PLUGIN_HELPER_REPLY_MAX_BYTES, PLUGIN_HELPER_REQUEST_MAX_BYTES, UPDATED_PANELS_MAX,
};
pub use plugins::{
    CreateParams, PanelTypeListing, ParamListing, ParamType, PluginAvailability, PluginEntry,
    PluginScope, ScalarValue, SettingsListing, SettingsState, SkippedPlugin, SpacePlugins,
    StringFormat, CREATE_PARAMS_MAX,
};
pub use results::{
    ColumnKind, GitOperation, ManifestParam, ParamSource, RecordsJson, ResultAnnouncement,
    ResultChanges, ResultColumn, ResultDescriptor, ResultJson, ResultMark, ResultStream, XAxis,
    YAxis, LATER_PAGES_MAX,
};
pub use space_management::{
    ClosePreviewTerminal, CloseRemainingTerminal, CloseTerminalOutcome, DependentTerminal,
    ManagedSpace, ShellOutcome, SpaceDirectoryEntry, SpaceManagement, SpaceManagementOp,
    SpaceManagementOutcome, SpaceManagementRefusalCode, SpaceManagementResult, TerminalAttention,
};
pub use spawn::{SkippedPanel, SpawnSource, TemplateInfo};
pub use stream::{read_message, write_message};
pub use terminals::{
    AgentInfo, AgentKind, AgentState, BackendInfo, SessionInfo, SpaceInfo, SpaceKind,
    SubscriptionDelivery, TerminalInfo, TerminalState,
};
pub use threads::{
    AboutThread, Anchor, DiffAnchor, DiffSide, DraftPlace, DraftSend, ItemText, NoteBlock, Only,
    PanelThread, PanelThreadAction, PanelThreadDone, PanelThreadPush, PartAnchor, PartKind,
    PassageAnchor, QuotedLine, Said, SavePanelDraft, SendPanelRequest, Subject, TextPart,
    ThreadAction, ThreadAgent, ThreadDelivery, ThreadDraft, ThreadHold, ThreadMessage,
    ThreadOrigin, ThreadPhase, ThreadReplyKind, ThreadRequest,
};
pub use tracker::{
    ActOnItem, AnswerQuestion, ItemAction, ItemDoneBy, ItemLink, ItemOwner, ItemSeen, ItemSet,
    ItemStatus, OwnerPresence, Question, QuestionAnswered, Questions, SentPress, Tracker,
    TrackerItem, MAX_TIME_MS,
};
pub use try_helper::{
    read_try_frame, write_try_frame, TryAnswer, TryAsk, TryFailure, TryFrame, TryMissing,
    TryRequest, TrySaid, TryScheme, TryStep, TrySystem, TryXcode, TRY_FRAME_MAX, TRY_LOG_PART,
    TRY_PICTURE_MAX,
};
