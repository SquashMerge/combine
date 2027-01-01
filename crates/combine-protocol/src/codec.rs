//! Encoding and decoding of whole frames.

use std::fmt::{self, Write as _};

use serde::{Deserialize, Deserializer};

use crate::app_urls::{
    AppUrlApproved, AppUrls, AppUrlsSaved, ApproveAppUrl, ForwardEnded, ForwardStarted, OpenStream,
    SaveAppUrls, StartForward, StopForward, StreamClosed, StreamData, StreamEnd, StreamOpened,
    StreamRoom, StreamsArrived, STREAM_CHUNK,
};
use crate::client::{
    validate_selection_key, Ack, ApprovePanel, Attach, AutomaticReply, ChooseWorktree,
    ClientMessage, ClosePanel, CountWorktree, CreateAndPlace, Detach, EmitEvent, EndSubscription,
    EndTerminal, Focus, GetExecutionManifest, GetFileBase, GetKind, GetPanel, GetPanelResult,
    GetSnippet, Hello, ImageData, Input, ListFiles, ListTemplates, ListWorktrees, McpOpen,
    MutateLayout, OpenFile, PasteImage, PinPanel, RemoveTerminal, RenameTerminal, ReopenPanel,
    ReportRender, RequestOwnership, RequestPage, RequestPanelRefresh, Resize, Resume, SaveSetting,
    SendPrompt, SetDisplay, SetSelection, SpawnTerminal, UnwatchLayout, WatchLayout,
    WatchTerminals,
};
use crate::daemon::{
    Attached, Closed, DaemonMessage, Data, ErrorMessage, EventEmitted, ExecutionManifest, Facts,
    FileBase, Files, Gap, ImagePasted, Kind, Layout, Lost, McpOpened, Ownership, PageRequested,
    Panel, PanelApproved, PanelClosed, PanelCreated, PanelPinned, PanelRefreshRequested,
    PanelReopened, PanelResult, PanelResultAppend, PanelResultReplace, PanelStreamState, Panels,
    PromptSent, Resized, Resumed, Resynced, SelectionCleared, SelectionSet, SettingSaved, Snippet,
    Spawned, Started, SubscriptionEnded, Templates, TerminalEnded, TerminalRemoved,
    TerminalRenamed, Terminals, Welcome, WorktreeChosen, WorktreeCount, Worktrees,
};
use crate::error::{DecodeError, EncodeError};
use crate::frame::{
    split_frame, KIND_AUTOMATIC_REPLY, KIND_CONTROL, KIND_DATA, KIND_IMAGE_DATA, KIND_INPUT,
    KIND_PAGE_DATA, KIND_PAGE_PART, KIND_STREAM_DATA, MAX_ERROR_DETAIL, MAX_FRAME_LEN,
};
use crate::ids::{AttachmentId, Cursor, Epoch, OwnershipGeneration, RequestId, Seq};
use crate::mcp::Mcp;
use crate::page_drives::{
    AppUsed, DrivePage, PageAgentGone, PageDriven, PagePart, PagePartArrived, StopPageDrive,
    PAGE_PART_MAX,
};
use crate::page_store::{
    LoadPageData, PageDataArrived, PageDataPart, PageDataSaved, SavePageData, PAGE_SAVE_PART,
};
use crate::pages::{
    AllowPageChanges, ApprovePage, PageApproved, PageChanged, PageData, PageFiles, PageProblem,
    PageRevoked, PageVersion, ReadPageFile, RevokePage,
};
use crate::plugin_management::{PluginManagement, PluginManagementResult};
use crate::plugins::SpacePlugins;
use crate::results::LATER_PAGES_MAX;
use crate::space_management::{SpaceManagement, SpaceManagementResult};
use crate::threads::{
    PanelThreadAction, PanelThreadDone, PanelThreadPush, SavePanelDraft, SendPanelRequest,
};
use crate::tracker::{ActOnItem, AnswerQuestion, ItemSet, QuestionAnswered, Questions, Tracker};

pub(crate) mod sealed {
    pub trait Sealed: Sized {
        fn from_frame(kind: u8, payload: &[u8]) -> Result<Self, crate::DecodeError>;
        fn to_frame(&self) -> Result<(u8, Vec<u8>), crate::EncodeError>;
    }
}

/// A message that travels in frames: [`ClientMessage`] or [`DaemonMessage`].
/// The trait is sealed.
pub trait WireMessage: Sized + sealed::Sealed {
    /// Encodes one whole frame, length prefix included. It never splits; see
    /// [`Data::split`](crate::Data::split).
    fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        let (kind, payload) = self.to_frame()?;
        let length = 1 + payload.len();
        if length > MAX_FRAME_LEN as usize {
            return Err(EncodeError::FrameTooLarge {
                length,
                max: MAX_FRAME_LEN,
            });
        }
        let mut frame = Vec::with_capacity(4 + length);
        frame.extend_from_slice(&(length as u32).to_be_bytes());
        frame.push(kind);
        frame.extend_from_slice(&payload);
        Ok(frame)
    }

    /// Decodes the first frame in `buf` and returns it with the bytes it
    /// consumed. [`DecodeError::Truncated`]'s `needed` is never over
    /// `4 + MAX_FRAME_LEN`, so a caller can buffer and retry.
    fn decode(buf: &[u8]) -> Result<(Self, usize), DecodeError> {
        let (kind, payload, consumed) = split_frame(buf)?;
        Ok((Self::from_frame(kind, payload)?, consumed))
    }
}

impl WireMessage for ClientMessage {}
impl WireMessage for DaemonMessage {}

/// Holds the first [`MAX_ERROR_DETAIL`] bytes written to it, cut back to a
/// char boundary, so serde_json's error text (which can be several MiB) is
/// never copied whole.
struct CappedText {
    text: String,
    full: bool,
}

impl CappedText {
    fn new() -> Self {
        Self {
            text: String::with_capacity(MAX_ERROR_DETAIL),
            full: false,
        }
    }
}

impl fmt::Write for CappedText {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.full {
            return Ok(());
        }
        let room = MAX_ERROR_DETAIL - self.text.len();
        if s.len() <= room {
            self.text.push_str(s);
        } else {
            self.text.push_str(&s[..floor_char_boundary(s, room)]);
            self.full = true;
        }
        Ok(())
    }
}

/// At most the first 64 bytes of `text`, cut on a character boundary: an unknown tag quoted in
/// a decode error stays short.
pub(crate) fn clip(text: &str) -> &str {
    &text[..floor_char_boundary(text, text.len().min(64))]
}

pub(crate) fn floor_char_boundary(s: &str, mut index: usize) -> usize {
    while !s.is_char_boundary(index) {
        index -= 1;
    }
    index
}

pub(crate) fn bad_json(error: &dyn fmt::Display) -> DecodeError {
    let mut detail = CappedText::new();
    let _ = write!(detail, "{error}");
    DecodeError::BadJson {
        detail: detail.text,
    }
}

fn not_an_object() -> DecodeError {
    DecodeError::BadJson {
        detail: "control payload is not a JSON object".to_owned(),
    }
}

fn unknown_message_type(type_name: &str) -> DecodeError {
    let end = floor_char_boundary(type_name, type_name.len().min(MAX_ERROR_DETAIL));
    DecodeError::UnknownMessageType {
        type_name: type_name[..end].to_owned(),
    }
}

#[derive(Deserialize)]
struct TypeTag {
    #[serde(rename = "type")]
    type_name: String,
}

/// Checks that a control payload is UTF-8 and starts a JSON object, and
/// returns its tag. Never deserializes into a message enum: serde would buffer
/// the whole object, unknown fields included.
fn control_tag(payload: &[u8]) -> Result<(&str, String), DecodeError> {
    let text = std::str::from_utf8(payload).map_err(|e| bad_json(&e))?;
    let first = text
        .bytes()
        .find(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'));
    if first != Some(b'{') {
        return Err(not_an_object());
    }
    let tag: TypeTag = serde_json::from_str(text).map_err(|e| bad_json(&e))?;
    Ok((text, tag.type_name))
}

pub(crate) fn parse<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, DecodeError> {
    serde_json::from_str(text).map_err(|e| bad_json(&e))
}

/// For an omittable field: decode a present value as `T`, not as a nullable `Option<T>`.
pub(crate) fn deserialize_present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

pub(crate) fn is_false(value: &bool) -> bool {
    !value
}

fn invalid_shape(detail: &'static str) -> EncodeError {
    EncodeError::Json {
        detail: detail.to_owned(),
    }
}

fn to_json<T: serde::Serialize>(message: &T) -> Result<(u8, Vec<u8>), EncodeError> {
    serde_json::to_vec(message)
        .map(|json| (KIND_CONTROL, json))
        .map_err(|e| EncodeError::Json {
            detail: e.to_string(),
        })
}

fn short(kind: u8, needed: usize, payload: &[u8]) -> Result<(), DecodeError> {
    if payload.len() < needed {
        return Err(DecodeError::ShortPayload {
            kind,
            needed,
            actual: payload.len(),
        });
    }
    Ok(())
}

fn be_u64(bytes: &[u8]) -> u64 {
    let mut word = [0; 8];
    word.copy_from_slice(&bytes[..8]);
    u64::from_be_bytes(word)
}

fn stream_data(payload: &[u8]) -> Result<StreamData, DecodeError> {
    let (stream, bytes) = chunk(KIND_STREAM_DATA, STREAM_CHUNK, payload)?;
    Ok(StreamData { stream, bytes })
}

/// A number and at most `max` bytes after it.
fn chunk(kind: u8, max: usize, payload: &[u8]) -> Result<(u64, Vec<u8>), DecodeError> {
    short(kind, 8, payload)?;
    let (of, bytes) = payload.split_at(8);
    if bytes.len() > max {
        // The kind counts too.
        let framed = |bytes: usize| u32::try_from(9 + bytes).unwrap_or(u32::MAX);
        return Err(DecodeError::FrameTooLarge {
            length: framed(bytes.len()),
            max: framed(max),
        });
    }
    Ok((be_u64(of), bytes.to_vec()))
}

fn binary(kind: u8, header: &[u64], bytes: &[u8]) -> (u8, Vec<u8>) {
    let mut payload = Vec::with_capacity(header.len() * 8 + bytes.len());
    for word in header {
        payload.extend_from_slice(&word.to_be_bytes());
    }
    payload.extend_from_slice(bytes);
    (kind, payload)
}

impl sealed::Sealed for ClientMessage {
    fn from_frame(kind: u8, payload: &[u8]) -> Result<Self, DecodeError> {
        match kind {
            KIND_CONTROL => {
                let (text, tag) = control_tag(payload)?;
                Ok(match tag.as_str() {
                    "hello" => Self::Hello(parse::<Hello>(text)?),
                    "attach" => Self::Attach(parse::<Attach>(text)?),
                    "resume" => Self::Resume(parse::<Resume>(text)?),
                    "detach" => Self::Detach(parse::<Detach>(text)?),
                    "ack" => Self::Ack(parse::<Ack>(text)?),
                    "resize" => Self::Resize(parse::<Resize>(text)?),
                    "focus" => Self::Focus(parse::<Focus>(text)?),
                    "set_display" => Self::SetDisplay(parse::<SetDisplay>(text)?),
                    "request_ownership" => Self::RequestOwnership(parse::<RequestOwnership>(text)?),
                    "watch_terminals" => Self::WatchTerminals(parse::<WatchTerminals>(text)?),
                    "watch_layout" => Self::WatchLayout(parse::<WatchLayout>(text)?),
                    "unwatch_layout" => Self::UnwatchLayout(parse::<UnwatchLayout>(text)?),
                    "mutate_layout" => Self::MutateLayout(parse::<MutateLayout>(text)?),
                    "list_templates" => Self::ListTemplates(parse::<ListTemplates>(text)?),
                    "spawn_terminal" => Self::SpawnTerminal(parse::<SpawnTerminal>(text)?),
                    "space_management" => Self::SpaceManagement(SpaceManagement::decode(text)?),
                    "plugin_management" => Self::PluginManagement(PluginManagement::decode(text)?),
                    "get_panel" => Self::GetPanel(parse::<GetPanel>(text)?),
                    "get_panel_result" => Self::GetPanelResult(parse::<GetPanelResult>(text)?),
                    "get_kind" => Self::GetKind(parse::<GetKind>(text)?),
                    "get_execution_manifest" => {
                        Self::GetExecutionManifest(parse::<GetExecutionManifest>(text)?)
                    }
                    "approve_panel" => Self::ApprovePanel(parse::<ApprovePanel>(text)?),
                    "create_and_place" => Self::CreateAndPlace(parse::<CreateAndPlace>(text)?),
                    "open_file" => Self::OpenFile(parse::<OpenFile>(text)?),
                    "list_files" => Self::ListFiles(parse::<ListFiles>(text)?),
                    "get_file_base" => Self::GetFileBase(parse::<GetFileBase>(text)?),
                    "get_snippet" => Self::GetSnippet(parse::<GetSnippet>(text)?),
                    "list_worktrees" => Self::ListWorktrees(parse::<ListWorktrees>(text)?),
                    "count_worktree" => Self::CountWorktree(parse::<CountWorktree>(text)?),
                    "choose_worktree" => Self::ChooseWorktree(parse::<ChooseWorktree>(text)?),
                    "save_setting" => Self::SaveSetting(parse::<SaveSetting>(text)?),
                    "set_selection" => Self::SetSelection(SetSelection::decode(text)?),
                    "select_detail_row" => {
                        if let Ok(row) = parse::<crate::SelectDetailRow>(text) {
                            row.validate().map_err(|why| bad_json(&why))?;
                            Self::SelectDetailRow(row)
                        } else {
                            let related: crate::SelectRelatedDetail = parse(text)?;
                            related.validate().map_err(|why| bad_json(&why))?;
                            Self::SelectRelatedDetail(related)
                        }
                    }
                    "retire_detail_modal" => {
                        Self::RetireDetailModal(crate::RetireDetailModal::decode(text)?)
                    }
                    "request_page" => Self::RequestPage(RequestPage::decode(text)?),
                    "request_panel_refresh" => {
                        Self::RequestPanelRefresh(RequestPanelRefresh::decode(text)?)
                    }
                    "emit_event" => Self::EmitEvent(EmitEvent::decode(text)?),
                    "report_render" => Self::ReportRender(parse::<ReportRender>(text)?),
                    "close_panel" => Self::ClosePanel(parse::<ClosePanel>(text)?),
                    "pin_panel" => Self::PinPanel(parse::<PinPanel>(text)?),
                    "reopen_panel" => Self::ReopenPanel(parse::<ReopenPanel>(text)?),
                    "end_terminal" => Self::EndTerminal(parse::<EndTerminal>(text)?),
                    "send_prompt" => Self::SendPrompt(parse::<SendPrompt>(text)?),
                    "send_panel_request" => {
                        Self::SendPanelRequest(parse::<SendPanelRequest>(text)?)
                    }
                    "panel_thread_action" => {
                        Self::PanelThreadAction(parse::<PanelThreadAction>(text)?)
                    }
                    "act_on_item" => Self::ActOnItem(parse::<ActOnItem>(text)?),
                    "answer_question" => Self::AnswerQuestion(parse::<AnswerQuestion>(text)?),
                    "save_panel_draft" => Self::SavePanelDraft(parse::<SavePanelDraft>(text)?),
                    "page_version" => Self::PageVersion(parse::<PageVersion>(text)?),
                    "read_page_file" => Self::ReadPageFile(parse::<ReadPageFile>(text)?),
                    "approve_page" => Self::ApprovePage(parse::<ApprovePage>(text)?),
                    "allow_page_changes" => {
                        Self::AllowPageChanges(parse::<AllowPageChanges>(text)?)
                    }
                    "revoke_page" => Self::RevokePage(parse::<RevokePage>(text)?),
                    "load_page_data" => Self::LoadPageData(parse::<LoadPageData>(text)?),
                    "save_page_data" => Self::SavePageData(parse::<SavePageData>(text)?),
                    "page_driven" => Self::PageDriven(parse::<PageDriven>(text)?),
                    "app_used" => Self::AppUsed(parse::<AppUsed>(text)?),
                    "save_app_urls" => Self::SaveAppUrls(parse::<SaveAppUrls>(text)?),
                    "approve_app_url" => Self::ApproveAppUrl(parse::<ApproveAppUrl>(text)?),
                    "start_forward" => Self::StartForward(parse::<StartForward>(text)?),
                    "stop_forward" => Self::StopForward(parse::<StopForward>(text)?),
                    "open_stream" => Self::OpenStream(parse::<OpenStream>(text)?),
                    "stream_room" => Self::StreamRoom(parse::<StreamRoom>(text)?),
                    "streams_arrived" => Self::StreamsArrived(parse::<StreamsArrived>(text)?),
                    "stream_end" => Self::StreamEnd(parse::<StreamEnd>(text)?),
                    "stream_closed" => Self::StreamClosed(parse::<StreamClosed>(text)?),
                    "paste_image" => Self::PasteImage(parse::<PasteImage>(text)?),
                    "remove_terminal" => Self::RemoveTerminal(parse::<RemoveTerminal>(text)?),
                    "rename_terminal" => Self::RenameTerminal(parse::<RenameTerminal>(text)?),
                    "end_subscription" => Self::EndSubscription(parse::<EndSubscription>(text)?),
                    "mcp_open" => Self::McpOpen(parse::<McpOpen>(text)?),
                    "mcp" => Self::Mcp(parse::<Mcp>(text)?),
                    other => return Err(unknown_message_type(other)),
                })
            }
            KIND_INPUT => {
                short(kind, 8, payload)?;
                Ok(Self::Input(Input {
                    attachment: AttachmentId(be_u64(payload)),
                    bytes: payload[8..].to_vec(),
                }))
            }
            KIND_AUTOMATIC_REPLY => {
                short(kind, 24, payload)?;
                Ok(Self::AutomaticReply(AutomaticReply {
                    attachment: AttachmentId(be_u64(payload)),
                    epoch: Epoch(be_u64(&payload[8..])),
                    ownership_generation: OwnershipGeneration(be_u64(&payload[16..])),
                    bytes: payload[24..].to_vec(),
                }))
            }
            KIND_IMAGE_DATA => {
                short(kind, 8, payload)?;
                Ok(Self::ImageData(ImageData {
                    request: RequestId(be_u64(payload)),
                    bytes: payload[8..].to_vec(),
                }))
            }
            KIND_STREAM_DATA => stream_data(payload).map(Self::StreamData),
            KIND_PAGE_DATA => {
                let (request, bytes) = chunk(kind, PAGE_SAVE_PART, payload)?;
                let request = RequestId(request);
                Ok(Self::PageDataPart(PageDataPart { request, bytes }))
            }
            KIND_PAGE_PART => {
                let (run, bytes) = chunk(kind, PAGE_PART_MAX, payload)?;
                Ok(Self::PagePart(PagePart { run, bytes }))
            }
            kind => Err(DecodeError::UnknownKind { kind }),
        }
    }

    fn to_frame(&self) -> Result<(u8, Vec<u8>), EncodeError> {
        match self {
            Self::StreamData(m) => Ok(binary(KIND_STREAM_DATA, &[m.stream], &m.bytes)),
            Self::PageDataPart(m) => Ok(binary(KIND_PAGE_DATA, &[m.request.0], &m.bytes)),
            Self::PagePart(m) => Ok(binary(KIND_PAGE_PART, &[m.run], &m.bytes)),
            Self::ImageData(m) => Ok(binary(KIND_IMAGE_DATA, &[m.request.0], &m.bytes)),
            Self::Input(m) => Ok(binary(KIND_INPUT, &[m.attachment.0], &m.bytes)),
            Self::AutomaticReply(m) => Ok(binary(
                KIND_AUTOMATIC_REPLY,
                &[m.attachment.0, m.epoch.0, m.ownership_generation.0],
                &m.bytes,
            )),
            Self::SetSelection(m) => {
                m.validate().map_err(invalid_shape)?;
                to_json(self)
            }
            Self::SelectDetailRow(m) => {
                m.validate().map_err(invalid_shape)?;
                to_json(self)
            }
            Self::SelectRelatedDetail(m) => {
                m.validate().map_err(invalid_shape)?;
                to_json(self)
            }
            Self::RequestPanelRefresh(m) => {
                m.validate().map_err(invalid_shape)?;
                to_json(self)
            }
            _ => to_json(self),
        }
    }
}

impl sealed::Sealed for DaemonMessage {
    fn from_frame(kind: u8, payload: &[u8]) -> Result<Self, DecodeError> {
        match kind {
            KIND_CONTROL => {
                let (text, tag) = control_tag(payload)?;
                Ok(match tag.as_str() {
                    "welcome" => Self::Welcome(parse::<Welcome>(text)?),
                    "attached" => Self::Attached(parse::<Attached>(text)?),
                    "resumed" => Self::Resumed(parse::<Resumed>(text)?),
                    "gap" => Self::Gap(parse::<Gap>(text)?),
                    "ownership" => Self::Ownership(parse::<Ownership>(text)?),
                    "error" => Self::Error(parse::<ErrorMessage>(text)?),
                    "terminals" => Self::Terminals(parse::<Terminals>(text)?),
                    "layout" => Self::Layout(parse::<Layout>(text)?),
                    "templates" => Self::Templates(parse::<Templates>(text)?),
                    "spawned" => Self::Spawned(parse::<Spawned>(text)?),
                    "panels" => {
                        let panels: Panels = parse(text)?;
                        check_selection_empty(&panels).map_err(|detail| bad_json(&detail))?;
                        Self::Panels(panels)
                    }
                    "panel" => Self::Panel(parse::<Panel>(text)?),
                    "panel_result" => Self::PanelResult(parse::<PanelResult>(text)?),
                    "kind" => Self::Kind(parse::<Kind>(text)?),
                    "panel_result_append" => {
                        Self::PanelResultAppend(parse::<PanelResultAppend>(text)?)
                    }
                    "panel_result_replace" => {
                        Self::PanelResultReplace(parse::<PanelResultReplace>(text)?)
                    }
                    "panel_stream_state" => {
                        Self::PanelStreamState(parse::<PanelStreamState>(text)?)
                    }
                    "execution_manifest" => {
                        Self::ExecutionManifest(parse::<ExecutionManifest>(text)?)
                    }
                    "panel_approved" => Self::PanelApproved(parse::<PanelApproved>(text)?),
                    "panel_created" => Self::PanelCreated(parse::<PanelCreated>(text)?),
                    "files" => Self::Files(parse::<Files>(text)?),
                    "file_base" => Self::FileBase(parse::<FileBase>(text)?),
                    "snippet" => Self::Snippet(parse::<Snippet>(text)?),
                    "worktrees" => Self::Worktrees(parse::<Worktrees>(text)?),
                    "worktree_count" => Self::WorktreeCount(parse::<WorktreeCount>(text)?),
                    "worktree_chosen" => Self::WorktreeChosen(parse::<WorktreeChosen>(text)?),
                    "setting_saved" => Self::SettingSaved(parse::<SettingSaved>(text)?),
                    "selection_set" => Self::SelectionSet(SelectionSet::decode(text)?),
                    "detail_row_selected" => {
                        Self::DetailRowSelected(crate::DetailRowSelected::decode(text)?)
                    }
                    "detail_modal_state" => {
                        Self::DetailModalState(crate::DetailModalState::decode(text)?)
                    }
                    "changes_reviews" => {
                        Self::ChangesReviews(Box::new(parse::<crate::ChangesReviews>(text)?))
                    }
                    "selection_cleared" => Self::SelectionCleared(SelectionCleared::decode(text)?),
                    "page_requested" => Self::PageRequested(PageRequested::decode(text)?),
                    "panel_refresh_requested" => {
                        Self::PanelRefreshRequested(PanelRefreshRequested::decode(text)?)
                    }
                    "event_emitted" => Self::EventEmitted(EventEmitted::decode(text)?),
                    "space_management_result" => {
                        Self::SpaceManagementResult(SpaceManagementResult::decode(text)?)
                    }
                    "plugin_management_result" => {
                        Self::PluginManagementResult(PluginManagementResult::decode(text)?)
                    }
                    "space_plugins" => Self::SpacePlugins(parse::<SpacePlugins>(text)?),
                    "panel_closed" => Self::PanelClosed(parse::<PanelClosed>(text)?),
                    "panel_pinned" => Self::PanelPinned(parse::<PanelPinned>(text)?),
                    "panel_reopened" => Self::PanelReopened(parse::<PanelReopened>(text)?),
                    "terminal_ended" => Self::TerminalEnded(parse::<TerminalEnded>(text)?),
                    "prompt_sent" => Self::PromptSent(parse::<PromptSent>(text)?),
                    "panel_thread_done" => Self::PanelThreadDone(parse::<PanelThreadDone>(text)?),
                    "panel_thread" => Self::PanelThread(parse::<PanelThreadPush>(text)?),
                    "tracker" => Self::Tracker(parse::<Tracker>(text)?),
                    "questions" => Self::Questions(parse::<Questions>(text)?),
                    "item_set" => Self::ItemSet(parse::<ItemSet>(text)?),
                    "question_answered" => Self::QuestionAnswered(parse::<QuestionAnswered>(text)?),
                    "page_files" => Self::PageFiles(parse::<PageFiles>(text)?),
                    "page_problem" => Self::PageProblem(parse::<PageProblem>(text)?),
                    "page_approved" => Self::PageApproved(parse::<PageApproved>(text)?),
                    "page_revoked" => Self::PageRevoked(parse::<PageRevoked>(text)?),
                    "page_data_saved" => Self::PageDataSaved(parse::<PageDataSaved>(text)?),
                    "page_data_arrived" => Self::PageDataArrived(parse::<PageDataArrived>(text)?),
                    "page_changed" => Self::PageChanged(parse::<PageChanged>(text)?),
                    "drive_page" => Self::DrivePage(Box::new(parse::<DrivePage>(text)?)),
                    "stop_page_drive" => Self::StopPageDrive(parse::<StopPageDrive>(text)?),
                    "page_agent_gone" => Self::PageAgentGone(parse::<PageAgentGone>(text)?),
                    "page_part_arrived" => Self::PagePartArrived(parse::<PagePartArrived>(text)?),
                    "app_urls" => Self::AppUrls(parse::<AppUrls>(text)?),
                    "app_urls_saved" => Self::AppUrlsSaved(parse::<AppUrlsSaved>(text)?),
                    "app_url_approved" => Self::AppUrlApproved(parse::<AppUrlApproved>(text)?),
                    "forward_started" => Self::ForwardStarted(parse::<ForwardStarted>(text)?),
                    "forward_ended" => Self::ForwardEnded(parse::<ForwardEnded>(text)?),
                    "stream_opened" => Self::StreamOpened(parse::<StreamOpened>(text)?),
                    "stream_room" => Self::StreamRoom(parse::<StreamRoom>(text)?),
                    "streams_arrived" => Self::StreamsArrived(parse::<StreamsArrived>(text)?),
                    "stream_end" => Self::StreamEnd(parse::<StreamEnd>(text)?),
                    "stream_closed" => Self::StreamClosed(parse::<StreamClosed>(text)?),
                    "image_pasted" => Self::ImagePasted(parse::<ImagePasted>(text)?),
                    "terminal_removed" => Self::TerminalRemoved(parse::<TerminalRemoved>(text)?),
                    "terminal_renamed" => Self::TerminalRenamed(parse::<TerminalRenamed>(text)?),
                    "subscription_ended" => {
                        Self::SubscriptionEnded(parse::<SubscriptionEnded>(text)?)
                    }
                    "mcp_opened" => Self::McpOpened(parse::<McpOpened>(text)?),
                    "mcp" => Self::Mcp(parse::<Mcp>(text)?),
                    "started" => Self::Started(parse::<Started>(text)?),
                    "resized" => Self::Resized(parse::<Resized>(text)?),
                    "facts" => Self::Facts(parse::<Facts>(text)?),
                    "resynced" => Self::Resynced(parse::<Resynced>(text)?),
                    "closed" => Self::Closed(parse::<Closed>(text)?),
                    "lost" => Self::Lost(parse::<Lost>(text)?),
                    other => return Err(unknown_message_type(other)),
                })
            }
            KIND_DATA => {
                short(kind, 24, payload)?;
                Ok(Self::Data(Data {
                    cursor: Cursor {
                        attachment: AttachmentId(be_u64(payload)),
                        epoch: Epoch(be_u64(&payload[8..])),
                        seq: Seq(be_u64(&payload[16..])),
                    },
                    bytes: payload[24..].to_vec(),
                }))
            }
            KIND_PAGE_DATA => {
                short(kind, 24, payload)?;
                Ok(Self::PageData(PageData {
                    request: RequestId(be_u64(payload)),
                    offset: be_u64(&payload[8..]),
                    size: be_u64(&payload[16..]),
                    bytes: payload[24..].to_vec(),
                }))
            }
            KIND_STREAM_DATA => stream_data(payload).map(Self::StreamData),
            kind => Err(DecodeError::UnknownKind { kind }),
        }
    }

    fn to_frame(&self) -> Result<(u8, Vec<u8>), EncodeError> {
        match self {
            Self::Data(m) => {
                return Ok(binary(
                    KIND_DATA,
                    &[m.cursor.attachment.0, m.cursor.epoch.0, m.cursor.seq.0],
                    &m.bytes,
                ));
            }
            Self::StreamData(m) => return Ok(binary(KIND_STREAM_DATA, &[m.stream], &m.bytes)),
            Self::PageData(m) => {
                return Ok(binary(
                    KIND_PAGE_DATA,
                    &[m.request.0, m.offset, m.size],
                    &m.bytes,
                ));
            }
            Self::Panels(m) => {
                check_selection_empty(m).map_err(invalid_shape)?;
                check_later_pages(m).map_err(invalid_shape)?;
            }
            Self::SelectionSet(m) => validate_selection_key(&m.key).map_err(invalid_shape)?,
            Self::DetailRowSelected(m) => validate_selection_key(&m.key).map_err(invalid_shape)?,
            Self::DetailModalState(m) => m.validate().map_err(invalid_shape)?,
            Self::SelectionCleared(m) => validate_selection_key(&m.key).map_err(invalid_shape)?,
            Self::PageRequested(m) => m.validate().map_err(invalid_shape)?,
            _ => {}
        }
        to_json(self)
    }
}

/// The encoder refuses what the decoder would: an announcement lists at most
/// [`LATER_PAGES_MAX`] later pages.
fn check_later_pages(panels: &Panels) -> Result<(), &'static str> {
    if panels.panels.iter().any(|panel| {
        panel
            .plugin
            .as_ref()
            .and_then(|plugin| plugin.announcement.as_ref())
            .is_some_and(|announcement| announcement.later_pages.len() > LATER_PAGES_MAX)
    }) {
        Err("later_pages lists more than 64 pages")
    } else {
        Ok(())
    }
}

fn check_selection_empty(panels: &Panels) -> Result<(), &'static str> {
    if panels.panels.iter().any(|panel| {
        panel
            .plugin
            .as_ref()
            .is_some_and(|plugin| plugin.selection_empty && plugin.announcement.is_some())
    }) {
        Err("a selection-empty panel cannot announce a result")
    } else {
        Ok(())
    }
}
