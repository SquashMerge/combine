//! The live session phase: subscribes to the host's terminals, publishes them as spaces, and
//! runs the writer that the outbound channel feeds.

use std::io::{self, Read, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;

use combine_protocol::{
    read_message, write_message, ClientMessage, DaemonMessage, DecodeError,
    DetailRowSelectedOutcome, ErrorCode, HostId, LayoutSnapshot, PanelResultAppend, Panels,
    Questions, ReadError, RequestId, SelectionSetOutcome, SpacePlugins, WatchTerminals,
};
use serde::Deserialize;

use super::app_urls::AppUrlTraffic;
use super::attachments::Attachments;
use super::outbound::{
    is_private_request, ManagementFailure, Outbound, Outgoing, Registration, RequestKind, SendError,
};
use super::panels::{
    EmitOutcome, PanelReply, PanelTraffic, RefreshOutcome, SelectionOutcome, SessionPanels,
};
use super::spawn::SpawnReply;
use super::supervisor::{SessionEnd, SessionIo, SessionPhase};
use super::terminal_actions::TerminalActionReply;
use super::terminals::{backend_view, space_views};
use super::text::display_text;
use super::web_pages::PageTraffic;

/// Where a host's layout traffic goes, with the panel list that rides the layout watch and the
/// replies to the watched space's end and remove. The methods mirror the layout and panel methods of [`HostEvents`](super::supervisor::HostEvents).
pub trait LayoutSink: Send + Sync {
    fn session_panels(&self, host_id: &HostId, _native_session: u64, event: SessionPanels) {
        match event {
            SessionPanels::List(list) => self.panels(host_id, list),
            SessionPanels::Reply(reply) => self.panel_reply(host_id, reply),
            SessionPanels::Append(append) => self.panel_result_append(host_id, &append),
            SessionPanels::SelectionReply { .. }
            | SessionPanels::SelectionCleared(_)
            | SessionPanels::Reviews(_)
            | SessionPanels::DetailSelection { .. }
            | SessionPanels::Detail(_)
            | SessionPanels::Replace(_)
            | SessionPanels::StreamState(_)
            | SessionPanels::Thread(_) => {}
        }
    }
    fn layout(&self, host_id: &HostId, request: Option<RequestId>, snapshot: LayoutSnapshot);
    fn layout_error(&self, host_id: &HostId, request: RequestId, code: ErrorCode, message: String);
    fn layout_disconnected(&self, host_id: &HostId);
    fn panels(&self, _host_id: &HostId, _panels: Panels) {}
    fn space_plugins(&self, _host_id: &HostId, _plugins: SpacePlugins) {}
    fn panel_reply(&self, _host_id: &HostId, _reply: PanelReply) {}
    fn terminal_action_reply(&self, _host_id: &HostId, _reply: TerminalActionReply) {}
    /// What the host says of its web pages, in order. The registration's lock isn't held.
    fn page_traffic(&self, _host_id: &HostId, _native_session: u64, _traffic: PageTraffic) {}
    fn app_urls(&self, _host_id: &HostId, _native_session: u64, _traffic: AppUrlTraffic) {}
    fn panel_result_append(&self, _host_id: &HostId, _append: &PanelResultAppend) {}
}

pub struct LivePhase {
    outbound: Arc<Outbound>,
    attachments: Arc<Attachments>,
    opened: Option<Opened>,
}

/// The session's registered outbound slot, with `watch_terminals` queued first on it.
struct Opened {
    tx: Sender<Outgoing>,
    rx: Receiver<Outgoing>,
    registration: Registration,
    watch: Result<RequestId, SendError>,
}

impl LivePhase {
    pub fn new(outbound: Arc<Outbound>, attachments: Arc<Attachments>) -> Self {
        LivePhase {
            outbound,
            attachments,
            opened: None,
        }
    }

    /// Registers the host's slot and queues `watch_terminals`. Anything sent from now on waits
    /// in the channel until the writer starts.
    fn open(&self, host_id: &HostId) -> Opened {
        let (tx, rx) = mpsc::channel();
        let registration = self.outbound.register(host_id, tx.clone());
        let watch = self
            .outbound
            .send(host_id, RequestKind::Terminals, |request| {
                ClientMessage::WatchTerminals(WatchTerminals { request })
            });
        Opened {
            tx,
            rx,
            registration,
            watch,
        }
    }
}

/// Which requests a management reply can answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManagementKind {
    Space,
    Plugin,
}

/// Keep the JSON payload of a control frame until the wire decoder has accepted it. A rejected
/// management body can still have an unambiguous request header. The normal codec owns frame
/// lengths, allocation bounds and decoding for both control and terminal traffic.
struct ControlCapture<'a> {
    reader: &'a mut (dyn Read + Send),
    length_left: usize,
    kind: Option<u8>,
    payload: Vec<u8>,
}

impl<'a> ControlCapture<'a> {
    fn new(reader: &'a mut (dyn Read + Send)) -> Self {
        Self {
            reader,
            length_left: 4,
            kind: None,
            payload: Vec::new(),
        }
    }

    /// `None` means this is not recognizably a management receipt. A receipt's request is
    /// `None` when it has no usable correlation (including a duplicate request field).
    fn malformed_management(&self) -> Option<(ManagementKind, Option<RequestId>)> {
        #[derive(Deserialize)]
        struct Tag {
            #[serde(rename = "type")]
            kind: String,
        }
        #[derive(Deserialize)]
        struct Header {
            request: RequestId,
        }
        if self
            .payload
            .iter()
            .find(|byte| !byte.is_ascii_whitespace())
            .is_none_or(|byte| *byte != b'{')
        {
            return None;
        }
        let tag: Tag = serde_json::from_slice(&self.payload).ok()?;
        let kind = match tag.kind.as_str() {
            "space_management_result" => ManagementKind::Space,
            "plugin_management_result" => ManagementKind::Plugin,
            _ => return None,
        };
        let header = serde_json::from_slice::<Header>(&self.payload).ok();
        Some((kind, header.map(|header| header.request)))
    }
}

impl Read for ControlCapture<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.reader.read(buf)?;
        let skip = n.min(self.length_left);
        self.length_left -= skip;
        let mut bytes = &buf[skip..n];
        if self.kind.is_none() {
            if let Some((&kind, body)) = bytes.split_first() {
                self.kind = Some(kind);
                bytes = body;
            }
        }
        if self.kind == Some(1) {
            self.payload.extend_from_slice(bytes);
        }
        Ok(n)
    }
}

/// Writes queued messages until `Stop` or a write error. A batch's messages go out back to back,
/// and the batch, with any image budget it holds, is dropped once they are written and flushed.
/// A failed write can leave the reader alive. Discard unsent draw owners, and close the
/// link if any of the discarded work was required to retire a detail modal.
fn writer_loop(
    writer: &mut (dyn Write + Send),
    rx: Receiver<Outgoing>,
    registration: &Registration,
) {
    while let Ok(outgoing) = rx.recv() {
        let written = match &outgoing {
            Outgoing::Message(message) => write_message(&mut *writer, message).is_ok(),
            Outgoing::Batch(batch) => batch
                .messages()
                .iter()
                .all(|message| write_message(&mut *writer, message).is_ok()),
            Outgoing::Receipts => registration
                .take_receipts()
                .iter()
                .all(|message| write_message(&mut *writer, message).is_ok()),
            Outgoing::Stop => return,
        };
        if !written || writer.flush().is_err() {
            if registration.discard_failed_writes(outgoing, rx) {
                registration.close_link();
            }
            return;
        }
    }
}

impl SessionPhase for LivePhase {
    fn prepare(&mut self, host_id: &HostId) {
        self.opened = Some(self.open(host_id));
    }

    fn run(&mut self, io: SessionIo<'_>) -> SessionEnd {
        let SessionIo {
            host_id,
            reader,
            writer,
            close_link,
            end_writes,
            events,
        } = io;
        let Opened {
            tx,
            rx,
            registration,
            watch,
        } = match self.opened.take() {
            Some(opened) => opened,
            None => self.open(host_id),
        };
        registration.bind_closer(close_link);
        // Panel streams stay disconnected until the first `terminals` reply names the daemon's
        // backend instance: a pinned panel must not attach or resume before it knows the
        // session's instance, whatever the registry still shows from the last session.
        let mut session: Option<u64> = None;
        // The daemon sends its Tracker before the first `terminals`, or has no items.
        let mut tracked = false;
        // And so for the questions that wait.
        let mut asked = false;
        // Whether the pages were told that the host answers.
        let mut answers = false;
        let native_session = registration.generation();
        // Only while this session is the host's: a replaced one still reads what was on its way.
        let page_traffic = |traffic| {
            registration.notify(|| events.page_traffic(host_id, native_session, traffic));
        };
        let app_urls = |traffic| {
            registration.notify(|| events.app_urls(host_id, native_session, traffic));
        };
        // Not under the registry's lock, which the answers to them take. The ways tell by the number
        // that they are of a session before.
        let streams = |traffic| events.app_urls(host_id, native_session, traffic);
        let management_reply = |reply| events.management_reply(reply);
        let plugin_reply = |reply| events.plugin_management_reply(reply);
        let panel_reply = |reply| {
            registration.notify(|| {
                events.session_panels(host_id, native_session, SessionPanels::Reply(reply));
            })
        };
        let notify_detail = |delivery| {
            if let Some(delivery) = delivery {
                events.session_panels(host_id, native_session, SessionPanels::Detail(delivery));
            }
        };
        let selection_reply =
            |request, identity: Option<(&str, &str, bool)>, outcome, detail_outcome| {
                if let Some((pending, admission)) =
                    registration.take_selection_reply(request, identity, detail_outcome)
                {
                    let event = if pending.detail {
                        SessionPanels::DetailSelection {
                            pending,
                            outcome,
                            admission,
                        }
                    } else {
                        SessionPanels::SelectionReply { pending, outcome }
                    };
                    events.session_panels(host_id, native_session, event);
                }
            };
        thread::scope(|scope| {
            let writer_registration = &registration;
            let writer_thread = scope.spawn(move || writer_loop(writer, rx, writer_registration));
            let end = if watch.is_err() {
                SessionEnd::Io("the writer stopped".to_string())
            } else {
                loop {
                    let mut frame = ControlCapture::new(reader);
                    let message = match read_message::<DaemonMessage, _>(&mut frame) {
                        Ok(None) => break SessionEnd::Closed,
                        Ok(Some(message)) => message,
                        Err(ReadError::Io(e)) => break SessionEnd::Io(e.to_string()),
                        Err(ReadError::Decode(e @ DecodeError::BadJson { .. })) => {
                            let Some((kind, request)) = frame.malformed_management() else {
                                break SessionEnd::Protocol(e.to_string());
                            };
                            match (kind, request) {
                                (ManagementKind::Space, Some(request)) => {
                                    let failed = || Err(ManagementFailure::MalformedReply);
                                    registration.management_reply(
                                        request,
                                        failed,
                                        management_reply,
                                    );
                                }
                                (ManagementKind::Plugin, Some(request)) => {
                                    let failed = || Err(ManagementFailure::MalformedReply);
                                    registration.plugin_reply(request, failed, plugin_reply);
                                }
                                (_, None) => {}
                            }
                            continue;
                        }
                        Err(ReadError::Decode(e)) => break SessionEnd::Protocol(e.to_string()),
                    };
                    let result_for = registration.result_answered(&message);
                    let message = match PanelTraffic::classify(message) {
                        PanelTraffic::Detail(reply) => {
                            notify_detail(registration.detail_reply(reply));
                            continue;
                        }
                        PanelTraffic::Ordinary(message) => message,
                    };
                    if let DaemonMessage::Error(error) = &message {
                        if error.request.is_some_and(|request| {
                            let failed = || ManagementFailure::Daemon {
                                code: error.code,
                                message: display_text(error.trimmed_message()),
                            };
                            error.attachment.is_none()
                                && (registration.management_reply(
                                    request,
                                    || Err(failed()),
                                    management_reply,
                                ) || registration.plugin_reply(
                                    request,
                                    || Err(failed()),
                                    plugin_reply,
                                ))
                        }) {
                            continue;
                        }
                        if let Some(request) = error.request.filter(|id| is_private_request(*id)) {
                            notify_detail(registration.detail_error(
                                request,
                                error.code,
                                display_text(error.trimmed_message()),
                            ));
                            continue;
                        }
                    }
                    let Some(message) = self.attachments.route(&self.outbound, host_id, message)
                    else {
                        continue;
                    };
                    match message {
                        DaemonMessage::Terminals(list) => {
                            notify_detail(registration.watch_spaces(&list.spaces));
                            if !tracked {
                                tracked = true;
                                events.tracker(host_id, Some(Vec::new()));
                            }
                            if !asked {
                                asked = true;
                                events.questions(host_id, Questions::default());
                            }
                            let instance = list.backend.instance.clone();
                            match (session, instance) {
                                (None, instance) => {
                                    session =
                                        Some(self.attachments.session_started(host_id, instance));
                                }
                                // The first list was refused, so the session started with no
                                // instance: this one supplies it, without a restart.
                                (Some(started), Some(instance)) => {
                                    self.attachments
                                        .instance_learned(host_id, started, instance);
                                }
                                (Some(_), None) => {}
                            }
                            events.spaces(
                                host_id,
                                space_views(host_id, &list),
                                backend_view(&list),
                            );
                            if !answers {
                                answers = true;
                                page_traffic(PageTraffic::Connected);
                                app_urls(AppUrlTraffic::Connected);
                            }
                        }
                        DaemonMessage::Layout(reply) => {
                            if let Some(request) = reply.request {
                                notify_detail(
                                    registration.watch_answer(request, &reply.layout.space),
                                );
                            }
                            events.layout(host_id, reply.request, reply.layout);
                        }
                        DaemonMessage::Panels(panels) => {
                            registration.notify(|| {
                                events.session_panels(
                                    host_id,
                                    native_session,
                                    SessionPanels::List(panels),
                                )
                            });
                        }
                        DaemonMessage::SpacePlugins(plugins) => {
                            registration.notify(|| events.space_plugins(host_id, plugins));
                        }
                        DaemonMessage::SpaceManagementResult(receipt) => {
                            registration.management_reply(
                                receipt.request,
                                || Ok(receipt.result),
                                management_reply,
                            );
                        }
                        DaemonMessage::PluginManagementResult(receipt) => {
                            registration.plugin_reply(
                                receipt.request,
                                || Ok(receipt.result),
                                plugin_reply,
                            );
                        }
                        DaemonMessage::Panel(panel) => {
                            panel_reply(PanelReply::Panel(panel));
                        }
                        DaemonMessage::PanelResult(result) => {
                            if result_for == Some(RequestKind::Page) {
                                page_traffic(PageTraffic::Result(Box::new(result)));
                            } else {
                                panel_reply(PanelReply::Result(result));
                            }
                        }
                        DaemonMessage::Kind(kind) => {
                            panel_reply(PanelReply::Kind(kind));
                        }
                        DaemonMessage::PageRequested(reply) => {
                            panel_reply(PanelReply::PageRequested(reply));
                        }
                        DaemonMessage::PanelThreadDone(done) => {
                            panel_reply(PanelReply::ThreadDone(done));
                        }
                        DaemonMessage::PanelThread(push) => {
                            registration.notify(|| {
                                events.session_panels(
                                    host_id,
                                    native_session,
                                    SessionPanels::Thread(push),
                                )
                            });
                        }
                        DaemonMessage::PanelRefreshRequested(reply) => {
                            let kind = self.outbound.kind_of(host_id, reply.request);
                            if kind == Some(RequestKind::Page) {
                                page_traffic(PageTraffic::Decided(reply.request));
                                continue;
                            }
                            registration.refresh_reply(
                                reply.request,
                                Some((&reply.space, &reply.panel)),
                                |pending| {
                                    events.session_panels(
                                        host_id,
                                        native_session,
                                        SessionPanels::Reply(PanelReply::Refresh {
                                            pending,
                                            outcome: RefreshOutcome::Semantic(reply.outcome),
                                        }),
                                    );
                                },
                            );
                        }
                        DaemonMessage::EventEmitted(reply) => {
                            registration.emit_reply(reply.request, Some(&reply.space), |pending| {
                                events.session_panels(
                                    host_id,
                                    native_session,
                                    SessionPanels::Reply(PanelReply::Emit {
                                        pending,
                                        outcome: EmitOutcome::Appended(reply.cursor),
                                    }),
                                );
                            });
                        }
                        DaemonMessage::PanelResultAppend(append) => {
                            registration.notify(|| {
                                events.session_panels(
                                    host_id,
                                    native_session,
                                    SessionPanels::Append(append),
                                )
                            });
                        }
                        DaemonMessage::PanelResultReplace(replace) => {
                            registration.notify(|| {
                                events.session_panels(
                                    host_id,
                                    native_session,
                                    SessionPanels::Replace(replace),
                                )
                            });
                        }
                        DaemonMessage::PanelStreamState(state) => {
                            registration.notify(|| {
                                events.session_panels(
                                    host_id,
                                    native_session,
                                    SessionPanels::StreamState(state),
                                )
                            });
                        }
                        DaemonMessage::SelectionSet(reply) => {
                            selection_reply(
                                reply.request,
                                Some((&reply.space, &reply.key, false)),
                                SelectionOutcome::Semantic(reply.outcome),
                                None,
                            );
                        }
                        DaemonMessage::DetailRowSelected(reply) => {
                            let (outcome, detail) = match reply.outcome {
                                DetailRowSelectedOutcome::Applied {
                                    value,
                                    detail_outcome,
                                } => (SelectionSetOutcome::Applied { value }, Some(detail_outcome)),
                                DetailRowSelectedOutcome::Ignored {
                                    value,
                                    detail_outcome,
                                } => (SelectionSetOutcome::Ignored { value }, Some(detail_outcome)),
                                DetailRowSelectedOutcome::Refused { code, message } => {
                                    (SelectionSetOutcome::Refused { code, message }, None)
                                }
                            };
                            selection_reply(
                                reply.request,
                                Some((&reply.space, &reply.key, true)),
                                SelectionOutcome::Semantic(outcome),
                                detail,
                            );
                        }
                        DaemonMessage::DetailModalState(snapshot) => {
                            notify_detail(registration.detail_state(snapshot));
                        }
                        DaemonMessage::SelectionCleared(clear) => {
                            registration.notify(|| {
                                events.session_panels(
                                    host_id,
                                    native_session,
                                    SessionPanels::SelectionCleared(clear),
                                )
                            });
                        }
                        DaemonMessage::ChangesReviews(reviews) => {
                            registration.notify(|| {
                                events.session_panels(
                                    host_id,
                                    native_session,
                                    SessionPanels::Reviews(reviews),
                                )
                            });
                        }
                        DaemonMessage::ExecutionManifest(manifest) => {
                            panel_reply(PanelReply::Manifest(manifest));
                        }
                        DaemonMessage::PanelApproved(approved) => {
                            panel_reply(PanelReply::Approved(approved));
                        }
                        DaemonMessage::PanelClosed(closed) => {
                            panel_reply(PanelReply::Closed(closed));
                        }
                        DaemonMessage::PanelPinned(pinned) => {
                            panel_reply(PanelReply::Pinned(pinned));
                        }
                        DaemonMessage::PanelReopened(reopened) => {
                            panel_reply(PanelReply::Reopened(reopened));
                        }
                        DaemonMessage::PanelCreated(created) => {
                            panel_reply(PanelReply::Created(created));
                        }
                        DaemonMessage::Files(files) => {
                            panel_reply(PanelReply::Files(files));
                        }
                        DaemonMessage::FileBase(found) => {
                            panel_reply(PanelReply::FileBase(found));
                        }
                        DaemonMessage::Snippet(found) => {
                            panel_reply(PanelReply::Snippet(found));
                        }
                        DaemonMessage::Worktrees(found) => {
                            panel_reply(PanelReply::Worktrees(found));
                        }
                        DaemonMessage::WorktreeCount(count) => {
                            panel_reply(PanelReply::WorktreeCount(count));
                        }
                        DaemonMessage::WorktreeChosen(chosen) => {
                            panel_reply(PanelReply::WorktreeChosen(chosen));
                        }
                        DaemonMessage::SettingSaved(saved) => {
                            panel_reply(PanelReply::SettingSaved(saved));
                        }
                        DaemonMessage::AppUrls(list) => app_urls(AppUrlTraffic::List(list)),
                        DaemonMessage::AppUrlsSaved(saved) => app_urls(AppUrlTraffic::Saved {
                            request: saved.request,
                            approved: saved.approved,
                        }),
                        DaemonMessage::AppUrlApproved(approved) => {
                            app_urls(AppUrlTraffic::Approved(approved.request));
                        }
                        DaemonMessage::ForwardStarted(started) => {
                            app_urls(AppUrlTraffic::ForwardStarted(started.request));
                        }
                        DaemonMessage::ForwardEnded(ended) => {
                            app_urls(AppUrlTraffic::ForwardEnded(ended));
                        }
                        DaemonMessage::StreamData(data) => streams(AppUrlTraffic::Data(data)),
                        DaemonMessage::StreamRoom(room) => streams(AppUrlTraffic::Room(room)),
                        DaemonMessage::StreamsArrived(arrived) => {
                            streams(AppUrlTraffic::Arrived(arrived.bytes));
                        }
                        DaemonMessage::StreamEnd(end) => {
                            streams(AppUrlTraffic::ProgramEnded(end.stream));
                        }
                        DaemonMessage::StreamClosed(closed) => {
                            streams(AppUrlTraffic::Closed(closed));
                        }
                        DaemonMessage::PageChanged(change) => {
                            page_traffic(PageTraffic::Changed(change));
                        }
                        DaemonMessage::DrivePage(ask) => page_traffic(PageTraffic::Drive(*ask)),
                        DaemonMessage::StopPageDrive(stop) => {
                            page_traffic(PageTraffic::StopDrive(stop.run));
                        }
                        DaemonMessage::PageAgentGone(gone) => {
                            page_traffic(PageTraffic::AgentGone(gone.agent));
                        }
                        DaemonMessage::PagePartArrived(arrived) => {
                            page_traffic(PageTraffic::PartArrived(arrived.run));
                        }
                        DaemonMessage::PageFiles(files) => {
                            page_traffic(PageTraffic::Files(files));
                        }
                        DaemonMessage::PageProblem(problem) => {
                            page_traffic(PageTraffic::Problem(problem));
                        }
                        DaemonMessage::PageData(data) => {
                            page_traffic(PageTraffic::Data(data));
                        }
                        DaemonMessage::PageApproved(approved) => {
                            page_traffic(PageTraffic::Decided(approved.request));
                        }
                        DaemonMessage::PageRevoked(revoked) => {
                            page_traffic(PageTraffic::Decided(revoked.request));
                        }
                        DaemonMessage::PageDataSaved(saved) => {
                            page_traffic(PageTraffic::Decided(saved.request));
                        }
                        DaemonMessage::PageDataArrived(arrived) => {
                            page_traffic(PageTraffic::Arrived(arrived.request));
                        }
                        DaemonMessage::TerminalEnded(ended) => {
                            events
                                .terminal_action_reply(host_id, TerminalActionReply::Ended(ended));
                        }
                        DaemonMessage::TerminalRemoved(removed) => {
                            events.terminal_action_reply(
                                host_id,
                                TerminalActionReply::Removed(removed),
                            );
                        }
                        DaemonMessage::TerminalRenamed(renamed) => {
                            events.terminal_action_reply(
                                host_id,
                                TerminalActionReply::Renamed(renamed),
                            );
                        }
                        DaemonMessage::PromptSent(sent) => {
                            events.terminal_action_reply(
                                host_id,
                                TerminalActionReply::PromptSent(sent),
                            );
                        }
                        DaemonMessage::ImagePasted(pasted) => {
                            events.terminal_action_reply(
                                host_id,
                                TerminalActionReply::ImagePasted(pasted),
                            );
                        }
                        DaemonMessage::SubscriptionEnded(ended) => {
                            events.terminal_action_reply(
                                host_id,
                                TerminalActionReply::SubscriptionEnded(ended),
                            );
                        }
                        DaemonMessage::Tracker(tracker) => {
                            tracked = true;
                            events.tracker(host_id, tracker.items);
                        }
                        DaemonMessage::Questions(questions) => {
                            asked = true;
                            events.questions(host_id, questions);
                        }
                        DaemonMessage::ItemSet(set) => {
                            events
                                .terminal_action_reply(host_id, TerminalActionReply::ItemSet(set));
                        }
                        DaemonMessage::QuestionAnswered(answered) => {
                            events.terminal_action_reply(
                                host_id,
                                TerminalActionReply::QuestionAnswered(answered),
                            );
                        }
                        DaemonMessage::Templates(templates) => {
                            events.spawn_reply(host_id, SpawnReply::Templates(templates));
                        }
                        DaemonMessage::Spawned(spawned) => {
                            events.spawn_reply(host_id, SpawnReply::Spawned(spawned));
                        }
                        DaemonMessage::Error(error) => {
                            if let Some(request) = error.request {
                                if registration.emit_reply(request, None, |pending| {
                                    events.session_panels(
                                        host_id,
                                        native_session,
                                        SessionPanels::Reply(PanelReply::Emit {
                                            pending,
                                            outcome: EmitOutcome::Error {
                                                code: error.code,
                                                message: display_text(error.trimmed_message()),
                                            },
                                        }),
                                    );
                                }) {
                                    continue;
                                }
                                if registration.refresh_reply(request, None, |pending| {
                                    events.session_panels(
                                        host_id,
                                        native_session,
                                        SessionPanels::Reply(PanelReply::Refresh {
                                            pending,
                                            outcome: RefreshOutcome::Error {
                                                code: error.code,
                                                message: display_text(error.trimmed_message()),
                                            },
                                        }),
                                    );
                                }) {
                                    continue;
                                }
                                selection_reply(
                                    request,
                                    None,
                                    SelectionOutcome::Unavailable {
                                        code: error.code,
                                        message: display_text(error.trimmed_message()),
                                    },
                                    None,
                                );
                                if registration.watch_refused(request) {
                                    events.layout_error(
                                        host_id,
                                        request,
                                        error.code,
                                        display_text(error.trimmed_message()),
                                    );
                                    continue;
                                }
                                let of = || self.outbound.kind_of(host_id, request);
                                match result_for.or_else(of) {
                                    Some(RequestKind::Layout) => events.layout_error(
                                        host_id,
                                        request,
                                        error.code,
                                        display_text(error.trimmed_message()),
                                    ),
                                    Some(RequestKind::Panel) => panel_reply(PanelReply::Error {
                                        request,
                                        code: error.code,
                                        message: display_text(error.trimmed_message()),
                                    }),
                                    Some(RequestKind::TerminalAction) => events
                                        .terminal_action_reply(
                                            host_id,
                                            TerminalActionReply::Error {
                                                request,
                                                code: error.code,
                                                message: display_text(error.trimmed_message()),
                                            },
                                        ),
                                    Some(RequestKind::AppUrl) => app_urls(AppUrlTraffic::Error {
                                        request,
                                        code: error.code,
                                        message: display_text(error.trimmed_message()),
                                    }),
                                    Some(RequestKind::Page) => page_traffic(PageTraffic::Error {
                                        request,
                                        code: error.code,
                                        message: display_text(error.trimmed_message()),
                                    }),
                                    Some(RequestKind::Spawn) => events.spawn_reply(
                                        host_id,
                                        SpawnReply::Error {
                                            request,
                                            code: error.code,
                                            message: display_text(error.trimmed_message()),
                                        },
                                    ),
                                    // The list can't be had, so no instance is known; panels
                                    // that follow the active terminal may still attach.
                                    Some(RequestKind::Terminals) => {
                                        if session.is_none() {
                                            session = Some(
                                                self.attachments.session_started(host_id, None),
                                            );
                                        }
                                    }
                                    Some(
                                        RequestKind::Attach
                                        | RequestKind::Resume
                                        | RequestKind::Selection,
                                    )
                                    | None => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
            };
            if let Some(session) = session {
                self.attachments.session_ended_by(host_id, session);
            }
            registration.retire_session(
                || {
                    events.layout_disconnected(host_id);
                    events.session_panels(
                        host_id,
                        native_session,
                        SessionPanels::Reply(PanelReply::Disconnected),
                    );
                },
                management_reply,
                plugin_reply,
            );
            if answers {
                // Also of a session that was replaced: the pages tell by its number, and must hear
                // it when the one in its place never answers.
                events.page_traffic(host_id, native_session, PageTraffic::Disconnected);
                events.app_urls(host_id, native_session, AppUrlTraffic::Disconnected);
            }
            events.spawn_reply(host_id, SpawnReply::Disconnected);
            events.terminal_action_reply(host_id, TerminalActionReply::Disconnected);
            // The reads are over, so nothing the writer still holds will be answered. End the
            // link's writes first: a peer that has shut down but keeps its end open drains
            // nothing, and on macOS a write to it would block the join for ever (#142).
            end_writes();
            let _ = tx.send(Outgoing::Stop);
            let _ = writer_thread.join();
            end
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::net::Shutdown;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use combine_protocol::{
        Ack, AttachRequestOptions, Attached, AttachmentId, BackendGeneration, BackendInfo,
        CloseReason, Closed, Cursor, Data, Display, Epoch, ErrorCode, ErrorMessage, Fidelity, Gap,
        HostId, Layout, LayoutNode, LayoutSnapshot, LayoutTab, ListTemplates, MutateLayout,
        RequestId, Seq, SpaceInfo, SpaceKind, Spawned, Started, TemplateInfo, Templates, TermId,
        Terminals, WatchLayout,
    };
    use combine_protocol::{
        CreatedBy, ExecutionManifest, GetKind, GetPanel, Kind, KindDefinition, Panel,
        PanelApproved, PanelClosed, PanelLifetime, PanelPinned, PanelReopened, PanelResult,
        PanelResultAppend, PanelResultReplace, PanelState, PanelStreamState, PanelSummary,
        RecordsJson, Renderer, ResultDescriptor, ResultJson,
    };
    use combine_protocol::{
        FileBase, FileBaseResult, Files, PanelCreated, SettingSaved, SettingsListing, SettingsState,
    };

    use super::super::attachments::StreamId;
    use super::super::link::{ticking_reader, Connector, Link};
    use super::super::local::{LocalSocketConnector, SocketGuardEnv};
    use super::super::model::{
        BackendView, ConfigStatus, ConnectionState, DecimalU64, HostView, SpaceView,
    };
    use super::super::outbound::SendError;
    use super::super::registry::HostRegistry;
    use super::super::spawn::SpawnSink;
    use super::super::ssh::SshConnector;
    use super::super::supervisor::HostEvents;
    use super::super::testing::{
        host_id, recv, write_fake_ssh, Delivered, LayoutEvent, RecordingEvents,
        RecordingLayoutSink, RecordingSpawnSink, RecordingTerminalSink, ShortTempDir, HOST_A, WAIT,
    };
    use super::*;
    use combine_protocol::{AgentInfo, AgentKind, AgentState, TerminalInfo, TerminalState};
    use combine_protocol::{
        EndTerminal, ImagePasted, PromptOutcome, PromptSent, TerminalEnded, TerminalRemoved,
    };

    struct Rig {
        outbound: Arc<Outbound>,
        attachments: Arc<Attachments>,
        terminals: Arc<RecordingTerminalSink>,
        daemon: UnixStream,
        ended: mpsc::Receiver<SessionEnd>,
    }

    fn watch_request(message: ClientMessage) -> RequestId {
        match message {
            ClientMessage::WatchTerminals(w) => w.request,
            other => panic!("expected watch_terminals, got {other:?}"),
        }
    }

    fn read_client(daemon: &mut UnixStream) -> ClientMessage {
        read_message::<ClientMessage, _>(daemon)
            .expect("read")
            .expect("a message")
    }

    fn start(events: Arc<dyn HostEvents>) -> Rig {
        let terminals = RecordingTerminalSink::new();
        let attachments = Arc::new(Attachments::new(terminals.clone()));
        start_on(
            events,
            Arc::new(Outbound::default()),
            attachments,
            terminals,
        )
    }

    /// Starts a session over the given shared state, as a reconnect or a second session would.
    fn start_on(
        events: Arc<dyn HostEvents>,
        outbound: Arc<Outbound>,
        attachments: Arc<Attachments>,
        terminals: Arc<RecordingTerminalSink>,
    ) -> Rig {
        start_on_with_writer(events, outbound, attachments, terminals, |socket| socket)
    }

    fn start_on_with_writer<W: Write + Send>(
        events: Arc<dyn HostEvents>,
        outbound: Arc<Outbound>,
        attachments: Arc<Attachments>,
        terminals: Arc<RecordingTerminalSink>,
        wrap_writer: impl FnOnce(UnixStream) -> W + Send + 'static,
    ) -> Rig {
        let (client, daemon) = UnixStream::pair().expect("socket pair");
        daemon.set_read_timeout(Some(WAIT)).expect("read timeout");
        let (done, ended) = mpsc::channel();
        let mut phase = LivePhase::new(Arc::clone(&outbound), Arc::clone(&attachments));
        thread::spawn(move || {
            let id = host_id(HOST_A);
            // As a local socket link reads: a plain read can miss the wake-up of the daemon's
            // shutdown on macOS and sleep on (#82, #142).
            let mut reader = client.try_clone().and_then(ticking_reader).expect("clone");
            let write_half = client.try_clone().expect("clone");
            let both = client.try_clone().expect("clone");
            let mut writer = wrap_writer(client);
            let end = phase.run(SessionIo {
                host_id: &id,
                reader: &mut reader,
                writer: &mut writer,
                close_link: Arc::new(move || {
                    let _ = both.shutdown(Shutdown::Both);
                }),
                end_writes: &move || {
                    let _ = write_half.shutdown(Shutdown::Write);
                },
                events: &*events,
            });
            // On macOS, shutdown can yield EOF at the peer before peer writes fail.
            drop(reader);
            drop(writer);
            let _ = done.send(end);
        });
        Rig {
            outbound,
            attachments,
            terminals,
            daemon,
            ended,
        }
    }

    fn list() -> Terminals {
        Terminals {
            request: Some(RequestId(1)),
            terminals: Vec::new(),
            spaces: vec![SpaceInfo {
                id: "/work".to_string(),
                kind: SpaceKind::Folder,
                terminals: Vec::<TermId>::new(),
                name: "work".to_string(),
                sessions: Vec::new(),
            }],
            backend: BackendInfo {
                id: "herdr-core".to_string(),
                instance: None,
                version: None,
            },
            daemon_version: None,
        }
    }

    /// Waits for every descriptor of the session's end of the socket to close. On macOS a
    /// shutdown gives the peer EOF, but its writes keep succeeding until the last descriptor
    /// of the other end is closed, and a descriptor can briefly outlive the session: std sets
    /// close-on-exec only after `socketpair`, so a fake ssh another test spawns in that window
    /// keeps a copy until it exits. A descriptor that stays open still fails the test.
    fn assert_peer_closed(daemon: &mut UnixStream, what: &str) {
        let deadline = Instant::now() + WAIT;
        while daemon.write_all(b"x").is_ok() {
            assert!(Instant::now() < deadline, "{what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn end_session(rig: Rig) -> SessionEnd {
        rig.daemon.shutdown(Shutdown::Both).expect("close");
        rig.ended
            .recv_timeout(WAIT)
            .expect("the session ends and joins its writer")
    }

    struct ScopedEvents(mpsc::Sender<(HostId, u64, SessionPanels)>);

    impl HostEvents for ScopedEvents {
        fn connection(&self, _: &str, _: ConnectionState) {}
        fn host_id(&self, _: &str, _: &HostId) {}
        fn spaces(&self, _: &HostId, _: Vec<SpaceView>, _: BackendView) {}
        fn session_panels(&self, host: &HostId, native_session: u64, event: SessionPanels) {
            self.0.send((host.clone(), native_session, event)).unwrap();
        }
    }

    fn selection_request(request: RequestId) -> combine_protocol::SetSelection {
        combine_protocol::SetSelection {
            request,
            space: "/background".into(),
            key: "selected_issue".into(),
            value: combine_protocol::SelectionJson::new(r#"{"id":18446744073709551615}"#.into())
                .unwrap(),
            reason: combine_protocol::SelectionReason::Restore,
            expected: None,
            chosen_in: None,
        }
    }

    #[test]
    fn selection_early_reply_operational_error_and_background_clear_share_read_order() {
        let (tx, rx) = mpsc::channel();
        let mut rig = start(Arc::new(ScopedEvents(tx)));
        read_client(&mut rig.daemon);
        let host = host_id(HOST_A);
        // No panels watch or list is needed for native registration authority.
        let request = rig
            .outbound
            .send_selection(&host, 1, "restore-1".into(), selection_request)
            .unwrap();
        assert_eq!(
            read_client(&mut rig.daemon),
            ClientMessage::SetSelection(selection_request(request))
        );
        let reply = DaemonMessage::SelectionSet(combine_protocol::SelectionSet {
            request,
            space: "/background".into(),
            key: "selected_issue".into(),
            outcome: combine_protocol::SelectionSetOutcome::Applied {
                value: selection_request(request).value,
            },
        });
        write_message(&mut rig.daemon, &reply).unwrap();
        write_message(&mut rig.daemon, &reply).unwrap();
        let request = rig
            .outbound
            .send_selection(&host, 1, "gesture-2".into(), selection_request)
            .unwrap();
        read_client(&mut rig.daemon);
        write_message(
            &mut rig.daemon,
            &error_for(
                request,
                ErrorCode::InvalidRequest,
                "the connection isn't watching that space",
            ),
        )
        .unwrap();
        write_message(
            &mut rig.daemon,
            &error_for(request, ErrorCode::Internal, "duplicate"),
        )
        .unwrap();
        write_message(
            &mut rig.daemon,
            &DaemonMessage::SelectionCleared(combine_protocol::SelectionCleared {
                space: "/background".into(),
                key: "selected_issue".into(),
                reason: combine_protocol::SelectionClearReason::NoSetter,
            }),
        )
        .unwrap();
        assert_eq!(end_session(rig), SessionEnd::Closed);
        let events: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            events.len(),
            4,
            "one-time demux and disconnect, no generic error echo"
        );
        assert!(events
            .iter()
            .all(|(id, session, _)| id == &host && *session == 1));
        match &events[0].2 {
            SessionPanels::SelectionReply {
                pending,
                outcome:
                    SelectionOutcome::Semantic(combine_protocol::SelectionSetOutcome::Applied { value }),
            } => {
                assert_eq!(pending.mutation, "restore-1");
                assert_eq!(pending.space, "/background");
                assert_eq!(pending.key, "selected_issue");
                assert_eq!(value.as_str(), r#"{"id":18446744073709551615}"#);
            }
            other => panic!("expected applied, got {other:?}"),
        }
        match &events[1].2 {
            SessionPanels::SelectionReply {
                pending,
                outcome: SelectionOutcome::Unavailable { code, message },
            } => {
                assert_eq!(pending.mutation, "gesture-2");
                assert_eq!(*code, ErrorCode::InvalidRequest);
                assert_eq!(message, "the connection isn't watching that space");
            }
            other => panic!("expected operational error, got {other:?}"),
        }
        assert!(
            matches!(&events[2].2, SessionPanels::SelectionCleared(clear) if clear.space == "/background")
        );
        assert!(matches!(
            &events[3].2,
            SessionPanels::Reply(PanelReply::Disconnected)
        ));
    }

    #[test]
    fn all_panel_ingress_and_retirement_are_fenced_by_the_producing_registration() {
        let (tx, rx) = mpsc::channel();
        let events: Arc<dyn HostEvents> = Arc::new(ScopedEvents(tx));
        let mut old = start(Arc::clone(&events));
        read_client(&mut old.daemon);
        let mut current = start_on(
            events,
            Arc::clone(&old.outbound),
            Arc::clone(&old.attachments),
            Arc::clone(&old.terminals),
        );
        read_client(&mut current.daemon);
        let messages = [
            DaemonMessage::Panels(Panels {
                request: None,
                space: "/background".into(),
                panels: Vec::new(),
                closed: Vec::new(),
                skipped: Vec::new(),
                error: None,
            }),
            DaemonMessage::Kind(Kind {
                request: RequestId(3),
                hash: "ab".repeat(32),
                definition: KindDefinition::new("{}".into()).unwrap(),
            }),
            DaemonMessage::PanelResult(PanelResult {
                request: RequestId(4),
                space: "/background".into(),
                panel: "p".into(),
                result_id: 5,
                descriptor_hash: "ab".repeat(32),
                kind_hash: None,
                descriptor: ResultDescriptor {
                    record_type: "combine/row@1".into(),
                    columns: None,
                    x_axis: None,
                    y_axis: None,
                },
                result: ResultJson::new("[]".into()).unwrap(),
                appended: 0,
                lines_dropped: 0,
                stream: None,
            }),
            DaemonMessage::PanelResultAppend(PanelResultAppend {
                space: "/background".into(),
                panel: "p".into(),
                result_id: 5,
                from_seq: 0,
                records: RecordsJson::new("[]".into()).unwrap(),
                lines_dropped: 0,
                kept: None,
                updated_ms: None,
            }),
            DaemonMessage::PanelResultReplace(PanelResultReplace {
                space: "/background".into(),
                panel: "p".into(),
                result_id: 5,
                seq: 1,
                records: RecordsJson::new("[]".into()).unwrap(),
                updated_ms: 7,
            }),
            DaemonMessage::PanelStreamState(PanelStreamState {
                space: "/background".into(),
                panel: "p".into(),
                result_id: 5,
                live: true,
                lines_dropped: 0,
                points_skipped: 0,
            }),
            DaemonMessage::SelectionCleared(combine_protocol::SelectionCleared {
                space: "/background".into(),
                key: "selected_issue".into(),
                reason: combine_protocol::SelectionClearReason::NoSetter,
            }),
            DaemonMessage::ChangesReviews(Box::new(combine_protocol::ChangesReviews {
                space: "/background".into(),
                branch: None,
                view: None,
                error: None,
                worktrees: Vec::new(),
            })),
        ];
        for message in &messages {
            write_message(&mut old.daemon, message).unwrap();
        }
        old.daemon.shutdown(Shutdown::Write).unwrap();
        assert_eq!(old.ended.recv_timeout(WAIT).unwrap(), SessionEnd::Closed);
        assert!(
            rx.try_recv().is_err(),
            "no list/reply/append/clear/disconnect from retired registration"
        );
        for message in &messages {
            write_message(&mut current.daemon, message).unwrap();
        }
        assert_eq!(end_session(current), SessionEnd::Closed);
        let events: Vec<_> = rx.try_iter().collect();
        assert_eq!(events.len(), 9);
        assert!(events
            .iter()
            .all(|(host, session, _)| host == &host_id(HOST_A) && *session == 2));
        assert!(matches!(&events[0].2, SessionPanels::List(list) if list.request.is_none()));
        assert!(matches!(
            &events[1].2,
            SessionPanels::Reply(PanelReply::Kind(_))
        ));
        assert!(matches!(
            &events[2].2,
            SessionPanels::Reply(PanelReply::Result(_))
        ));
        assert!(matches!(&events[3].2, SessionPanels::Append(_)));
        assert!(matches!(&events[4].2, SessionPanels::Replace(replace) if replace.seq == 1));
        assert!(matches!(&events[5].2, SessionPanels::StreamState(state) if state.live));
        assert!(matches!(&events[6].2, SessionPanels::SelectionCleared(_)));
        assert!(
            matches!(&events[7].2, SessionPanels::Reviews(reviews) if reviews.space == "/background")
        );
        assert!(matches!(
            &events[8].2,
            SessionPanels::Reply(PanelReply::Disconnected)
        ));
    }

    #[test]
    fn e4_emit_receipts_use_only_their_live_registration_and_operation() {
        use combine_protocol::{EmitEvent, EventCursor, EventEmitted, EventPayload, RequestPage};

        let (tx, rx) = mpsc::channel();
        let events: Arc<dyn HostEvents> = Arc::new(ScopedEvents(tx));
        let mut retired = start(Arc::clone(&events));
        read_client(&mut retired.daemon);
        let mut rig = start_on(
            events,
            Arc::clone(&retired.outbound),
            Arc::clone(&retired.attachments),
            Arc::clone(&retired.terminals),
        );
        read_client(&mut rig.daemon);
        let host = host_id(HOST_A);
        let page = rig
            .outbound
            .send(&host, RequestKind::Panel, |request| {
                ClientMessage::RequestPage(RequestPage {
                    request,
                    space: "/work".to_owned(),
                    panel: "issues".to_owned(),
                    cursor: "c2".to_owned(),
                })
            })
            .unwrap();
        assert!(matches!(
            read_client(&mut rig.daemon),
            ClientMessage::RequestPage(_)
        ));
        let mut queue = |token: u32| {
            rig.outbound
                .send_emit(&host, 2, format!("{token:032x}"), |request| EmitEvent {
                    request,
                    space: "/work".to_owned(),
                    panel: "issues".to_owned(),
                    result_id: 17,
                    target_generation: None,
                    topic: "plugin/cards/chosen".to_owned(),
                    payload: EventPayload::new("{}").unwrap(),
                })
                .unwrap();
            let ClientMessage::EmitEvent(emit) = read_client(&mut rig.daemon) else {
                panic!("expected an emit")
            };
            emit.request
        };
        let appended = queue(1);
        let refused = queue(2);
        let receipt = |request, space: &str| {
            DaemonMessage::EventEmitted(EventEmitted {
                request,
                space: space.to_owned(),
                cursor: EventCursor { epoch: 17, seq: 19 },
            })
        };
        write_message(&mut retired.daemon, &receipt(appended, "/work")).unwrap();
        write_message(
            &mut retired.daemon,
            &error_for(refused, ErrorCode::Internal, "retired"),
        )
        .unwrap();
        assert_eq!(end_session(retired), SessionEnd::Closed);
        assert!(
            rx.try_recv().is_err(),
            "retired registration cannot emit or consume replies"
        );
        for message in [
            receipt(appended, "/other"),
            receipt(page, "/work"),
            DaemonMessage::PanelRefreshRequested(combine_protocol::PanelRefreshRequested {
                request: appended,
                space: "/work".to_owned(),
                panel: "issues".to_owned(),
                outcome: combine_protocol::PanelRefreshRequestedOutcome::Admitted,
            }),
            error_for(page, ErrorCode::InvalidRequest, "page refused"),
            receipt(appended, "/work"),
            receipt(appended, "/work"),
            error_for(refused, ErrorCode::ResultGone, "draw gone"),
            receipt(refused, "/work"),
        ] {
            write_message(&mut rig.daemon, &message).unwrap();
        }
        assert_eq!(end_session(rig), SessionEnd::Closed);
        let received: Vec<_> = rx.try_iter().collect();
        assert_eq!(received.len(), 4, "{received:?}");
        assert!(received
            .iter()
            .all(|(received_host, generation, _)| received_host == &host && *generation == 2));
        assert!(
            matches!(&received[0].2, SessionPanels::Reply(PanelReply::Error {request,..}) if *request == page)
        );
        assert!(
            matches!(&received[1].2, SessionPanels::Reply(PanelReply::Emit {
            pending, outcome: EmitOutcome::Appended(cursor)
        }) if pending.request == appended && pending.token == format!("{:032x}", 1) && pending.panel == "issues" && cursor.seq == 19)
        );
        assert!(
            matches!(&received[2].2, SessionPanels::Reply(PanelReply::Emit {
            pending, outcome: EmitOutcome::Error { code: ErrorCode::ResultGone, message }
        }) if pending.request == refused && pending.token == format!("{:032x}", 2) && message == "draw gone")
        );
        assert!(matches!(
            &received[3].2,
            SessionPanels::Reply(PanelReply::Disconnected)
        ));
    }

    #[test]
    fn v5_refresh_owner_matches_full_reply_before_consumption() {
        use combine_protocol::{
            GetKind, PanelRefreshProvenance, PanelRefreshRequested, PanelRefreshRequestedOutcome,
            RequestPanelRefresh,
        };

        let (tx, rx) = mpsc::channel();
        let events: Arc<dyn HostEvents> = Arc::new(ScopedEvents(tx));
        let mut retired = start(Arc::clone(&events));
        read_client(&mut retired.daemon);
        let mut rig = start_on(
            Arc::clone(&events),
            Arc::clone(&retired.outbound),
            Arc::clone(&retired.attachments),
            Arc::clone(&retired.terminals),
        );
        read_client(&mut rig.daemon);
        let host = host_id(HOST_A);
        let first = RequestId(9_007_199_254_740_993);
        rig.outbound.set_next_request(&host, first);
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../web/test/fixtures/refresh-event.json"
        ))
        .unwrap();
        let queue = |rig: &mut Rig, key: &str| {
            rig.outbound
                .send_refresh(
                    &host,
                    2,
                    fixture[key]["token"].as_str().unwrap().to_owned(),
                    |request| RequestPanelRefresh {
                        request,
                        space: "/work".to_owned(),
                        panel: "issues".to_owned(),
                        result_id: Some(17),
                        revision: None,
                        target_generation: None,
                        provenance: PanelRefreshProvenance::Gesture,
                    },
                )
                .unwrap();
            let ClientMessage::RequestPanelRefresh(refresh) = read_client(&mut rig.daemon) else {
                panic!("expected a refresh request");
            };
            refresh.request
        };
        let admitted = queue(&mut rig, "panelRefreshRequestedAdmitted");
        assert_eq!(admitted, first);
        let ignored = queue(&mut rig, "panelRefreshRequestedIgnored");
        let refused = queue(&mut rig, "panelRefreshError");
        let answer = PanelRefreshRequested {
            request: admitted,
            space: "/work".to_owned(),
            panel: "issues".to_owned(),
            outcome: PanelRefreshRequestedOutcome::Admitted,
        };
        write_message(
            &mut retired.daemon,
            &DaemonMessage::PanelRefreshRequested(answer.clone()),
        )
        .unwrap();
        write_message(
            &mut retired.daemon,
            &error_for(refused, ErrorCode::Internal, "retired"),
        )
        .unwrap();
        assert_eq!(end_session(retired), SessionEnd::Closed);
        assert!(
            rx.try_recv().is_err(),
            "the retired reader cannot consume any current owner"
        );
        for wrong in [
            PanelRefreshRequested {
                request: RequestId(first.0 - 1),
                ..answer.clone()
            },
            PanelRefreshRequested {
                space: "/other".to_owned(),
                ..answer.clone()
            },
            PanelRefreshRequested {
                panel: "other".to_owned(),
                ..answer.clone()
            },
        ] {
            write_message(
                &mut rig.daemon,
                &DaemonMessage::PanelRefreshRequested(wrong),
            )
            .unwrap();
        }

        // More than a full legacy kind table's worth of requests cannot evict the refresh
        // owners. Round-trip each outgoing frame so the fake socket's writer can't back up.
        for _ in 0..1025 {
            rig.outbound
                .send(&host, RequestKind::Panel, |request| {
                    ClientMessage::GetKind(GetKind {
                        request,
                        hash: "a".repeat(64),
                    })
                })
                .unwrap();
            assert!(matches!(
                read_client(&mut rig.daemon),
                ClientMessage::GetKind(_)
            ));
        }
        let admitted_reply = DaemonMessage::PanelRefreshRequested(answer.clone());
        let refused_reply = error_for(
            refused,
            ErrorCode::InvalidRequest,
            "the connection isn't watching that space",
        );
        for message in [
            admitted_reply.clone(),
            DaemonMessage::PanelRefreshRequested(PanelRefreshRequested {
                request: ignored,
                outcome: PanelRefreshRequestedOutcome::Ignored,
                ..answer
            }),
            refused_reply.clone(),
            admitted_reply,
            refused_reply,
        ] {
            write_message(&mut rig.daemon, &message).unwrap();
        }

        for (key, request, outcome) in [
            (
                "panelRefreshRequestedAdmitted",
                admitted,
                RefreshOutcome::Semantic(PanelRefreshRequestedOutcome::Admitted),
            ),
            (
                "panelRefreshRequestedIgnored",
                ignored,
                RefreshOutcome::Semantic(PanelRefreshRequestedOutcome::Ignored),
            ),
            (
                "panelRefreshError",
                refused,
                RefreshOutcome::Error {
                    code: ErrorCode::InvalidRequest,
                    message: "the connection isn't watching that space".to_owned(),
                },
            ),
        ] {
            let (emitting_host, session, event) = rx.recv_timeout(WAIT).expect("one owned reply");
            assert_eq!(emitting_host, host);
            assert_eq!(session, 2);
            let SessionPanels::Reply(reply) = event else {
                panic!("expected an owned reply, got {event:?}");
            };
            assert_eq!(
                reply,
                PanelReply::Refresh {
                    pending: crate::hosts::outbound::PendingDraw {
                        request,
                        native_session: session,
                        space: "/work".to_owned(),
                        panel: "issues".to_owned(),
                        token: fixture[key]["token"].as_str().unwrap().to_owned(),
                    },
                    outcome,
                }
            );
        }
        assert_eq!(end_session(rig), SessionEnd::Closed);
        assert!(matches!(
            rx.try_recv().unwrap().2,
            SessionPanels::Reply(PanelReply::Disconnected)
        ));
        assert!(
            rx.try_recv().is_err(),
            "duplicate replies and errors don't escape"
        );
    }

    #[derive(Clone, Copy, Debug)]
    enum WriteFault {
        Write,
        Flush,
    }

    struct FaultedWriter {
        socket: UnixStream,
        fault: WriteFault,
        flushed: usize,
        fail_after: usize,
        entered: Sender<()>,
        release: Receiver<()>,
    }

    impl FaultedWriter {
        fn fail(&self) -> std::io::Error {
            self.entered.send(()).unwrap();
            self.release.recv_timeout(WAIT).unwrap();
            std::io::ErrorKind::BrokenPipe.into()
        }
    }

    impl Write for FaultedWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.flushed == self.fail_after && matches!(self.fault, WriteFault::Write) {
                return Err(self.fail());
            }
            self.socket.write(bytes)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            if self.flushed == self.fail_after && matches!(self.fault, WriteFault::Flush) {
                return Err(self.fail());
            }
            self.socket.flush()?;
            self.flushed += 1;
            Ok(())
        }
    }

    /// Lets the watch and one refresh through, then holds the next write/flush until the test
    /// can arrange what else is queued or replace the registration.
    fn start_faulted(
        events: Arc<dyn HostEvents>,
        fault: WriteFault,
    ) -> (Rig, Receiver<()>, Sender<()>) {
        start_faulted_after(events, fault, 2)
    }

    fn start_faulted_after(
        events: Arc<dyn HostEvents>,
        fault: WriteFault,
        fail_after: usize,
    ) -> (Rig, Receiver<()>, Sender<()>) {
        let (entered, attempted) = mpsc::channel();
        let (fail, release) = mpsc::channel();
        let terminals = RecordingTerminalSink::new();
        let attachments = Arc::new(Attachments::new(terminals.clone()));
        let rig = start_on_with_writer(
            events,
            Arc::new(Outbound::default()),
            attachments,
            terminals,
            move |socket| FaultedWriter {
                socket,
                fault,
                flushed: 0,
                fail_after,
                entered,
                release,
            },
        );
        (rig, attempted, fail)
    }

    fn watch_detail_space(
        rig: &mut Rig,
        received: &Receiver<(HostId, u64, SessionPanels)>,
    ) -> RequestId {
        let host = host_id(HOST_A);
        let watch = rig
            .outbound
            .send(&host, RequestKind::Layout, |request| {
                ClientMessage::WatchLayout(WatchLayout {
                    request,
                    space: "/work".into(),
                })
            })
            .unwrap();
        assert!(
            matches!(read_client(&mut rig.daemon), ClientMessage::WatchLayout(m) if m.request == watch)
        );
        write_daemon(
            rig,
            DaemonMessage::Layout(Layout {
                request: Some(watch),
                layout: snapshot(1),
            }),
        );
        panel_barrier(rig, received);
        watch
    }

    fn panel_barrier(rig: &mut Rig, received: &Receiver<(HostId, u64, SessionPanels)>) {
        write_daemon(
            rig,
            DaemonMessage::Panels(Panels {
                request: None,
                space: "/work".into(),
                panels: vec![],
                closed: vec![],
                skipped: vec![],
                error: None,
            }),
        );
        assert!(matches!(
            received.recv_timeout(Duration::from_secs(1)).unwrap().2,
            SessionPanels::List(_)
        ));
    }

    fn enqueue_detail(rig: &mut Rig, native_session: u64, token: &str) -> RequestId {
        let request = rig
            .outbound
            .send_detail_selection(
                &host_id(HOST_A),
                native_session,
                "detail-gesture".into(),
                token.into(),
                |request| {
                    combine_protocol::SelectDetailRow::new(
                        request,
                        "/work".into(),
                        "selected_issue".into(),
                        combine_protocol::SelectionJson::new(r#"{"id":1}"#.into()).unwrap(),
                        "issues".into(),
                        11,
                        12,
                        2,
                        Some(3),
                    )
                },
            )
            .unwrap();
        assert!(
            matches!(read_client(&mut rig.daemon), ClientMessage::SelectDetailRow(m) if m.request == request)
        );
        request
    }

    #[test]
    fn detail_retire_write_failure_stops_the_original_link_not_its_replacement() {
        const TOKEN: &str = "0123456789abcdef0123456789abcdef";
        let (tx, rx) = mpsc::channel();
        let events: Arc<dyn HostEvents> = Arc::new(ScopedEvents(tx));
        let (mut old, attempted, fail) =
            start_faulted_after(Arc::clone(&events), WriteFault::Write, 3);
        read_client(&mut old.daemon);
        watch_detail_space(&mut old, &rx);
        enqueue_detail(&mut old, 1, TOKEN);
        // Registering the successor sends retirement to the original writer, not the
        // successor. Hold that write until the successor has demonstrably started.
        let mut current = start_on(
            events,
            old.outbound.clone(),
            old.attachments.clone(),
            old.terminals.clone(),
        );
        read_client(&mut current.daemon);
        attempted
            .recv_timeout(Duration::from_secs(1))
            .expect("old writer reached retirement");
        fail.send(()).unwrap();
        assert_eq!(
            old.ended.recv_timeout(Duration::from_secs(1)).unwrap(),
            SessionEnd::Closed
        );
        assert_eq!(
            read_message::<ClientMessage, _>(&mut old.daemon).unwrap(),
            None
        );
        assert_peer_closed(&mut old.daemon, "old socket no longer reads");
        watch_detail_space(&mut current, &rx);
        enqueue_detail(&mut current, 2, TOKEN);
        assert_eq!(end_session(current), SessionEnd::Closed);
    }

    #[test]
    fn an_app_url_stream_that_never_went_out_ends_the_link() {
        use combine_protocol::OpenStream;
        let (tx, _rx) = mpsc::channel();
        let events: Arc<dyn HostEvents> = Arc::new(ScopedEvents(tx));
        let (mut rig, attempted, fail) = start_faulted_after(events, WriteFault::Write, 1);
        read_client(&mut rig.daemon);
        let host = host_id(HOST_A);
        let opens = |stream| {
            ClientMessage::OpenStream(OpenStream {
                forward: RequestId(9),
                stream,
                port: 3000,
                v6: false,
            })
        };
        // The first is being written, and the second waits behind it.
        rig.outbound.send_untracked(&host, opens(1)).unwrap();
        attempted.recv_timeout(Duration::from_secs(1)).unwrap();
        rig.outbound.send_untracked(&host, opens(2)).unwrap();
        fail.send(()).unwrap();
        assert_eq!(
            rig.ended.recv_timeout(Duration::from_secs(1)).unwrap(),
            SessionEnd::Closed
        );
        assert_peer_closed(&mut rig.daemon, "the link is closed");
    }

    #[test]
    fn receipts_are_not_kept_for_a_writer_that_is_gone() {
        use combine_protocol::StreamsArrived;
        let (tx, _rx) = mpsc::channel();
        let events: Arc<dyn HostEvents> = Arc::new(ScopedEvents(tx));
        let (mut rig, attempted, fail) = start_faulted_after(events, WriteFault::Write, 1);
        read_client(&mut rig.daemon);
        let host = host_id(HOST_A);
        let arrived = || {
            let arrived = ClientMessage::StreamsArrived(StreamsArrived { bytes: 5 });
            rig.outbound.send_untracked(&host, arrived)
        };
        // They wait behind a message whose loss doesn't end the link.
        let watch = |request| ClientMessage::WatchTerminals(WatchTerminals { request });
        rig.outbound
            .send(&host, RequestKind::Terminals, watch)
            .unwrap();
        attempted.recv_timeout(Duration::from_secs(1)).unwrap();
        arrived().unwrap();
        assert!(!rig.outbound.no_receipts(&host));
        fail.send(()).unwrap();
        let until = Instant::now() + WAIT;
        while !rig.outbound.no_receipts(&host) {
            assert!(Instant::now() < until, "they are kept");
            thread::sleep(Duration::from_millis(1));
        }
        assert!(arrived().is_err());
        assert!(rig.outbound.no_receipts(&host));
        assert!(rig.ended.try_recv().is_err(), "the link is still there");
    }

    #[test]
    fn detail_unwatch_failure_closes_the_original_link_even_when_drained() {
        use combine_protocol::UnwatchLayout;
        const TOKEN: &str = "0123456789abcdef0123456789abcdef";
        let progress = Duration::from_secs(1);
        for (fault, drained) in [
            (WriteFault::Write, false),
            (WriteFault::Flush, false),
            (WriteFault::Write, true),
        ] {
            let (tx, rx) = mpsc::channel();
            let events: Arc<dyn HostEvents> = Arc::new(ScopedEvents(tx));
            let (mut old, attempted, fail) = start_faulted_after(events.clone(), fault, 3);
            read_client(&mut old.daemon);
            watch_detail_space(&mut old, &rx);
            enqueue_detail(&mut old, 1, TOKEN);
            let unwatch = ClientMessage::UnwatchLayout(UnwatchLayout {});
            let host = host_id(HOST_A);
            if drained {
                // Hold an unrelated write before enqueuing unwatch behind it.
                old.outbound
                    .send(&host, RequestKind::Terminals, |request| {
                        ClientMessage::WatchTerminals(WatchTerminals { request })
                    })
                    .unwrap();
                attempted.recv_timeout(progress).unwrap();
            }
            old.outbound.send_untracked(&host, unwatch.clone()).unwrap();
            if !drained {
                attempted.recv_timeout(progress).unwrap();
                if matches!(fault, WriteFault::Flush) {
                    assert_eq!(read_client(&mut old.daemon), unwatch);
                }
            }

            // Other than the queued unwatch, the old slot no longer holds modal authority.
            // There must be no fallback to shutting down whichever link now owns the host.
            let mut current = start_on(
                events,
                old.outbound.clone(),
                old.attachments.clone(),
                old.terminals.clone(),
            );
            read_client(&mut current.daemon);
            fail.send(()).unwrap();
            assert_eq!(
                old.ended
                    .recv_timeout(progress)
                    .expect("original reader stopped"),
                SessionEnd::Closed
            );
            assert_eq!(
                read_message::<ClientMessage, _>(&mut old.daemon).unwrap(),
                None
            );
            assert_peer_closed(&mut old.daemon, "original socket no longer reads");
            watch_detail_space(&mut current, &rx);
            enqueue_detail(&mut current, 2, TOKEN);
            assert_eq!(end_session(current), SessionEnd::Closed);
        }
    }

    fn detail_snapshot(activation: RequestId, serial: u32) -> DaemonMessage {
        DaemonMessage::DetailModalState(combine_protocol::DetailModalState {
            space: "/work".into(),
            activation,
            views: vec![combine_protocol::DetailModalView {
                panel: format!("@detail/{serial}/0"),
                title: "Issue detail".into(),
                state: PanelState::Validated,
                error: None,
                plugin: combine_protocol::PluginPanel {
                    reference: "gh@2/issue-detail".into(),
                    manifest_hash: Some("cd".repeat(32)),
                    kind: Some(combine_protocol::PanelKind {
                        id: "gh/issue-detail".into(),
                        hash: "ef".repeat(32),
                    }),
                    refresh: None,
                    announcement: None,
                    selection_empty: false,
                    failed_generation: None,
                    source_approval: None,
                    worktree: None,
                    topics: None,
                },
            }],
        })
    }

    fn opened_detail(activation: RequestId, key: &str) -> DaemonMessage {
        DaemonMessage::DetailRowSelected(combine_protocol::DetailRowSelected {
            request: activation,
            space: "/work".into(),
            key: key.into(),
            outcome: DetailRowSelectedOutcome::Applied {
                value: combine_protocol::SelectionJson::new(r#"{"id":1}"#.into()).unwrap(),
                detail_outcome: combine_protocol::DetailOutcome::Opened,
            },
        })
    }

    #[test]
    fn detail_session_fences_reordered_state_cancelled_receipt_and_old_private_replies() {
        use crate::hosts::{
            outbound::DetailCall,
            panels::{DetailEvent, DetailReply},
        };
        const FIRST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        const SECOND: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        const THIRD: &str = "cccccccccccccccccccccccccccccccc";
        let (tx, rx) = mpsc::channel();
        let mut rig = start(Arc::new(ScopedEvents(tx)));
        read_client(&mut rig.daemon);
        watch_detail_space(&mut rig, &rx);
        let outbound = rig.outbound.clone();
        let host = host_id(HOST_A);
        let call =
            |token: &str, call| outbound.detail_call(&host, 1, "/work".into(), token.into(), call);
        let kind = || DetailCall::GetKind {
            call_id: 1,
            hash: "ef".repeat(32),
        };
        let next = || rx.recv_timeout(Duration::from_secs(1)).unwrap().2;

        // An early abort is not a tombstone; retiring after enqueue still keeps selection.
        assert_eq!(call(FIRST, DetailCall::Retire {}).unwrap(), None);
        let cancelled = enqueue_detail(&mut rig, 1, FIRST);
        assert_eq!(call(FIRST, DetailCall::Retire {}).unwrap(), None);
        assert!(matches!(read_client(&mut rig.daemon),
            ClientMessage::RetireDetailModal(m) if m.activation == cancelled));
        write_daemon(&mut rig, detail_snapshot(cancelled, 1));
        write_daemon(&mut rig, opened_detail(cancelled, "selected_issue"));
        assert!(
            matches!(next(), SessionPanels::DetailSelection { pending, admission: None, .. }
            if pending.mutation == "detail-gesture" && pending.key == "selected_issue")
        );

        let open = |rig: &mut Rig, token, serial| {
            let activation = enqueue_detail(rig, 1, token);
            write_daemon(rig, detail_snapshot(activation, serial));
            assert!(matches!(next(), SessionPanels::Detail(m) if m.activation == activation));
            assert!(
                call(token, kind()).is_err(),
                "an early snapshot cannot authorize a private call"
            );
            write_daemon(rig, opened_detail(activation, "wrong_key"));
            write_daemon(rig, opened_detail(activation, "selected_issue"));
            let SessionPanels::DetailSelection {
                admission: Some(admission),
                ..
            } = next()
            else {
                panic!("matching receipt followed by admission");
            };
            assert!(admission.receipt_sent());
            assert_eq!(call(token, DetailCall::Adopt {}).unwrap(), None);
            activation
        };
        let previous = open(&mut rig, SECOND, 2);
        let old_kind = call(SECOND, kind()).unwrap().unwrap();
        assert!(matches!(read_client(&mut rig.daemon),
            ClientMessage::GetKind(m) if m.request == old_kind && is_private_request(m.request)));
        assert_eq!(call(SECOND, DetailCall::Retire {}).unwrap(), None);
        assert!(matches!(read_client(&mut rig.daemon),
            ClientMessage::RetireDetailModal(m) if m.activation == previous));

        open(&mut rig, THIRD, 3);
        let current_kind = call(THIRD, kind()).unwrap().unwrap();
        assert!(matches!(read_client(&mut rig.daemon),
            ClientMessage::GetKind(m) if m.request == current_kind));
        let reply = |request, hash: String| {
            DaemonMessage::Kind(Kind {
                request,
                hash,
                definition: KindDefinition::new("{}".into()).unwrap(),
            })
        };
        write_daemon(&mut rig, reply(old_kind, "ef".repeat(32)));
        write_daemon(&mut rig, reply(current_kind, "wrong".into()));
        write_daemon(&mut rig, reply(current_kind, "ef".repeat(32)));
        assert!(
            matches!(next(), SessionPanels::Detail(m) if m.token == THIRD
            && matches!(&m.event, DetailEvent::Reply { call_id: 1, reply: DetailReply::Kind(reply) } if reply.request == current_kind))
        );

        let approve = call(
            THIRD,
            DetailCall::ApprovePanel {
                call_id: 2,
                panel: "@detail/3/0".into(),
                manifest_hash: "cd".repeat(32),
            },
        )
        .unwrap()
        .unwrap();
        assert!(
            matches!(read_client(&mut rig.daemon), ClientMessage::ApprovePanel(m) if m.request == approve)
        );
        write_daemon(
            &mut rig,
            error_for(approve, ErrorCode::ManifestChanged, " changed setting "),
        );
        assert!(
            matches!(next(), SessionPanels::Detail(m) if matches!(&m.event, DetailEvent::Error {
            call_id: 2, operation: crate::hosts::panels::DetailOperation::ApprovePanel,
            code: ErrorCode::ManifestChanged, message,
        } if message == "changed setting"))
        );

        let watch = |space: &str| {
            outbound
                .send(&host, RequestKind::Layout, |request| {
                    ClientMessage::WatchLayout(WatchLayout {
                        request,
                        space: space.into(),
                    })
                })
                .unwrap()
        };
        let refused = watch("/unknown");
        read_client(&mut rig.daemon);
        write_daemon(
            &mut rig,
            error_for(refused, ErrorCode::UnknownSpace, "no such space"),
        );
        panel_barrier(&mut rig, &rx);
        let page = || DetailCall::RequestPage {
            call_id: 3,
            panel: "@detail/3/0".into(),
            cursor: "next".into(),
        };
        let pending_page = call(THIRD, page()).unwrap().unwrap();
        assert!(
            matches!(read_client(&mut rig.daemon), ClientMessage::RequestPage(m) if m.request == pending_page)
        );

        // Even a same-space renewal replaces the authority. The daemon may still owe
        // superseded for the old page; it is no longer a private or a public web reply.
        let renewal = watch("/work");
        read_client(&mut rig.daemon);
        write_daemon(
            &mut rig,
            DaemonMessage::Layout(Layout {
                request: Some(renewal),
                layout: snapshot(2),
            }),
        );
        assert!(
            matches!(next(), SessionPanels::Detail(m) if m.token == THIRD
            && matches!(&m.event, DetailEvent::State(views) if views.is_empty()))
        );
        write_daemon(
            &mut rig,
            DaemonMessage::PageRequested(combine_protocol::PageRequested {
                request: pending_page,
                space: "/work".into(),
                panel: "@detail/3/0".into(),
                outcome: combine_protocol::PageRequestedOutcome::Superseded,
            }),
        );
        panel_barrier(&mut rig, &rx);
        assert!(call(THIRD, page()).is_err());
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn detail_session_routes_all_six_exact_replies_without_public_fallthrough() {
        use crate::hosts::{
            outbound::DetailCall,
            panels::{DetailEvent, DetailReply},
        };
        use combine_protocol::{
            PageRequested, PageRequestedOutcome, PanelRefreshProvenance, PanelRefreshRequested,
            PanelRefreshRequestedOutcome, ResultAnnouncement, ResultMark,
        };
        const TOKEN: &str = "0123456789abcdef0123456789abcdef";
        let (tx, rx) = mpsc::channel();
        let mut rig = start(Arc::new(ScopedEvents(tx)));
        read_client(&mut rig.daemon);
        watch_detail_space(&mut rig, &rx);
        let activation = enqueue_detail(&mut rig, 1, TOKEN);
        let host = host_id(HOST_A);
        let outbound = rig.outbound.clone();
        let call = |call| outbound.detail_call(&host, 1, "/work".into(), TOKEN.into(), call);
        let next = || rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let DaemonMessage::DetailModalState(mut snapshot) = detail_snapshot(activation, 7) else {
            unreachable!();
        };
        let panel = snapshot.views[0].panel.clone();
        let descriptor_hash = "ab".repeat(32);
        snapshot.views[0].plugin.announcement = Some(ResultAnnouncement {
            result_id: 17,
            generation: 3,
            target_generation: Some(3),
            descriptor_hash: descriptor_hash.clone(),
            record_type: "combine/row@1".into(),
            bytes: 2,
            records: 0,
            errors: 0,
            records_capped: false,
            as_of_ms: 0,
            finished_ms: 0,
            mark: ResultMark::Current,
            fresh_publication: false,
            later_pages: vec![],
            subject: None,
            changes: None,
        });
        write_daemon(&mut rig, opened_detail(activation, "selected_issue"));
        let (
            _,
            _,
            SessionPanels::DetailSelection {
                pending,
                admission: Some(admission),
                ..
            },
        ) = next()
        else {
            panic!("own selection receipt");
        };
        assert_eq!(pending.mutation, "detail-gesture");
        assert!(admission.receipt_sent());
        write_daemon(&mut rig, DaemonMessage::DetailModalState(snapshot));
        assert!(matches!(next().2, SessionPanels::Detail(m) if m.activation == activation));
        assert_eq!(call(DetailCall::Adopt {}).unwrap(), None);

        let kind_hash = "ef".repeat(32);
        let manifest_hash = "cd".repeat(32);
        let calls = [
            DetailCall::GetPanelResult {
                call_id: 1,
                panel: panel.clone(),
                result_id: DecimalU64(17),
            },
            DetailCall::GetKind {
                call_id: 2,
                hash: kind_hash.clone(),
            },
            DetailCall::GetExecutionManifest {
                call_id: 3,
                panel: panel.clone(),
            },
            DetailCall::ApprovePanel {
                call_id: 4,
                panel: panel.clone(),
                manifest_hash: manifest_hash.clone(),
            },
            DetailCall::RequestPanelRefresh {
                call_id: 5,
                panel: panel.clone(),
                result_id: Some(DecimalU64(17)),
                target_generation: Some(DecimalU64(3)),
                provenance: PanelRefreshProvenance::Gesture,
            },
            DetailCall::RequestPage {
                call_id: 6,
                panel: panel.clone(),
                cursor: "next".into(),
            },
        ];
        let mut answered = Vec::new();
        for (i, invoke) in calls.into_iter().enumerate() {
            let request = call(invoke).unwrap().unwrap();
            assert!(is_private_request(request));
            let kind = || Kind {
                request,
                hash: kind_hash.clone(),
                definition: KindDefinition::new("{}".into()).unwrap(),
            };
            let page = || PageRequested {
                request,
                space: "/work".into(),
                panel: panel.clone(),
                outcome: PageRequestedOutcome::Published { result_id: 18 },
            };
            let mut mismatches = Vec::new();
            let answer = match (i, read_client(&mut rig.daemon)) {
                (0, ClientMessage::GetPanelResult(m)) if m.request == request => {
                    let result = PanelResult {
                        request,
                        space: "/work".into(),
                        panel: panel.clone(),
                        result_id: 17,
                        descriptor_hash: descriptor_hash.clone(),
                        kind_hash: Some(kind_hash.clone().into_boxed_str()),
                        descriptor: ResultDescriptor {
                            record_type: "combine/row@1".into(),
                            columns: None,
                            x_axis: None,
                            y_axis: None,
                        },
                        result: ResultJson::new("[]".into()).unwrap(),
                        appended: 0,
                        lines_dropped: 0,
                        stream: None,
                    };
                    mismatches.push(DaemonMessage::PanelResult(PanelResult {
                        result_id: 18,
                        ..result.clone()
                    }));
                    DaemonMessage::PanelResult(result)
                }
                (1, ClientMessage::GetKind(m)) if m.request == request => {
                    mismatches.push(DaemonMessage::Kind(Kind {
                        hash: "01".repeat(32),
                        ..kind()
                    }));
                    DaemonMessage::Kind(kind())
                }
                (2, ClientMessage::GetExecutionManifest(m)) if m.request == request => {
                    DaemonMessage::ExecutionManifest(ExecutionManifest {
                        request,
                        panel: panel.clone(),
                        space: "/work".into(),
                        manifest_hash: manifest_hash.clone(),
                        approved: false,
                        manifest: "{}".into(),
                        params: vec![],
                        unapproved_settings: vec![],
                        also: vec![],
                        every_space: false,
                    })
                }
                (3, ClientMessage::ApprovePanel(m)) if m.request == request => {
                    let approved = PanelApproved {
                        request,
                        panel: panel.clone(),
                        space: "/work".into(),
                        manifest_hash: manifest_hash.clone(),
                    };
                    mismatches.push(DaemonMessage::PanelApproved(PanelApproved {
                        manifest_hash: "01".repeat(32),
                        ..approved.clone()
                    }));
                    DaemonMessage::PanelApproved(approved)
                }
                (4, ClientMessage::RequestPanelRefresh(m)) if m.request == request => {
                    DaemonMessage::PanelRefreshRequested(PanelRefreshRequested {
                        request,
                        panel: panel.clone(),
                        space: "/work".into(),
                        outcome: PanelRefreshRequestedOutcome::Admitted,
                    })
                }
                (5, ClientMessage::RequestPage(m)) if m.request == request => {
                    DaemonMessage::PageRequested(page())
                }
                other => panic!("the queued private request: {other:?}"),
            };
            mismatches.push(if matches!(answer, DaemonMessage::Kind(_)) {
                DaemonMessage::PageRequested(page())
            } else {
                DaemonMessage::Kind(kind())
            });
            // Every panel-bearing operation must reject both a foreign panel and space.
            let mut foreign_panel = answer.clone();
            let mut foreign_space = answer.clone();
            fn reply_address(message: &mut DaemonMessage) -> Option<(&mut String, &mut String)> {
                match message {
                    DaemonMessage::PanelResult(m) => Some((&mut m.space, &mut m.panel)),
                    DaemonMessage::ExecutionManifest(m) => Some((&mut m.space, &mut m.panel)),
                    DaemonMessage::PanelApproved(m) => Some((&mut m.space, &mut m.panel)),
                    DaemonMessage::PanelRefreshRequested(m) => Some((&mut m.space, &mut m.panel)),
                    DaemonMessage::PageRequested(m) => Some((&mut m.space, &mut m.panel)),
                    _ => None,
                }
            }
            if let Some((_, panel)) = reply_address(&mut foreign_panel) {
                *panel = "@detail/8/0".into();
                *reply_address(&mut foreign_space).unwrap().0 = "/other".into();
                mismatches.extend([foreign_panel, foreign_space]);
            }
            for mismatch in mismatches {
                write_daemon(&mut rig, mismatch);
            }
            panel_barrier(&mut rig, &rx);
            write_daemon(&mut rig, answer.clone());
            let (received_host, generation, SessionPanels::Detail(delivery)) = next() else {
                panic!("matched reply was not routed privately: {answer:?}");
            };
            assert_eq!(received_host, host);
            assert_eq!(generation, 1);
            assert_eq!(delivery.space, "/work");
            assert_eq!(delivery.token, TOKEN);
            assert_eq!(delivery.activation, activation);
            let DetailEvent::Reply { call_id, reply } = delivery.event else {
                panic!("private semantic reply");
            };
            assert_eq!(call_id, (i + 1) as u32);
            assert_eq!(reply.request(), request);
            let same = match (&answer, reply) {
                (DaemonMessage::PanelResult(want), DetailReply::Result(got)) => *want == got,
                (DaemonMessage::Kind(want), DetailReply::Kind(got)) => *want == got,
                (DaemonMessage::ExecutionManifest(want), DetailReply::Manifest(got)) => {
                    *want == got
                }
                (DaemonMessage::PanelApproved(want), DetailReply::Approved(got)) => *want == got,
                (DaemonMessage::PanelRefreshRequested(want), DetailReply::Refresh(got)) => {
                    *want == got
                }
                (DaemonMessage::PageRequested(want), DetailReply::Page(got)) => *want == got,
                _ => false,
            };
            assert!(same, "private payload did not preserve {answer:?}");
            answered.push((request, answer));
        }
        assert_eq!(call(DetailCall::Retire {}).unwrap(), None);
        assert!(matches!(read_client(&mut rig.daemon),
            ClientMessage::RetireDetailModal(m) if m.activation == activation));
        for (request, late) in answered {
            write_daemon(&mut rig, late);
            write_daemon(
                &mut rig,
                error_for(request, ErrorCode::InvalidRequest, "stale private reply"),
            );
        }
        panel_barrier(&mut rig, &rx);
        let public = outbound
            .send(&host, RequestKind::Panel, |request| {
                ClientMessage::GetKind(GetKind {
                    request,
                    hash: kind_hash.clone(),
                })
            })
            .unwrap();
        assert!(!is_private_request(public));
        assert!(
            matches!(read_client(&mut rig.daemon), ClientMessage::GetKind(m) if m.request == public)
        );
        write_daemon(
            &mut rig,
            DaemonMessage::Kind(Kind {
                request: public,
                hash: kind_hash,
                definition: KindDefinition::new("{}".into()).unwrap(),
            }),
        );
        assert!(
            matches!(next().2, SessionPanels::Reply(PanelReply::Kind(reply)) if reply.request == public)
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    fn queue_owned_refresh(
        rig: &Rig,
        session: u64,
        token: u8,
        before_enqueue: impl FnOnce(),
    ) -> RequestId {
        let mut queued = None;
        rig.outbound
            .send_refresh(
                &host_id(HOST_A),
                session,
                format!("{token:032x}"),
                |request| {
                    before_enqueue();
                    queued = Some(request);
                    combine_protocol::RequestPanelRefresh {
                        request,
                        space: "/work".to_owned(),
                        panel: "issues".to_owned(),
                        result_id: Some(17),
                        revision: None,
                        target_generation: None,
                        provenance: combine_protocol::PanelRefreshProvenance::Gesture,
                    }
                },
            )
            .unwrap();
        queued.unwrap()
    }

    fn admitted_refresh(request: RequestId) -> DaemonMessage {
        DaemonMessage::PanelRefreshRequested(combine_protocol::PanelRefreshRequested {
            request,
            space: "/work".to_owned(),
            panel: "issues".to_owned(),
            outcome: combine_protocol::PanelRefreshRequestedOutcome::Admitted,
        })
    }

    #[test]
    fn v5_refresh_writer_failure_releases_unsent_owners_while_the_reader_is_live() {
        for fault in [WriteFault::Write, WriteFault::Flush] {
            let (tx, rx) = mpsc::channel();
            let (mut rig, attempted, fail) = start_faulted(Arc::new(ScopedEvents(tx)), fault);
            read_client(&mut rig.daemon);
            let written = queue_owned_refresh(&rig, 1, 1, || {});
            assert!(matches!(read_client(&mut rig.daemon),
                ClientMessage::RequestPanelRefresh(refresh) if refresh.request == written));
            let failed = queue_owned_refresh(&rig, 1, 2, || {});
            attempted
                .recv_timeout(WAIT)
                .expect("the writer reached the fault");
            let host = host_id(HOST_A);
            let page = rig
                .outbound
                .send(&host, RequestKind::Panel, |request| {
                    ClientMessage::RequestPage(combine_protocol::RequestPage {
                        request,
                        space: "/work".to_owned(),
                        panel: "issues".to_owned(),
                        cursor: "c2".to_owned(),
                    })
                })
                .unwrap();
            // Release the fault while the enqueue lock is held. The refresh accepted during
            // writer shutdown must be in the failed writer's drain.
            let discarded = queue_owned_refresh(&rig, 1, 3, || fail.send(()).unwrap());
            let deadline = Instant::now() + WAIT;
            while rig
                .outbound
                .send_untracked(
                    &host,
                    ClientMessage::UnwatchLayout(combine_protocol::UnwatchLayout {}),
                )
                .is_ok()
            {
                assert!(
                    Instant::now() < deadline,
                    "{fault:?}: the writer never closed"
                );
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(rig.outbound.kind_of(&host, page), Some(RequestKind::Panel));

            for request in [failed, discarded] {
                write_message(&mut rig.daemon, &admitted_refresh(request)).unwrap();
                write_message(
                    &mut rig.daemon,
                    &error_for(request, ErrorCode::Internal, "late"),
                )
                .unwrap();
            }
            write_message(&mut rig.daemon, &admitted_refresh(written)).unwrap();
            write_message(
                &mut rig.daemon,
                &error_for(page, ErrorCode::InvalidRequest, "paging"),
            )
            .unwrap();
            let (_, session, event) = rx.recv_timeout(WAIT).unwrap();
            assert_eq!(session, 1);
            assert!(
                matches!(event, SessionPanels::Reply(PanelReply::Refresh {
                pending, outcome: RefreshOutcome::Semantic(_)
            }) if pending.request == written),
                "{fault:?}: only the written owner may reply"
            );
            assert!(matches!(rx.recv_timeout(WAIT).unwrap().2,
                SessionPanels::Reply(PanelReply::Error { request, .. }) if request == page));
            assert_eq!(end_session(rig), SessionEnd::Closed);
            assert!(matches!(
                rx.try_recv().unwrap().2,
                SessionPanels::Reply(PanelReply::Disconnected)
            ));
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn v5_refresh_writer_failure_does_not_touch_the_replacement_registration() {
        let (tx, rx) = mpsc::channel();
        let events: Arc<dyn HostEvents> = Arc::new(ScopedEvents(tx));
        let (mut old, attempted, fail) = start_faulted(Arc::clone(&events), WriteFault::Write);
        read_client(&mut old.daemon);
        queue_owned_refresh(&old, 1, 1, || {});
        read_client(&mut old.daemon);
        queue_owned_refresh(&old, 1, 2, || {});
        attempted.recv_timeout(WAIT).unwrap();

        let mut current = start_on(
            events,
            Arc::clone(&old.outbound),
            Arc::clone(&old.attachments),
            Arc::clone(&old.terminals),
        );
        read_client(&mut current.daemon);
        let owned = queue_owned_refresh(&current, 2, 2, || {});
        read_client(&mut current.daemon);
        fail.send(()).unwrap();
        assert_eq!(
            end_session(old),
            SessionEnd::Closed,
            "old writer has joined"
        );

        write_message(&mut current.daemon, &admitted_refresh(owned)).unwrap();
        let (_, session, event) = rx.recv_timeout(WAIT).unwrap();
        assert_eq!(session, 2);
        assert!(
            matches!(event, SessionPanels::Reply(PanelReply::Refresh { pending, .. })
            if pending.request == owned)
        );
        assert_eq!(end_session(current), SessionEnd::Closed);
    }

    #[test]
    fn page_requested_and_its_errors_are_panel_replies() {
        let (tx, rx) = mpsc::channel();
        let mut rig = start(Arc::new(ScopedEvents(tx)));
        read_client(&mut rig.daemon);
        let host = host_id(HOST_A);
        let page_request = |request| combine_protocol::RequestPage {
            request,
            space: "/work".into(),
            panel: "issues".into(),
            cursor: "c2".into(),
        };
        let first = rig
            .outbound
            .send(&host, RequestKind::Panel, |request| {
                ClientMessage::RequestPage(page_request(request))
            })
            .unwrap();
        assert_eq!(
            read_client(&mut rig.daemon),
            ClientMessage::RequestPage(page_request(first))
        );
        let answer = combine_protocol::PageRequested {
            request: first,
            space: "/work".into(),
            panel: "issues".into(),
            outcome: combine_protocol::PageRequestedOutcome::Published { result_id: 9 },
        };
        write_message(
            &mut rig.daemon,
            &DaemonMessage::PageRequested(answer.clone()),
        )
        .unwrap();
        let second = rig
            .outbound
            .send(&host, RequestKind::Panel, |request| {
                ClientMessage::RequestPage(page_request(request))
            })
            .unwrap();
        read_client(&mut rig.daemon);
        write_message(
            &mut rig.daemon,
            &error_for(
                second,
                ErrorCode::InvalidRequest,
                "the connection isn't watching that space",
            ),
        )
        .unwrap();
        assert_eq!(end_session(rig), SessionEnd::Closed);
        let events: Vec<_> = rx.try_iter().collect();
        assert!(
            matches!(&events[0].2, SessionPanels::Reply(PanelReply::PageRequested(reply)) if *reply == answer),
            "{events:?}"
        );
        assert!(
            matches!(
                &events[1].2,
                SessionPanels::Reply(PanelReply::Error { request, code: ErrorCode::InvalidRequest, .. })
                    if *request == second
            ),
            "{events:?}"
        );
    }

    #[test]
    fn live_phase_sends_watch_terminals_first() {
        let (events, published) = RecordingEvents::new();
        let mut rig = start(events);
        let request = watch_request(read_client(&mut rig.daemon));
        assert!(published.try_recv().is_err());
        assert_eq!(request, RequestId(1));
        assert_eq!(
            rig.outbound.kind_of(&host_id(HOST_A), request),
            Some(RequestKind::Terminals)
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn a_prepared_phase_takes_sends_before_it_runs_after_watch_terminals() {
        let attachments = Arc::new(Attachments::new(RecordingTerminalSink::new()));
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let mut phase = LivePhase::new(Arc::clone(&outbound), attachments);
        phase.prepare(&host);
        let layout = outbound
            .send(&host, RequestKind::Layout, |request| {
                ClientMessage::WatchLayout(WatchLayout {
                    request,
                    space: "/work".to_string(),
                })
            })
            .expect("the slot is registered before the session runs");
        let (client, mut daemon) = UnixStream::pair().expect("socket pair");
        daemon.set_read_timeout(Some(WAIT)).expect("read timeout");
        let (events, _published) = RecordingEvents::new();
        let (done, ended) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = client.try_clone().and_then(ticking_reader).expect("clone");
            let write_half = client.try_clone().expect("clone");
            let both = client.try_clone().expect("clone");
            let mut writer = client;
            let end = phase.run(SessionIo {
                host_id: &host,
                reader: &mut reader,
                writer: &mut writer,
                close_link: Arc::new(move || {
                    let _ = both.shutdown(Shutdown::Both);
                }),
                end_writes: &move || {
                    let _ = write_half.shutdown(Shutdown::Write);
                },
                events: &*events,
            });
            let _ = done.send(end);
        });
        assert_eq!(watch_request(read_client(&mut daemon)), RequestId(1));
        match read_client(&mut daemon) {
            ClientMessage::WatchLayout(watch) => assert_eq!(watch.request, layout),
            other => panic!("expected watch_layout, got {other:?}"),
        }
        daemon.shutdown(Shutdown::Both).expect("close");
        let end = ended.recv_timeout(WAIT).expect("the session ends");
        assert_eq!(end, SessionEnd::Closed);
    }

    struct RegistryEvents(Mutex<HostRegistry>);

    impl HostEvents for RegistryEvents {
        fn connection(&self, _name: &str, _state: ConnectionState) {}
        fn host_id(&self, _name: &str, _host_id: &HostId) {}
        fn spaces(&self, host_id: &HostId, spaces: Vec<SpaceView>, backend: BackendView) {
            self.0
                .lock()
                .expect("registry")
                .replace_spaces(host_id, spaces, backend);
        }
    }

    #[test]
    fn terminals_publish_spaces_into_snapshot() {
        let registry = HostRegistry::new(
            ConfigStatus {
                path: "hosts.json".to_string(),
                error: None,
            },
            vec![HostView {
                name: "mini".to_string(),
                host_id: Some(host_id(HOST_A)),
                connection: ConnectionState::Connected,
                this_mac: false,
                combine: None,
                spaces: Vec::new(),
                spaces_live: false,
                connection_number: DecimalU64(1),
                backend: None,
                tracker: Vec::new(),
                tracker_unsent: false,
                questions: Vec::new(),
                questions_total: 0,
            }],
        );
        let events = Arc::new(RegistryEvents(Mutex::new(registry)));
        let mut rig = start(events.clone());
        read_client(&mut rig.daemon);
        let blocked = TerminalInfo {
            id: TermId("t1".to_string()),
            cwd: "/work".to_string(),
            argv: vec!["claude".to_string()],
            state: TerminalState::Running,
            exit_code: None,
            labels: Default::default(),
            cols: 80,
            rows: 24,
            title: None,
            agent: Some(AgentInfo {
                state: AgentState::Blocked,
                word: None,
                kind: Some(AgentKind::Permission),
                progress: None,
                msg: None,
                title: None,
                app: None,
                turn: 1,
                changed_ms: None,
            }),
            subscribed: None,
            prompt_refusal: None,
            name: "claude".to_string(),
        };
        let terminals = Terminals {
            terminals: vec![blocked],
            spaces: vec![SpaceInfo {
                id: "/work".to_string(),
                kind: SpaceKind::Folder,
                terminals: vec![TermId("t1".to_string())],
                name: "work".to_string(),
                sessions: Vec::new(),
            }],
            ..list()
        };
        write_message(&mut rig.daemon, &DaemonMessage::Terminals(terminals)).expect("write");
        let deadline = Instant::now() + WAIT;
        let spaces = loop {
            let spaces = events.0.lock().expect("registry").snapshot().hosts[0]
                .spaces
                .clone();
            if !spaces.is_empty() || Instant::now() > deadline {
                break spaces;
            }
            thread::yield_now();
        };
        assert_eq!(spaces.len(), 1);
        assert_eq!(spaces[0].key.path, "/work");
        let agent = spaces[0].terminals[0].agent.as_ref().expect("agent");
        assert_eq!(agent.state, AgentState::Blocked);
        assert_eq!(agent.kind, Some(AgentKind::Permission));
        assert!(events.0.lock().expect("registry").snapshot().hosts[0].spaces_live);
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    /// The Trackers, by their number of items, and the terminal lists handed over, as they came.
    #[derive(Default)]
    struct TrackerEvents(Mutex<Vec<String>>);

    impl HostEvents for TrackerEvents {
        fn connection(&self, _name: &str, _state: ConnectionState) {}
        fn host_id(&self, _name: &str, _host_id: &HostId) {}
        fn spaces(&self, _: &HostId, _: Vec<SpaceView>, _: BackendView) {
            self.0.lock().expect("events").push("spaces".to_string());
        }
        fn questions(&self, _: &HostId, list: combine_protocol::Questions) {
            let event = format!("{} questions", list.total);
            self.0.lock().expect("events").push(event);
        }
        fn tracker(&self, _: &HostId, items: Option<Vec<combine_protocol::TrackerItem>>) {
            let event = format!("tracker of {:?}", items.map(|items| items.len()));
            self.0.lock().expect("events").push(event);
        }
    }

    /// The events of a session the daemon sends `messages` in.
    fn tracker_events(messages: &[DaemonMessage]) -> Vec<String> {
        let events = Arc::new(TrackerEvents::default());
        let mut rig = start(events.clone());
        read_client(&mut rig.daemon);
        for message in messages {
            write_message(&mut rig.daemon, message).expect("write");
        }
        assert_eq!(end_session(rig), SessionEnd::Closed);
        let events = events.0.lock().expect("events");
        events.clone()
    }

    /// Only the first terminal list of a connection says that the host has no items, and only
    /// when no Tracker came before it.
    #[test]
    fn only_a_first_terminal_list_empties_the_tracker() {
        let terminals = || DaemonMessage::Terminals(list());
        let refused = || {
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::Internal,
                message: "no list now".to_string(),
                request: Some(RequestId(1)),
                attachment: None,
            })
        };
        let tracker = |items| DaemonMessage::Tracker(combine_protocol::Tracker { items });
        assert_eq!(tracker_events(&[]), [""; 0]);
        assert_eq!(tracker_events(&[refused()]), [""; 0]);
        assert_eq!(
            tracker_events(&[refused(), terminals(), terminals()]),
            ["tracker of Some(0)", "0 questions", "spaces", "spaces"]
        );
        // There are items, though they were too many to send.
        assert_eq!(
            tracker_events(&[tracker(None), terminals(), terminals()]),
            ["tracker of None", "0 questions", "spaces", "spaces"]
        );
        // The one tracker event is the message itself.
        assert_eq!(
            tracker_events(&[
                tracker(Some(Vec::new())),
                terminals(),
                refused(),
                terminals()
            ]),
            ["tracker of Some(0)", "0 questions", "spaces", "spaces"]
        );
        // Questions that came first stay, however many terminal lists follow.
        let questions = DaemonMessage::Questions(combine_protocol::Questions {
            total: 2,
            questions: Vec::new(),
        });
        assert_eq!(
            tracker_events(&[questions, terminals(), terminals()]),
            ["2 questions", "tracker of Some(0)", "spaces", "spaces"]
        );
    }

    #[test]
    fn outbound_send_reaches_writer_while_reader_blocked() {
        let (events, _rx) = RecordingEvents::new();
        let mut rig = start(events);
        read_client(&mut rig.daemon);
        let sent = rig
            .outbound
            .send(&host_id(HOST_A), RequestKind::Terminals, |request| {
                ClientMessage::WatchTerminals(WatchTerminals { request })
            })
            .expect("registered");
        assert_eq!(watch_request(read_client(&mut rig.daemon)), sent);
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn send_without_session_is_not_connected() {
        let outbound = Outbound::default();
        let result = outbound.send(&host_id(HOST_A), RequestKind::Terminals, |request| {
            ClientMessage::WatchTerminals(WatchTerminals { request })
        });
        assert_eq!(result, Err(SendError::NotConnected));
    }

    #[test]
    fn session_end_unregisters_and_joins_writer() {
        let (events, _rx) = RecordingEvents::new();
        let mut rig = start(events);
        read_client(&mut rig.daemon);
        let outbound = Arc::clone(&rig.outbound);
        assert_eq!(end_session(rig), SessionEnd::Closed);
        let result = outbound.send(&host_id(HOST_A), RequestKind::Terminals, |request| {
            ClientMessage::WatchTerminals(WatchTerminals { request })
        });
        assert_eq!(result, Err(SendError::NotConnected));
    }

    /// Counts the writes a writer entered and the ones that returned.
    #[derive(Default)]
    struct WriteGate {
        entered: AtomicU64,
        returned: AtomicU64,
    }

    impl WriteGate {
        /// Waits until one write has been in progress, the same one, for a while: the writer
        /// is blocked in it. Panics if that doesn't happen within [`WAIT`].
        fn wait_blocked(&self) {
            let deadline = Instant::now() + WAIT;
            let mut seen = None;
            let mut since = Instant::now();
            while Instant::now() < deadline {
                let entered = self.entered.load(SeqCst);
                let in_write = entered == self.returned.load(SeqCst) + 1;
                if in_write && seen == Some(entered) {
                    if since.elapsed() >= Duration::from_millis(300) {
                        return;
                    }
                } else {
                    seen = in_write.then_some(entered);
                    since = Instant::now();
                }
                thread::sleep(Duration::from_millis(10));
            }
            panic!("the writer never blocked in a write");
        }
    }

    struct GatedWriter<'a> {
        inner: &'a mut (dyn Write + Send),
        gate: Arc<WriteGate>,
    }

    impl Write for GatedWriter<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.gate.entered.fetch_add(1, SeqCst);
            let written = self.inner.write(buf);
            self.gate.returned.fetch_add(1, SeqCst);
            written
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.inner.flush()
        }
    }

    /// Runs a live session over a connector's `link`, with far more queued for the writer than
    /// any socket or pipe buffer holds, so the writer blocks while the peer reads nothing. The
    /// link's own write ender is the one the session gets.
    fn run_blocked_session(link: Link) -> (Arc<WriteGate>, mpsc::Receiver<SessionEnd>) {
        let host = host_id(HOST_A);
        let outbound = Arc::new(Outbound::default());
        let attachments = Arc::new(Attachments::new(RecordingTerminalSink::new()));
        let mut phase = LivePhase::new(Arc::clone(&outbound), attachments);
        phase.prepare(&host);
        // 256 KiB, past a 16 KiB socket pair and a 64 KiB pipe.
        let space = "s".repeat(1024);
        for _ in 0..256 {
            outbound
                .send(&host, RequestKind::Layout, |request| {
                    ClientMessage::WatchLayout(WatchLayout {
                        request,
                        space: space.clone(),
                    })
                })
                .expect("queued");
        }
        let gate = Arc::new(WriteGate::default());
        let gated = Arc::clone(&gate);
        let (done, ended) = mpsc::channel();
        thread::spawn(move || {
            let mut link = link;
            let (events, _published) = RecordingEvents::new();
            let end_writes = link.end_writes();
            let close_link = link.closer();
            let end = phase.run(SessionIo {
                host_id: &host,
                reader: &mut *link.reader,
                writer: &mut GatedWriter {
                    inner: &mut *link.writer,
                    gate: gated,
                },
                end_writes: &*end_writes,
                close_link,
                events: &*events,
            });
            let _ = done.send(end);
            let _ = link.finish();
        });
        (gate, ended)
    }

    /// #142: the daemon shuts its end down, but keeps it open, while the writer is blocked in a
    /// write. On macOS that write never returns, since the peer drains nothing, so the session
    /// could never join its writer. A local socket link's write ender shuts the write half, which
    /// fails the write.
    #[test]
    fn a_local_session_ends_while_its_writer_is_blocked_on_a_shut_down_daemon() {
        let dir = ShortTempDir::new();
        let path = dir.path().join("d.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let link = LocalSocketConnector::new(path, SocketGuardEnv::default())
            .connect()
            .expect("connect");
        let (daemon, _) = listener.accept().expect("accept");
        let (gate, ended) = run_blocked_session(link);
        gate.wait_blocked();
        daemon.shutdown(Shutdown::Both).expect("shut down");
        assert_eq!(
            ended.recv_timeout(WAIT).expect("the session ends"),
            SessionEnd::Closed
        );
        drop(daemon);
    }

    /// Writes a fake `ssh` that waits for `go`, then does `then`, keeping its stdin open and
    /// unread throughout. It ends by becoming `sleep`, so the child the link reaps is the only
    /// process holding stdin, as with a real `ssh`.
    fn ssh_link(dir: &ShortTempDir, then: &str) -> (Link, std::path::PathBuf) {
        let go = dir.path().join("go");
        let ssh = write_fake_ssh(
            dir.path(),
            &format!(
                "while [ ! -e '{}' ]; do sleep 0.05; done\n{then}\nexec sleep 60",
                go.display()
            ),
        );
        let link = SshConnector::new(ssh, "h", "combined")
            .connect()
            .expect("run the fake ssh");
        (link, go)
    }

    /// #142: the `ssh` child closes its stdout but lives on, holding stdin open and unread,
    /// while the writer is blocked on that pipe. Ending the link's writes reaps the child after
    /// the usual wait, which frees the write.
    #[test]
    fn an_ssh_session_ends_when_the_child_closes_stdout_but_holds_stdin() {
        let dir = ShortTempDir::new();
        let (link, go) = ssh_link(&dir, "exec 1>&-");
        let (gate, ended) = run_blocked_session(link);
        gate.wait_blocked();
        std::fs::write(go, b"").expect("go");
        assert_eq!(
            ended.recv_timeout(WAIT).expect("the session ends"),
            SessionEnd::Closed
        );
    }

    /// #142: as above, but the child sends a frame that doesn't decode instead of closing its
    /// stdout.
    #[test]
    fn an_ssh_session_ends_on_a_bad_frame_while_the_child_holds_stdin() {
        let dir = ShortTempDir::new();
        // A two-byte frame: a text message whose JSON is just `{`.
        let (link, go) = ssh_link(&dir, r"printf '\000\000\000\002\001{'");
        let (gate, ended) = run_blocked_session(link);
        gate.wait_blocked();
        std::fs::write(go, b"").expect("go");
        let end = ended.recv_timeout(WAIT).expect("the session ends");
        assert!(matches!(end, SessionEnd::Protocol(_)), "ended with {end:?}");
    }

    #[test]
    fn stale_registration_drop_keeps_newer_session() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (old_tx, _old_rx) = mpsc::channel();
        let (new_tx, new_rx) = mpsc::channel();
        let old = outbound.register(&host, old_tx);
        let _new = outbound.register(&host, new_tx);
        drop(old);
        let request = outbound
            .send(&host, RequestKind::Terminals, |request| {
                ClientMessage::WatchTerminals(WatchTerminals { request })
            })
            .expect("the newer session is still registered");
        assert_eq!(
            new_rx.try_recv().ok(),
            Some(Outgoing::Message(ClientMessage::WatchTerminals(
                WatchTerminals { request }
            )))
        );
    }

    struct LayoutEvents(Arc<RecordingLayoutSink>);

    impl HostEvents for LayoutEvents {
        fn connection(&self, _name: &str, _state: ConnectionState) {}
        fn host_id(&self, _name: &str, _host_id: &HostId) {}
        fn spaces(&self, _host_id: &HostId, _spaces: Vec<SpaceView>, _backend: BackendView) {}
        fn layout(&self, host_id: &HostId, request: Option<RequestId>, snapshot: LayoutSnapshot) {
            self.0.layout(host_id, request, snapshot);
        }
        fn layout_error(
            &self,
            host_id: &HostId,
            request: RequestId,
            code: ErrorCode,
            message: String,
        ) {
            self.0.layout_error(host_id, request, code, message);
        }
        fn layout_disconnected(&self, host_id: &HostId) {
            self.0.layout_disconnected(host_id);
        }
        fn panels(&self, host_id: &HostId, panels: Panels) {
            self.0.panels(host_id, panels);
        }
        fn space_plugins(&self, host_id: &HostId, plugins: SpacePlugins) {
            self.0.space_plugins(host_id, plugins);
        }
        fn panel_reply(&self, host_id: &HostId, reply: PanelReply) {
            self.0.panel_reply(host_id, reply);
        }
        fn panel_result_append(&self, host_id: &HostId, append: &PanelResultAppend) {
            self.0.panel_result_append(host_id, append);
        }
    }

    fn layout_rig() -> (Rig, mpsc::Receiver<LayoutEvent>) {
        let (sink, received) = RecordingLayoutSink::new();
        let mut rig = start(Arc::new(LayoutEvents(sink)));
        read_client(&mut rig.daemon);
        (rig, received)
    }

    #[test]
    fn current_kind_reply_survives_request_kind_eviction() {
        let (mut rig, received) = layout_rig();
        let host = host_id(HOST_A);
        let hash = "ab".repeat(32);
        let lookup = |request| {
            ClientMessage::GetKind(GetKind {
                request,
                hash: hash.clone(),
            })
        };
        let request = rig
            .outbound
            .send(&host, RequestKind::Panel, lookup)
            .expect("queue the lookup");
        assert_eq!(read_client(&mut rig.daemon), lookup(request));
        assert_eq!(
            rig.outbound.kind_of(&host, request),
            Some(RequestKind::Panel)
        );

        // Fill the 1,024 remembered slots with newer requests while the lookup is unanswered.
        for _ in 0..1024 {
            rig.outbound
                .send(&host, RequestKind::Layout, |request| {
                    ClientMessage::WatchLayout(WatchLayout {
                        request,
                        space: "/work".to_string(),
                    })
                })
                .expect("queue a newer request");
            read_client(&mut rig.daemon);
        }
        assert_eq!(rig.outbound.kind_of(&host, request), None);

        let reply = Kind {
            request,
            hash,
            definition: KindDefinition::new(r#"{"view":{}}"#.to_string()).expect("definition"),
        };
        write_message(&mut rig.daemon, &DaemonMessage::Kind(reply.clone())).expect("write");
        // This later event makes a dropped reply an assertion failure rather than a timeout.
        let layout = snapshot(3);
        write_message(
            &mut rig.daemon,
            &DaemonMessage::Layout(Layout {
                request: None,
                layout: layout.clone(),
            }),
        )
        .expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host.clone(), PanelReply::Kind(reply))
        );
        assert_eq!(recv(&received), LayoutEvent::Layout(host, None, layout));
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn a_retired_session_cannot_answer_the_current_sessions_kind_request_or_disconnect_it() {
        let (sink, received) = RecordingLayoutSink::new();
        let events: Arc<dyn HostEvents> = Arc::new(LayoutEvents(sink));
        let mut retired = start(Arc::clone(&events));
        read_client(&mut retired.daemon);
        let mut current = start_on(
            events,
            Arc::clone(&retired.outbound),
            Arc::clone(&retired.attachments),
            Arc::clone(&retired.terminals),
        );
        read_client(&mut current.daemon);
        let host = host_id(HOST_A);
        let hash = "ab".repeat(32);
        let request = current
            .outbound
            .send(&host, RequestKind::Panel, |request| {
                ClientMessage::GetKind(GetKind {
                    request,
                    hash: hash.clone(),
                })
            })
            .expect("registered");
        assert_eq!(
            read_client(&mut current.daemon),
            ClientMessage::GetKind(GetKind {
                request,
                hash: hash.clone()
            })
        );
        let answer = |definition: &str| Kind {
            request,
            hash: hash.clone(),
            definition: KindDefinition::new(definition.to_string()).expect("definition"),
        };
        write_message(
            &mut retired.daemon,
            &DaemonMessage::Kind(answer(r#"{"view":null}"#)),
        )
        .expect("write retired reply with the current ID");
        write_message(
            &mut retired.daemon,
            &error_for(request, ErrorCode::InvalidRequest, "retired error"),
        )
        .expect("write retired error with the current ID");
        // Half-close so the reader processes the replies before it tries to announce its end.
        retired
            .daemon
            .shutdown(Shutdown::Write)
            .expect("close writes");
        assert_eq!(
            retired.ended.recv_timeout(WAIT).expect("session end"),
            SessionEnd::Closed
        );
        assert!(
            received.try_recv().is_err(),
            "nothing from the retired session"
        );

        let reply = answer(r#"{"view":{}}"#);
        write_message(&mut current.daemon, &DaemonMessage::Kind(reply.clone())).expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host, PanelReply::Kind(reply))
        );
        assert_eq!(end_session(current), SessionEnd::Closed);
    }

    fn snapshot(revision: u64) -> LayoutSnapshot {
        LayoutSnapshot {
            space: "/work".to_string(),
            layout_revision: revision,
            tabs: vec![LayoutTab {
                id: "main".to_string(),
                name: None,
                root: LayoutNode::Tile {
                    id: "t1".to_string(),
                    panels: vec!["p1".to_string()],
                    active: Some("p1".to_string()),
                },
            }],
            read_only: false,
            error: None,
            dropped: None,
        }
    }

    #[test]
    fn layout_push_reaches_layout_sink() {
        let (mut rig, received) = layout_rig();
        let pushed = Layout {
            request: None,
            layout: snapshot(3),
        };
        write_message(&mut rig.daemon, &DaemonMessage::Layout(pushed)).expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::Layout(host_id(HOST_A), None, snapshot(3))
        );
        let replied = rig
            .outbound
            .send(&host_id(HOST_A), RequestKind::Layout, |request| {
                ClientMessage::MutateLayout(MutateLayout {
                    request,
                    space: "/work".to_string(),
                    base_layout_revision: 3,
                    ops: Vec::new(),
                })
            })
            .expect("registered");
        read_client(&mut rig.daemon);
        let reply = Layout {
            request: Some(replied),
            layout: snapshot(4),
        };
        write_message(&mut rig.daemon, &DaemonMessage::Layout(reply)).expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::Layout(host_id(HOST_A), Some(replied), snapshot(4))
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    fn error_for(request: RequestId, code: ErrorCode, message: &str) -> DaemonMessage {
        DaemonMessage::Error(ErrorMessage {
            code,
            message: message.to_string(),
            request: Some(request),
            attachment: None,
        })
    }

    #[test]
    fn layout_error_routed_by_request_kind() {
        let (mut rig, received) = layout_rig();
        let host = host_id(HOST_A);
        let watch = rig
            .outbound
            .send(&host, RequestKind::Layout, |request| {
                ClientMessage::WatchLayout(WatchLayout {
                    request,
                    space: "/nope".to_string(),
                })
            })
            .expect("registered");
        read_client(&mut rig.daemon);
        write_message(
            &mut rig.daemon,
            &error_for(
                RequestId(1),
                ErrorCode::InvalidRequest,
                "not a layout error",
            ),
        )
        .expect("write");
        write_message(
            &mut rig.daemon,
            &error_for(watch, ErrorCode::UnknownSpace, "no such\nspace"),
        )
        .expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::Error(
                host,
                watch,
                ErrorCode::UnknownSpace,
                "no such space".to_string()
            )
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
        assert_eq!(recv(&received), LayoutEvent::Disconnected(host_id(HOST_A)));
    }

    #[test]
    fn unrouted_errors_do_not_reach_layout_error() {
        let (mut rig, received) = layout_rig();
        let host = host_id(HOST_A);
        let watch = rig
            .outbound
            .send(&host, RequestKind::Layout, |request| {
                ClientMessage::WatchLayout(WatchLayout {
                    request,
                    space: "/work".to_string(),
                })
            })
            .expect("registered");
        read_client(&mut rig.daemon);
        write_message(
            &mut rig.daemon,
            &error_for(RequestId(99), ErrorCode::UnknownSpace, "never sent"),
        )
        .expect("write");
        write_message(
            &mut rig.daemon,
            &DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::Internal,
                message: "no request".to_string(),
                request: None,
                attachment: None,
            }),
        )
        .expect("write");
        write_message(
            &mut rig.daemon,
            &error_for(watch, ErrorCode::StaleLayout, "sentinel"),
        )
        .expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::Error(host, watch, ErrorCode::StaleLayout, "sentinel".to_string())
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    struct SpawnEvents(Arc<RecordingSpawnSink>);

    impl HostEvents for SpawnEvents {
        fn connection(&self, _name: &str, _state: ConnectionState) {}
        fn host_id(&self, _name: &str, _host_id: &HostId) {}
        fn spaces(&self, _host_id: &HostId, _spaces: Vec<SpaceView>, _backend: BackendView) {}
        fn spawn_reply(&self, host_id: &HostId, reply: SpawnReply) {
            self.0.spawn_reply(host_id, reply);
        }
    }

    /// Routes spawn replies to one sink and layout traffic to another.
    struct BothEvents(SpawnEvents, LayoutEvents);

    impl HostEvents for BothEvents {
        fn connection(&self, _name: &str, _state: ConnectionState) {}
        fn host_id(&self, _name: &str, _host_id: &HostId) {}
        fn spaces(&self, _host_id: &HostId, _spaces: Vec<SpaceView>, _backend: BackendView) {}
        fn layout_error(
            &self,
            host_id: &HostId,
            request: RequestId,
            code: ErrorCode,
            message: String,
        ) {
            self.1.layout_error(host_id, request, code, message);
        }
        fn spawn_reply(&self, host_id: &HostId, reply: SpawnReply) {
            self.0.spawn_reply(host_id, reply);
        }
    }

    fn spawn_rig() -> (Rig, mpsc::Receiver<(HostId, SpawnReply)>) {
        let (sink, received) = RecordingSpawnSink::new();
        let mut rig = start(Arc::new(SpawnEvents(sink)));
        read_client(&mut rig.daemon);
        (rig, received)
    }

    #[test]
    fn spawn_replies_reach_spawn_sink() {
        let (mut rig, received) = spawn_rig();
        let templates = Templates {
            request: RequestId(2),
            space: "/work".to_string(),
            templates: vec![TemplateInfo {
                panel: "claude".to_string(),
                title: None,
                slot: "claude".to_string(),
                argv: vec!["claude".to_string()],
                env: BTreeMap::new(),
                cwd: String::new(),
                hash: "0".repeat(64),
            }],
            skipped: Vec::new(),
            error: None,
        };
        let spawned = Spawned {
            request: RequestId(3),
            space: "/work".to_string(),
            terminal: TermId("t12".to_string()),
            instance: None,
        };
        write_message(
            &mut rig.daemon,
            &DaemonMessage::Templates(templates.clone()),
        )
        .expect("write");
        write_message(&mut rig.daemon, &DaemonMessage::Spawned(spawned.clone())).expect("write");
        let host = host_id(HOST_A);
        assert_eq!(
            recv(&received),
            (host.clone(), SpawnReply::Templates(templates))
        );
        assert_eq!(recv(&received), (host, SpawnReply::Spawned(spawned)));
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn spawn_error_routed_by_request_kind() {
        let (spawn_sink, spawn_received) = RecordingSpawnSink::new();
        let (layout_sink, layout_received) = RecordingLayoutSink::new();
        let mut rig = start(Arc::new(BothEvents(
            SpawnEvents(spawn_sink),
            LayoutEvents(layout_sink),
        )));
        read_client(&mut rig.daemon);
        let host = host_id(HOST_A);
        let layout = rig
            .outbound
            .send(&host, RequestKind::Layout, |request| {
                ClientMessage::WatchLayout(WatchLayout {
                    request,
                    space: "/work".to_string(),
                })
            })
            .expect("registered");
        let spawn = rig
            .outbound
            .send(&host, RequestKind::Spawn, |request| {
                ClientMessage::ListTemplates(ListTemplates {
                    request,
                    space: "/work".to_string(),
                })
            })
            .expect("registered");
        read_client(&mut rig.daemon);
        read_client(&mut rig.daemon);
        write_message(
            &mut rig.daemon,
            &error_for(RequestId(1), ErrorCode::Internal, "the watch"),
        )
        .expect("write");
        write_message(
            &mut rig.daemon,
            &error_for(RequestId(99), ErrorCode::Internal, "never sent"),
        )
        .expect("write");
        write_message(
            &mut rig.daemon,
            &error_for(spawn, ErrorCode::CwdRefused, "no\ngo"),
        )
        .expect("write");
        write_message(
            &mut rig.daemon,
            &error_for(layout, ErrorCode::UnknownSpace, "no such space"),
        )
        .expect("write");
        assert_eq!(
            recv(&spawn_received),
            (
                host.clone(),
                SpawnReply::Error {
                    request: spawn,
                    code: ErrorCode::CwdRefused,
                    message: "no go".to_string(),
                }
            )
        );
        assert_eq!(
            recv(&layout_received),
            LayoutEvent::Error(
                host,
                layout,
                ErrorCode::UnknownSpace,
                "no such space".to_string()
            )
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
        assert_eq!(
            recv(&spawn_received),
            (host_id(HOST_A), SpawnReply::Disconnected)
        );
        assert!(spawn_received.try_recv().is_err());
        assert!(layout_received.try_recv().is_err());
    }

    #[test]
    fn session_end_reports_spawn_disconnected() {
        let (rig, received) = spawn_rig();
        assert!(received.try_recv().is_err());
        assert_eq!(end_session(rig), SessionEnd::Closed);
        assert_eq!(recv(&received), (host_id(HOST_A), SpawnReply::Disconnected));
    }

    struct PageEvents(mpsc::Sender<(u64, PageTraffic)>);

    impl HostEvents for PageEvents {
        fn connection(&self, _: &str, _: ConnectionState) {}
        fn host_id(&self, _: &str, _: &HostId) {}
        fn spaces(&self, _: &HostId, _: Vec<SpaceView>, _: BackendView) {}
        fn page_traffic(&self, _: &HostId, native_session: u64, traffic: PageTraffic) {
            self.0.send((native_session, traffic)).unwrap();
        }
    }

    #[test]
    fn page_traffic_goes_on_from_the_first_list_to_the_end_of_the_session() {
        let (tx, rx) = mpsc::channel();
        let mut rig = start(Arc::new(PageEvents(tx)));
        read_client(&mut rig.daemon);
        let changed = combine_protocol::PageChanged {
            space: "/work".to_string(),
            panel: "page".to_string(),
            version: Some("v".to_string()),
            allowed: true,
            key: Some("k".to_string()),
            edition: None,
            problem: false,
        };
        write_daemon(&mut rig, DaemonMessage::Terminals(list()));
        write_daemon(&mut rig, DaemonMessage::Terminals(list()));
        write_daemon(&mut rig, DaemonMessage::PageChanged(changed.clone()));
        let (session, first) = recv(&rx);
        assert_eq!(first, PageTraffic::Connected);
        assert_eq!(recv(&rx), (session, PageTraffic::Changed(changed)));

        let request = rig
            .outbound
            .send(&host_id(HOST_A), RequestKind::Page, |request| {
                ClientMessage::PageVersion(combine_protocol::PageVersion {
                    request,
                    space: "/work".to_string(),
                    panel: "page".to_string(),
                    version: "v".to_string(),
                })
            })
            .expect("registered");
        read_client(&mut rig.daemon);
        let files = combine_protocol::PageFiles {
            request,
            space: "/work".to_string(),
            panel: "page".to_string(),
            version: "v".to_string(),
            key: "k".to_string(),
            edition: None,
            hosts: Vec::new(),
            files: Vec::new(),
        };
        let data = combine_protocol::PageData {
            request,
            offset: 0,
            size: 1,
            bytes: vec![1],
        };
        write_daemon(&mut rig, DaemonMessage::PageFiles(files.clone()));
        write_daemon(&mut rig, DaemonMessage::PageData(data.clone()));
        let problem = combine_protocol::PageProblem {
            request,
            space: "/work".to_string(),
            panel: "page".to_string(),
            version: "v".to_string(),
            key: "k".to_string(),
        };
        write_daemon(&mut rig, DaemonMessage::PageProblem(problem.clone()));
        let bytes = 1;
        let arrived = combine_protocol::PageDataArrived { request, bytes };
        write_daemon(&mut rig, DaemonMessage::PageDataArrived(arrived));
        let arrived = combine_protocol::PagePartArrived { run: 7, bytes };
        write_daemon(&mut rig, DaemonMessage::PagePartArrived(arrived));
        write_daemon(
            &mut rig,
            error_for(request, ErrorCode::VersionChanged, "it\nchanged"),
        );
        assert_eq!(recv(&rx), (session, PageTraffic::Files(files)));
        assert_eq!(recv(&rx), (session, PageTraffic::Data(data)));
        assert_eq!(recv(&rx), (session, PageTraffic::Problem(problem)));
        assert_eq!(recv(&rx), (session, PageTraffic::Arrived(request)));
        assert_eq!(recv(&rx), (session, PageTraffic::PartArrived(7)));
        let error = PageTraffic::Error {
            request,
            code: ErrorCode::VersionChanged,
            message: "it changed".to_string(),
        };
        assert_eq!(recv(&rx), (session, error));
        assert_eq!(end_session(rig), SessionEnd::Closed);
        assert_eq!(recv(&rx), (session, PageTraffic::Disconnected));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_page_gets_its_result_however_much_else_is_asked_meanwhile() {
        let (tx, rx) = mpsc::channel();
        let mut rig = start(Arc::new(PageEvents(tx)));
        read_client(&mut rig.daemon);
        write_daemon(&mut rig, DaemonMessage::Terminals(list()));
        assert_eq!(recv(&rx).1, PageTraffic::Connected);
        let pull = |request| {
            ClientMessage::GetPanelResult(combine_protocol::GetPanelResult {
                request,
                space: "/work".to_string(),
                panel: "page".to_string(),
                result_id: 5,
            })
        };
        let [good, gone] = [(); 2].map(|()| {
            let sent = rig.outbound.send(&host_id(HOST_A), RequestKind::Page, pull);
            read_client(&mut rig.daemon);
            sent.expect("registered")
        });
        for _ in 0..1_100 {
            let version = |request| {
                ClientMessage::PageVersion(combine_protocol::PageVersion {
                    request,
                    space: "/work".to_string(),
                    panel: "page".to_string(),
                    version: "v".to_string(),
                })
            };
            let sent = rig
                .outbound
                .send(&host_id(HOST_A), RequestKind::Page, version);
            sent.expect("registered");
            read_client(&mut rig.daemon);
        }
        let result = PanelResult {
            request: good,
            space: "/work".to_string(),
            panel: "page".to_string(),
            result_id: 5,
            descriptor_hash: String::new(),
            kind_hash: None,
            descriptor: ResultDescriptor {
                record_type: "combine/page@1".to_string(),
                columns: None,
                x_axis: None,
                y_axis: None,
            },
            result: ResultJson::new("{}".to_string()).unwrap(),
            appended: 0,
            lines_dropped: 0,
            stream: None,
        };
        write_daemon(&mut rig, DaemonMessage::PanelResult(result.clone()));
        write_daemon(&mut rig, error_for(gone, ErrorCode::ResultGone, "gone"));
        assert_eq!(recv(&rx).1, PageTraffic::Result(Box::new(result)));
        let error = PageTraffic::Error {
            request: gone,
            code: ErrorCode::ResultGone,
            message: "gone".to_string(),
        };
        assert_eq!(recv(&rx).1, error);
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn page_traffic_of_a_replaced_session_ends_with_the_replacement() {
        let (tx, rx) = mpsc::channel();
        let mut rig = start(Arc::new(PageEvents(tx)));
        read_client(&mut rig.daemon);
        write_daemon(&mut rig, DaemonMessage::Terminals(list()));
        let (session, first) = recv(&rx);
        assert_eq!(first, PageTraffic::Connected);
        // The next session took the host over and hasn't said anything yet.
        let (next, _queue) = mpsc::channel();
        let replacement = rig.outbound.register(&host_id(HOST_A), next);
        let revoked = combine_protocol::PageChanged {
            space: "/work".to_string(),
            panel: "page".to_string(),
            version: Some("v".to_string()),
            allowed: false,
            key: None,
            edition: None,
            problem: false,
        };
        write_daemon(&mut rig, DaemonMessage::PageChanged(revoked));
        end_session(rig);
        assert_eq!(recv(&rx), (session, PageTraffic::Disconnected));
        assert!(rx.try_recv().is_err());
        drop(replacement);
    }

    fn panel_content(request: RequestId) -> Panel {
        Panel {
            request,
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
    fn panels_and_panel_replies_route_to_the_events() {
        use crate::hosts::{
            outbound::DetailCall,
            panels::{DetailEvent, DetailReply},
        };
        use combine_protocol::{SpaceManagementOutcome, SpaceManagementResult};

        let (mut rig, received) = layout_rig();
        let host = host_id(HOST_A);
        let list = Panels {
            request: Some(RequestId(7)),
            space: "/work".to_string(),
            panels: vec![PanelSummary {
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
            }],
            closed: Vec::new(),
            skipped: Vec::new(),
            error: None,
        };
        write_message(&mut rig.daemon, &DaemonMessage::Panels(list.clone())).expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::Panels(host.clone(), list.clone())
        );
        let push = Panels {
            request: None,
            ..list
        };
        write_message(&mut rig.daemon, &DaemonMessage::Panels(push.clone())).expect("write");
        assert_eq!(recv(&received), LayoutEvent::Panels(host.clone(), push));
        let fetched = rig
            .outbound
            .send(&host, RequestKind::Panel, |request| {
                ClientMessage::GetPanel(GetPanel {
                    request,
                    space: "/work".to_string(),
                    panel: "gone".to_string(),
                    from: None,
                })
            })
            .expect("registered");
        read_client(&mut rig.daemon);
        let panel = panel_content(RequestId(9));
        write_message(&mut rig.daemon, &DaemonMessage::Panel(panel.clone())).expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host.clone(), PanelReply::Panel(panel))
        );
        write_message(
            &mut rig.daemon,
            &error_for(fetched, ErrorCode::UnknownPanel, "the space\nhas no panel"),
        )
        .expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(
                host,
                PanelReply::Error {
                    request: fetched,
                    code: ErrorCode::UnknownPanel,
                    message: "the space has no panel".to_string(),
                }
            )
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);

        const TOKEN: &str = "0123456789abcdef0123456789abcdef";
        let (tx, rx) = mpsc::channel();
        let mut rig = start(Arc::new(ScopedEvents(tx)));
        read_client(&mut rig.daemon);
        watch_detail_space(&mut rig, &rx);
        let activation = enqueue_detail(&mut rig, 1, TOKEN);
        let next = || rx.recv_timeout(WAIT).unwrap().2;
        write_daemon(&mut rig, opened_detail(activation, "selected_issue"));
        let SessionPanels::DetailSelection {
            admission: Some(admission),
            ..
        } = next()
        else {
            panic!("expected an admitted detail selection");
        };
        assert!(admission.receipt_sent());
        write_daemon(&mut rig, detail_snapshot(activation, 7));
        assert!(matches!(next(), SessionPanels::Detail(m) if m.activation == activation));
        let call = |op| {
            rig.outbound
                .detail_call(&host_id(HOST_A), 1, "/work".into(), TOKEN.into(), op)
        };
        assert_eq!(call(DetailCall::Adopt {}).unwrap(), None);
        let hash = "ef".repeat(32);
        let request = call(DetailCall::GetKind {
            call_id: 1,
            hash: hash.clone(),
        })
        .unwrap()
        .unwrap();
        assert!(is_private_request(request));
        assert!(matches!(
            read_client(&mut rig.daemon),
            ClientMessage::GetKind(m) if m.request == request
        ));

        let management = DaemonMessage::SpaceManagementResult(SpaceManagementResult {
            request,
            result: SpaceManagementOutcome::Inventory { spaces: vec![] },
        });
        assert!(matches!(
            PanelTraffic::classify(management.clone()),
            PanelTraffic::Ordinary(message) if message == management
        ));
        write_daemon(&mut rig, management);
        panel_barrier(&mut rig, &rx);

        let kind = Kind {
            request,
            hash,
            definition: KindDefinition::new("{}".into()).unwrap(),
        };
        write_daemon(&mut rig, DaemonMessage::Kind(kind.clone()));
        write_daemon(
            &mut rig,
            DaemonMessage::Panels(Panels {
                request: None,
                space: "/work".into(),
                panels: vec![],
                closed: vec![],
                skipped: vec![],
                error: None,
            }),
        );
        assert!(matches!(next(), SessionPanels::Detail(m)
            if m.activation == activation && matches!(&m.event,
                DetailEvent::Reply { call_id: 1, reply: DetailReply::Kind(reply) } if reply == &kind
            )
        ));
        assert!(matches!(next(), SessionPanels::List(_)));
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    fn space_plugins_message(request: Option<RequestId>) -> SpacePlugins {
        SpacePlugins {
            request,
            space: "/work".to_string(),
            plugins: Vec::new(),
            skipped: Vec::new(),
            settings: SettingsListing {
                state: SettingsState::Missing,
                values: BTreeMap::new(),
                reason: None,
            },
        }
    }

    #[test]
    fn space_plugins_reaches_the_layout_sink() {
        let (mut rig, received) = layout_rig();
        let host = host_id(HOST_A);
        let answer = space_plugins_message(Some(RequestId(7)));
        write_message(
            &mut rig.daemon,
            &DaemonMessage::SpacePlugins(answer.clone()),
        )
        .expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::SpacePlugins(host.clone(), answer)
        );
        let push = space_plugins_message(None);
        write_message(&mut rig.daemon, &DaemonMessage::SpacePlugins(push.clone())).expect("write");
        assert_eq!(recv(&received), LayoutEvent::SpacePlugins(host, push));
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn panel_created_files_and_setting_saved_reach_the_panel_sink() {
        let (mut rig, received) = layout_rig();
        let host = host_id(HOST_A);
        let created = PanelCreated {
            request: RequestId(21),
            space: "/work".to_string(),
            panel: "panel-3".to_string(),
        };
        write_message(
            &mut rig.daemon,
            &DaemonMessage::PanelCreated(created.clone()),
        )
        .expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host.clone(), PanelReply::Created(created))
        );
        let files = Files {
            request: RequestId(23),
            space: "/work".to_string(),
            files: vec!["README.md".to_string()],
            truncated: true,
        };
        write_message(&mut rig.daemon, &DaemonMessage::Files(files.clone())).expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host.clone(), PanelReply::Files(files))
        );
        let found = FileBase {
            request: RequestId(24),
            path: "docs/plan.md".to_string(),
            base: Some("origin/main".to_string()),
            commit: Some("ab".repeat(20)),
            result: FileBaseResult::Same,
        };
        write_message(&mut rig.daemon, &DaemonMessage::FileBase(found.clone())).expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host.clone(), PanelReply::FileBase(found))
        );
        let saved = SettingSaved {
            request: RequestId(22),
            space: "/work".to_string(),
            key: "gh.state".to_string(),
            approved: true,
        };
        write_message(&mut rig.daemon, &DaemonMessage::SettingSaved(saved.clone())).expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host, PanelReply::SettingSaved(saved))
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn panel_closed_and_panel_pinned_reach_the_panel_sink() {
        let (mut rig, received) = layout_rig();
        let host = host_id(HOST_A);
        let closed = PanelClosed {
            request: RequestId(11),
            space: "/work".to_string(),
            panel: "notes".to_string(),
        };
        write_message(&mut rig.daemon, &DaemonMessage::PanelClosed(closed.clone())).expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host.clone(), PanelReply::Closed(closed))
        );
        let pinned = PanelPinned {
            request: RequestId(12),
            space: "/work".to_string(),
            panel: "notes".to_string(),
        };
        write_message(&mut rig.daemon, &DaemonMessage::PanelPinned(pinned.clone())).expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host, PanelReply::Pinned(pinned))
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn panel_result_append_reaches_the_layout_sink() {
        let (mut rig, received) = layout_rig();
        let append = PanelResultAppend {
            space: "/work".to_string(),
            panel: "log".to_string(),
            result_id: 3,
            from_seq: 10,
            records: RecordsJson::new(r#"[{"text":"a"}]"#.to_string()).expect("records"),
            lines_dropped: 1,
            kept: None,
            updated_ms: None,
        };
        write_message(
            &mut rig.daemon,
            &DaemonMessage::PanelResultAppend(append.clone()),
        )
        .expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelResultAppend(host_id(HOST_A), append)
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn panel_result_manifest_and_approval_reach_the_panel_sink() {
        let (mut rig, received) = layout_rig();
        let host = host_id(HOST_A);
        let result = PanelResult {
            request: RequestId(14),
            space: "/work".to_string(),
            panel: "prs".to_string(),
            result_id: 3,
            descriptor_hash: "ab".repeat(32),
            kind_hash: None,
            descriptor: ResultDescriptor {
                record_type: "combine/row@1".to_string(),
                columns: None,
                x_axis: None,
                y_axis: None,
            },
            result: ResultJson::new("[]".to_string()).expect("result"),
            appended: 0,
            lines_dropped: 0,
            stream: None,
        };
        write_message(&mut rig.daemon, &DaemonMessage::PanelResult(result.clone())).expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host.clone(), PanelReply::Result(result))
        );
        let manifest = ExecutionManifest {
            request: RequestId(15),
            space: "/work".to_string(),
            panel: "prs".to_string(),
            manifest_hash: "cd".repeat(32),
            approved: false,
            manifest: "{}".to_string(),
            params: Vec::new(),
            unapproved_settings: Vec::new(),
            also: Vec::new(),
            every_space: false,
        };
        write_message(
            &mut rig.daemon,
            &DaemonMessage::ExecutionManifest(manifest.clone()),
        )
        .expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host.clone(), PanelReply::Manifest(manifest))
        );
        let approved = PanelApproved {
            request: RequestId(16),
            space: "/work".to_string(),
            panel: "prs".to_string(),
            manifest_hash: "cd".repeat(32),
        };
        write_message(
            &mut rig.daemon,
            &DaemonMessage::PanelApproved(approved.clone()),
        )
        .expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host, PanelReply::Approved(approved))
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn panel_reopened_reaches_the_panel_sink() {
        let (mut rig, received) = layout_rig();
        let reopened = PanelReopened {
            request: RequestId(13),
            space: "/work".to_string(),
            panel: "notes".to_string(),
        };
        write_message(
            &mut rig.daemon,
            &DaemonMessage::PanelReopened(reopened.clone()),
        )
        .expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host_id(HOST_A), PanelReply::Reopened(reopened))
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    struct ActionEvents(Arc<RecordingLayoutSink>);

    impl HostEvents for ActionEvents {
        fn connection(&self, _name: &str, _state: ConnectionState) {}
        fn host_id(&self, _name: &str, _host_id: &HostId) {}
        fn spaces(&self, _host_id: &HostId, _spaces: Vec<SpaceView>, _backend: BackendView) {}
        fn terminal_action_reply(&self, host_id: &HostId, reply: TerminalActionReply) {
            self.0.terminal_action_reply(host_id, reply);
        }
    }

    #[test]
    fn prompt_sent_reaches_the_terminal_action_sink() {
        let (sink, received) = RecordingLayoutSink::new();
        let mut rig = start(Arc::new(ActionEvents(sink)));
        read_client(&mut rig.daemon);
        let sent = PromptSent {
            request: RequestId(31),
            outcome: PromptOutcome::Held,
        };
        write_message(&mut rig.daemon, &DaemonMessage::PromptSent(sent.clone())).expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::TerminalAction(host_id(HOST_A), TerminalActionReply::PromptSent(sent))
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    /// A connection that takes nothing until it is let.
    struct Held {
        writes: mpsc::Sender<()>,
        go: mpsc::Receiver<()>,
        written: Vec<u8>,
    }

    impl Write for Held {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.written.is_empty() {
                let _ = self.writes.send(());
                let _ = self.go.recv_timeout(WAIT);
            }
            self.written.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_key_waits_behind_two_short_groups_of_receipts_however_many_there_are() {
        use combine_protocol::{AttachmentId, Input, StreamRoom, StreamsArrived, STREAMS_MAX};

        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx.clone());
        let session = registration.generation();
        let (writes, writing) = mpsc::channel();
        let (go, held) = mpsc::channel();
        let writer = thread::spawn(move || {
            let mut to = Held {
                writes,
                go: held,
                written: Vec::new(),
            };
            writer_loop(&mut to, rx, &registration);
            to.written
        });
        // As the bytes of every stream come and are taken one at a time.
        let first = u64::MAX - STREAMS_MAX as u64;
        let come = |times| {
            for _ in 0..times {
                for stream in first..u64::MAX {
                    let arrived = StreamsArrived { bytes: 1 };
                    let room = StreamRoom { stream, bytes: 1 };
                    for message in [
                        ClientMessage::StreamsArrived(arrived),
                        ClientMessage::StreamRoom(room),
                    ] {
                        outbound.send_in(&host, session, message).expect("queued");
                    }
                }
            }
        };
        come(1);
        // The first group is on its way, and so many come behind it.
        writing.recv_timeout(WAIT).expect("a write");
        come(100);
        let key = ClientMessage::Input(Input {
            attachment: AttachmentId(1),
            bytes: b"x".to_vec(),
        });
        outbound.send_untracked(&host, key.clone()).expect("queued");
        go.send(()).expect("the writer");
        // All of it is written, and nothing is queued any more.
        let mut last = 0;
        let mut rooms = BTreeMap::new();
        let deadline = Instant::now() + WAIT;
        while !outbound.no_receipts(&host) {
            assert!(Instant::now() < deadline, "receipts are left");
            thread::sleep(Duration::from_millis(1));
        }
        tx.send(Outgoing::Stop).expect("stop");
        let written = writer.join().expect("the writer");
        let mut reader = written.as_slice();
        let (mut arrived, mut ahead) = (0, None);
        while let Some(message) = read_message(&mut reader).expect("a written frame") {
            match message {
                ClientMessage::StreamsArrived(more) => arrived += more.bytes,
                ClientMessage::StreamRoom(more) => {
                    *rooms.entry(more.stream).or_insert(0) += more.bytes;
                }
                message => {
                    assert_eq!(message, key);
                    ahead = Some(last);
                }
            }
            last = written.len() - reader.len();
        }
        let ahead = ahead.expect("the key");
        assert!(ahead < 2 * 1024, "{ahead} bytes are ahead of the key");
        // None is lost.
        assert_eq!(arrived as usize, 101 * STREAMS_MAX);
        assert_eq!(rooms.len(), STREAMS_MAX);
        assert!(rooms.values().all(|bytes| *bytes == 101), "{rooms:?}");
    }

    #[test]
    fn the_writer_writes_a_batch_back_to_back_and_then_releases_its_image_budget() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx.clone());
        let before = outbound
            .send(&host, RequestKind::Terminals, |request| {
                ClientMessage::WatchTerminals(WatchTerminals { request })
            })
            .expect("sent");
        let chunk = |request, byte| {
            ClientMessage::ImageData(combine_protocol::ImageData {
                request,
                bytes: vec![byte; 3],
            })
        };
        let image = outbound
            .send_image(&host, RequestKind::TerminalAction, |request| {
                vec![chunk(request, 1), chunk(request, 2), chunk(request, 3)]
            })
            .expect("queued");
        assert_eq!(
            outbound.send_image(&host, RequestKind::TerminalAction, |_| Vec::new()),
            Err(SendError::ImageBusy)
        );
        let after = outbound
            .send(&host, RequestKind::Terminals, |request| {
                ClientMessage::WatchTerminals(WatchTerminals { request })
            })
            .expect("sent");
        // The writer runs with the queue still open, so only its writing can free the budget.
        let writer = thread::spawn(move || {
            let mut written = Vec::new();
            writer_loop(&mut written, rx, &registration);
            written
        });
        let deadline = Instant::now() + WAIT;
        loop {
            match outbound.send_image(&host, RequestKind::TerminalAction, |_| Vec::new()) {
                Ok(_) => break,
                Err(SendError::ImageBusy) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("the written batch didn't release the budget: {error}"),
            }
        }
        tx.send(Outgoing::Stop).expect("stop");
        let written = writer.join().expect("the writer");
        let mut reader = written.as_slice();
        let mut messages = Vec::new();
        while let Some(message) =
            read_message::<ClientMessage, _>(&mut reader).expect("a written frame")
        {
            messages.push(message);
        }
        assert_eq!(
            messages,
            [
                ClientMessage::WatchTerminals(WatchTerminals { request: before }),
                chunk(image, 1),
                chunk(image, 2),
                chunk(image, 3),
                ClientMessage::WatchTerminals(WatchTerminals { request: after }),
            ]
        );
    }

    #[test]
    fn image_pasted_reaches_the_terminal_action_sink() {
        let (sink, received) = RecordingLayoutSink::new();
        let mut rig = start(Arc::new(ActionEvents(sink)));
        read_client(&mut rig.daemon);
        let pasted = ImagePasted {
            request: RequestId(32),
            path: "/tmp/files/t7/combine-paste-1.png".to_string(),
        };
        write_message(&mut rig.daemon, &DaemonMessage::ImagePasted(pasted.clone())).expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::TerminalAction(host_id(HOST_A), TerminalActionReply::ImagePasted(pasted))
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn terminal_action_replies_reach_the_layout_sink() {
        let (sink, received) = RecordingLayoutSink::new();
        let mut rig = start(Arc::new(ActionEvents(sink)));
        read_client(&mut rig.daemon);
        let host = host_id(HOST_A);
        let ended = TerminalEnded {
            request: RequestId(21),
            space: "/work".to_string(),
            terminal: TermId("hc:t1".to_string()),
        };
        let removed = TerminalRemoved {
            request: RequestId(22),
            space: "/work".to_string(),
            terminal: TermId("hc:t1".to_string()),
        };
        write_message(
            &mut rig.daemon,
            &DaemonMessage::TerminalEnded(ended.clone()),
        )
        .expect("write");
        write_message(
            &mut rig.daemon,
            &DaemonMessage::TerminalRemoved(removed.clone()),
        )
        .expect("write");
        let asked = rig
            .outbound
            .send(&host, RequestKind::TerminalAction, |request| {
                ClientMessage::EndTerminal(EndTerminal {
                    request,
                    space: "/work".to_string(),
                    terminal: TermId("hc:t2".to_string()),
                })
            })
            .expect("registered");
        read_client(&mut rig.daemon);
        write_message(
            &mut rig.daemon,
            &error_for(asked, ErrorCode::StillRunning, "still\nrunning"),
        )
        .expect("write");
        assert_eq!(
            recv(&received),
            LayoutEvent::TerminalAction(host.clone(), TerminalActionReply::Ended(ended))
        );
        assert_eq!(
            recv(&received),
            LayoutEvent::TerminalAction(host.clone(), TerminalActionReply::Removed(removed))
        );
        assert_eq!(
            recv(&received),
            LayoutEvent::TerminalAction(
                host.clone(),
                TerminalActionReply::Error {
                    request: asked,
                    code: ErrorCode::StillRunning,
                    message: "still running".to_string(),
                }
            )
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
        assert_eq!(
            recv(&received),
            LayoutEvent::TerminalAction(host, TerminalActionReply::Disconnected)
        );
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn a_session_end_sends_layout_disconnected_then_panel_disconnected() {
        let (rig, received) = layout_rig();
        assert_eq!(end_session(rig), SessionEnd::Closed);
        assert_eq!(recv(&received), LayoutEvent::Disconnected(host_id(HOST_A)));
        assert_eq!(
            recv(&received),
            LayoutEvent::PanelReply(host_id(HOST_A), PanelReply::Disconnected)
        );
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn session_end_reports_layout_disconnected() {
        let (rig, received) = layout_rig();
        assert!(received.try_recv().is_err());
        assert_eq!(end_session(rig), SessionEnd::Closed);
        assert_eq!(recv(&received), LayoutEvent::Disconnected(host_id(HOST_A)));
    }

    const STREAM: StreamId = StreamId(1);

    fn options() -> AttachRequestOptions {
        AttachRequestOptions {
            cols: 80,
            rows: 24,
            display: Display {
                foreground: "#ffffff".to_string(),
                background: "#000000".to_string(),
                cursor_color: "#ffffff".to_string(),
                cell_width: 8,
                cell_height: 16,
            },
            observe: false,
            history: 1000,
        }
    }

    fn cursor(attachment: u64, seq: u64) -> Cursor {
        Cursor {
            attachment: AttachmentId(attachment),
            epoch: Epoch(1),
            seq: Seq(seq),
        }
    }

    fn started(attachment: u64) -> DaemonMessage {
        DaemonMessage::Started(Started {
            cursor: cursor(attachment, 0),
            backend_generation: BackendGeneration(1),
            cols: 80,
            rows: 24,
            fidelity: Fidelity::Exact,
            ordered_resizes: true,
        })
    }

    fn output(attachment: u64, seq: u64, bytes: &[u8]) -> DaemonMessage {
        DaemonMessage::Data(Data {
            cursor: cursor(attachment, seq),
            bytes: bytes.to_vec(),
        })
    }

    fn write_daemon(rig: &mut Rig, message: DaemonMessage) {
        write_message(&mut rig.daemon, &message).expect("write");
    }

    const CORE_A: &str = "core-a";

    fn up(instance: &str) -> Delivered {
        Delivered::Connection(true, Some(instance.to_string()))
    }

    fn down() -> Delivered {
        Delivered::Connection(false, None)
    }

    fn list_of(instance: Option<&str>) -> Terminals {
        Terminals {
            backend: BackendInfo {
                id: "herdr-core".to_string(),
                instance: instance.map(str::to_string),
                version: None,
            },
            ..list()
        }
    }

    /// Waits until `STREAM` has been told `expected`, the last delivery it got.
    fn wait_connection(rig: &Rig, expected: Delivered) {
        let deadline = Instant::now() + WAIT;
        loop {
            let last = rig
                .terminals
                .deliveries()
                .into_iter()
                .rev()
                .find(|(stream, d)| *stream == STREAM && matches!(d, Delivered::Connection(..)));
            if last.as_ref().map(|(_, d)| d) == Some(&expected) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "STREAM was last told {last:?}, expected {expected:?}"
            );
            thread::yield_now();
        }
    }

    /// Opens `STREAM`, answers the session's `watch_terminals` with a list naming `instance`,
    /// and waits for the stream to hear the session is ready.
    fn open_ready(rig: &mut Rig, instance: &str) {
        let request = watch_request(read_client(&mut rig.daemon));
        rig.attachments
            .open_stream(STREAM, host_id(HOST_A), {
                rig.attachments
                    .register_page(&rig.outbound, "p".to_string(), 1.0)
                    .expect("registered");
                "p"
            })
            .expect("opened");
        write_daemon(
            rig,
            DaemonMessage::Terminals(Terminals {
                request: Some(request),
                ..list_of(Some(instance))
            }),
        );
        wait_connection(rig, up(instance));
    }

    /// Opens `STREAM` on a started session, attaches it and answers with `attached`.
    fn attached_rig(attachment: u64) -> Rig {
        let (events, _published) = RecordingEvents::new();
        let mut rig = start(events);
        open_ready(&mut rig, CORE_A);
        attach_and_answer(&mut rig, attachment);
        rig
    }

    fn attach_and_answer(rig: &mut Rig, attachment: u64) {
        rig.attachments
            .attach(
                &rig.outbound,
                STREAM,
                TermId("t1".to_string()),
                options(),
                None,
            )
            .expect("attach");
        let request = match read_client(&mut rig.daemon) {
            ClientMessage::Attach(attach) => attach.request,
            other => panic!("expected attach, got {other:?}"),
        };
        write_daemon(
            rig,
            DaemonMessage::Attached(Attached {
                request,
                attachment: AttachmentId(attachment),
            }),
        );
    }

    /// Sends a sentinel request and returns it, so a test can read everything the client sent
    /// before it.
    fn sentinel(rig: &Rig) -> RequestId {
        rig.outbound
            .send(&host_id(HOST_A), RequestKind::Terminals, |request| {
                ClientMessage::WatchTerminals(WatchTerminals { request })
            })
            .expect("registered")
    }

    fn delivered_messages(rig: &Rig, count: usize) -> Vec<DaemonMessage> {
        rig.terminals
            .wait_for(count)
            .into_iter()
            .filter_map(|(stream, delivered)| match delivered {
                Delivered::Message(message) => {
                    assert_eq!(stream, STREAM);
                    Some(message)
                }
                Delivered::Connection(..) => None,
            })
            .collect()
    }

    #[test]
    fn a_stream_is_not_connected_until_the_sessions_terminals_name_the_instance() {
        let (events, _published) = RecordingEvents::new();
        let mut rig = start(events);
        let request = watch_request(read_client(&mut rig.daemon));
        rig.attachments
            .open_stream(STREAM, host_id(HOST_A), {
                rig.attachments
                    .register_page(&rig.outbound, "p".to_string(), 1.0)
                    .expect("registered");
                "p"
            })
            .expect("opened");
        assert_eq!(
            rig.terminals.deliveries(),
            [(STREAM, down())],
            "a registered session that hasn't listed its terminals is not connected"
        );
        assert_eq!(
            rig.attachments.attach(
                &rig.outbound,
                STREAM,
                TermId("t1".to_string()),
                options(),
                Some(CORE_A.to_string())
            ),
            Err(super::super::attachments::ForwardError::NotConnected)
        );
        write_daemon(
            &mut rig,
            DaemonMessage::Terminals(Terminals {
                request: Some(request),
                ..list_of(Some("core-b"))
            }),
        );
        wait_connection(&rig, up("core-b"));
        write_daemon(
            &mut rig,
            DaemonMessage::Terminals(Terminals {
                request: None,
                ..list_of(Some("core-c"))
            }),
        );
        let after = sentinel(&rig);
        assert_eq!(watch_request(read_client(&mut rig.daemon)), after);
        assert_eq!(
            rig.terminals.deliveries(),
            [(STREAM, down()), (STREAM, up("core-b"))],
            "a later push doesn't restart the session"
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn a_refused_terminal_list_readies_the_session_and_a_later_list_supplies_the_instance() {
        let (events, _published) = RecordingEvents::new();
        let mut rig = start(events);
        let request = watch_request(read_client(&mut rig.daemon));
        rig.attachments
            .open_stream(STREAM, host_id(HOST_A), {
                rig.attachments
                    .register_page(&rig.outbound, "p".to_string(), 1.0)
                    .expect("registered");
                "p"
            })
            .expect("opened");
        write_daemon(
            &mut rig,
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::Internal,
                message: "the terminal list is larger than one frame".to_string(),
                request: Some(request),
                attachment: None,
            }),
        );
        wait_connection(&rig, Delivered::Connection(true, None));

        // The list fits again: a push names the instance, and the session goes on.
        write_daemon(
            &mut rig,
            DaemonMessage::Terminals(Terminals {
                request: None,
                ..list_of(Some(CORE_A))
            }),
        );
        wait_connection(&rig, up(CORE_A));
        const LATER: StreamId = StreamId(2);
        rig.attachments
            .open_stream(LATER, host_id(HOST_A), {
                rig.attachments
                    .register_page(&rig.outbound, "p".to_string(), 1.0)
                    .expect("registered");
                "p"
            })
            .expect("opened");
        assert_eq!(
            rig.terminals.deliveries(),
            [
                (STREAM, down()),
                (STREAM, Delivered::Connection(true, None)),
                (STREAM, up(CORE_A)),
                (LATER, up(CORE_A)),
            ],
            "the session isn't restarted, and a stream opened later hears the instance"
        );
        // A route made before the instance was learned survives it.
        rig.attachments
            .attach(
                &rig.outbound,
                STREAM,
                TermId("t1".to_string()),
                options(),
                Some(CORE_A.to_string()),
            )
            .expect("attach");
        let request = match read_client(&mut rig.daemon) {
            ClientMessage::Attach(attach) => attach.request,
            other => panic!("expected attach, got {other:?}"),
        };
        write_daemon(
            &mut rig,
            DaemonMessage::Terminals(Terminals {
                request: None,
                ..list_of(Some("core-b"))
            }),
        );
        write_daemon(
            &mut rig,
            DaemonMessage::Attached(Attached {
                request,
                attachment: AttachmentId(10),
            }),
        );
        let attached = DaemonMessage::Attached(Attached {
            request,
            attachment: AttachmentId(10),
        });
        let seen = rig.terminals.wait_for(5);
        assert_eq!(seen.last(), Some(&(STREAM, Delivered::Message(attached))));
        assert_eq!(
            seen.len(),
            5,
            "a later instance never replaces the first: {seen:?}"
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn a_reconnect_to_another_instance_reports_that_instance_and_never_the_old_one() {
        let mut rig = attached_rig(10);
        write_daemon(&mut rig, started(10));
        delivered_messages(&rig, 4);
        let (outbound, attachments, terminals) = (
            Arc::clone(&rig.outbound),
            Arc::clone(&rig.attachments),
            Arc::clone(&rig.terminals),
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
        let (events, _published) = RecordingEvents::new();
        let mut rig = start_on(events, outbound, attachments, terminals);
        let request = watch_request(read_client(&mut rig.daemon));
        let before = rig.terminals.deliveries().len();
        write_daemon(
            &mut rig,
            DaemonMessage::Terminals(Terminals {
                request: Some(request),
                ..list_of(Some("core-b"))
            }),
        );
        wait_connection(&rig, up("core-b"));
        let connections: Vec<Delivered> = rig.terminals.deliveries()[before - 1..]
            .iter()
            .filter(|(_, d)| matches!(d, Delivered::Connection(..)))
            .map(|(_, d)| d.clone())
            .collect();
        assert_eq!(connections, [down(), up("core-b")]);
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn attachment_messages_reach_terminal_sink() {
        let mut rig = attached_rig(10);
        write_daemon(&mut rig, started(10));
        write_daemon(
            &mut rig,
            DaemonMessage::Gap(Gap {
                attachment: AttachmentId(10),
                request: None,
            }),
        );
        let attached = DaemonMessage::Attached(Attached {
            request: RequestId(2),
            attachment: AttachmentId(10),
        });
        assert_eq!(
            delivered_messages(&rig, 5),
            [
                attached,
                started(10),
                DaemonMessage::Gap(Gap {
                    attachment: AttachmentId(10),
                    request: None,
                })
            ]
        );
        assert_eq!(rig.terminals.deliveries()[0].1, down());
        assert_eq!(rig.terminals.deliveries()[1].1, up(CORE_A));
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn data_frames_reach_sink_with_cursor() {
        let mut rig = attached_rig(10);
        write_daemon(&mut rig, started(10));
        write_daemon(&mut rig, output(10, 1, b"hi"));
        write_daemon(&mut rig, output(10, 2, b""));
        let messages = delivered_messages(&rig, 6);
        assert_eq!(messages[2..], [output(10, 1, b"hi"), output(10, 2, b"")]);
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn no_auto_ack_and_no_auto_resume_after_reconnect() {
        let mut rig = attached_rig(10);
        write_daemon(&mut rig, started(10));
        write_daemon(&mut rig, output(10, 1, b"hi"));
        delivered_messages(&rig, 5);
        let first = sentinel(&rig);
        assert_eq!(watch_request(read_client(&mut rig.daemon)), first);
        let (outbound, attachments, terminals) = (
            Arc::clone(&rig.outbound),
            Arc::clone(&rig.attachments),
            Arc::clone(&rig.terminals),
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
        let (events, _published) = RecordingEvents::new();
        let mut rig = start_on(events, outbound, attachments, terminals);
        watch_request(read_client(&mut rig.daemon));
        let next = sentinel(&rig);
        assert_eq!(watch_request(read_client(&mut rig.daemon)), next);
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn daemon_restart_resume_gets_gap_then_fresh_attach() {
        let mut rig = attached_rig(10);
        write_daemon(&mut rig, started(10));
        write_daemon(&mut rig, output(10, 1, b"hi"));
        delivered_messages(&rig, 5);
        let (outbound, attachments, terminals) = (
            Arc::clone(&rig.outbound),
            Arc::clone(&rig.attachments),
            Arc::clone(&rig.terminals),
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
        assert_eq!(
            terminals.deliveries().last().map(|(_, d)| d.clone()),
            Some(down())
        );
        let (events, _published) = RecordingEvents::new();
        let mut rig = start_on(events, outbound, attachments, terminals);
        let request = watch_request(read_client(&mut rig.daemon));
        write_daemon(
            &mut rig,
            DaemonMessage::Terminals(Terminals {
                request: Some(request),
                ..list_of(Some(CORE_A))
            }),
        );
        wait_connection(&rig, up(CORE_A));
        rig.attachments
            .resume(
                &rig.outbound,
                STREAM,
                cursor(10, 1),
                Some(CORE_A.to_string()),
            )
            .expect("resume");
        let resume = match read_client(&mut rig.daemon) {
            ClientMessage::Resume(resume) => resume,
            other => panic!("expected resume, got {other:?}"),
        };
        assert_eq!(resume.instance.as_deref(), Some(CORE_A));
        write_daemon(
            &mut rig,
            DaemonMessage::Gap(Gap {
                attachment: AttachmentId(10),
                request: Some(resume.request),
            }),
        );
        rig.attachments
            .attach(
                &rig.outbound,
                STREAM,
                TermId("t1".to_string()),
                options(),
                None,
            )
            .expect("attach");
        let attach = match read_client(&mut rig.daemon) {
            ClientMessage::Attach(attach) => attach.request,
            other => panic!("expected attach, got {other:?}"),
        };
        write_daemon(
            &mut rig,
            DaemonMessage::Attached(Attached {
                request: attach,
                attachment: AttachmentId(11),
            }),
        );
        let messages = delivered_messages(&rig, 9);
        assert_eq!(
            messages[3..],
            [
                DaemonMessage::Gap(Gap {
                    attachment: AttachmentId(10),
                    request: Some(resume.request),
                }),
                DaemonMessage::Attached(Attached {
                    request: attach,
                    attachment: AttachmentId(11),
                }),
            ]
        );
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn closing_a_stream_with_an_unacked_final_event_finishes_the_attachment() {
        let mut rig = attached_rig(10);
        write_daemon(&mut rig, started(10));
        let closed = DaemonMessage::Closed(Closed {
            cursor: cursor(10, 1),
            reason: CloseReason::Exited,
        });
        write_daemon(&mut rig, closed.clone());
        assert_eq!(delivered_messages(&rig, 5).last(), Some(&closed));
        rig.attachments.close_stream(&rig.outbound, STREAM);
        let after = sentinel(&rig);
        assert_eq!(
            read_client(&mut rig.daemon),
            ClientMessage::Ack(Ack {
                cursor: cursor(10, 1)
            })
        );
        assert_eq!(watch_request(read_client(&mut rig.daemon)), after);
        assert_eq!(end_session(rig), SessionEnd::Closed);
    }

    #[test]
    fn an_old_sessions_end_does_not_clear_a_newer_session() {
        let (events, _published) = RecordingEvents::new();
        let mut old = start(events);
        open_ready(&mut old, CORE_A);
        let (events, _published) = RecordingEvents::new();
        let mut new = start_on(
            events,
            Arc::clone(&old.outbound),
            Arc::clone(&old.attachments),
            Arc::clone(&old.terminals),
        );
        let request = watch_request(read_client(&mut new.daemon));
        write_daemon(
            &mut new,
            DaemonMessage::Terminals(Terminals {
                request: Some(request),
                ..list_of(Some("core-b"))
            }),
        );
        wait_connection(&new, up("core-b"));
        let terminals = Arc::clone(&new.terminals);
        let before = terminals.deliveries().len();
        assert_eq!(end_session(old), SessionEnd::Closed);
        assert_eq!(terminals.deliveries().len(), before);
        assert_eq!(terminals.deliveries().last(), Some(&(STREAM, up("core-b"))));
        assert_eq!(end_session(new), SessionEnd::Closed);
        assert_eq!(terminals.deliveries().last(), Some(&(STREAM, down())));
    }
}
