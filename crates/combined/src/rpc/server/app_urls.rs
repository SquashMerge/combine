//! The spaces' app URLs (#520): this loop tells the apps of them, saves the user's list, and
//! connects an app's streams to the programs they lead to. Core decides (`core/app_urls.rs`); a
//! task per stream moves its bytes, no faster than the app makes room for them.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use combine_protocol::{
    parse_app_urls, AppUrl, AppUrlApproved, AppUrls, AppUrlsSaved, ApproveAppUrl, DaemonMessage,
    ErrorCode, ErrorMessage, ForwardEndReason, ForwardEnded, ForwardStarted, OpenStream, RequestId,
    SaveAppUrls, StartForward, StopForward, StreamClosed, StreamData, StreamEnd, StreamOpened,
    StreamRoom, StreamsArrived, STREAM_CHUNK, STREAM_WINDOW,
};
use tokio::sync::{mpsc, Semaphore};
use tokio::task::AbortHandle;

use super::{
    ConnEvent, ConnState, ConnectionId, PanelOut, Server, APPROVALS_MAX, SETTING_SAVES_MAX,
};
use crate::core::{
    app_url_list, app_url_standing, app_urls_typed, forward_refusal, Forwards, SaveRefusal,
    StreamOut, StreamRefusal,
};
use crate::model::{SpaceId, TrustFile, ValueApproval};
use crate::ports::{Loopback, LoopbackReader, LoopbackWriter, NoLoopback, TrustWriteError};
use crate::rpc::layout_lane::{AppUrlJob, AppUrlJobKind, LayoutQueued, SavedSetting};

/// How many notes of the streams may wait for the loop. A stream's task then waits too.
const NOTES_MAX: usize = 64;
/// The most notes taken in before the loop looks at anything else.
const NOTES_A_TURN: usize = 64;

/// How long a program that takes no more may still answer.
const BROKEN_WAIT: Duration = Duration::from_secs(2);

/// What became of a stream's connection.
pub(super) struct StreamNote {
    conn: ConnectionId,
    stream: u64,
    did: StreamDid,
}

enum StreamDid {
    Opened,
    NotOpened(NoLoopback),
    Said(Vec<u8>),
    /// It has no more to say. Of a connection that broke this isn't said, so that what came of an
    /// answer doesn't pass for all of it.
    Ended,
    Took(u32),
    /// Nothing moves in either direction any more.
    Over,
}

/// A stream's task. Dropping it drops the connection.
struct StreamTask {
    /// `None` says that the app has no more to say.
    to_program: mpsc::UnboundedSender<Option<Vec<u8>>>,
    /// How many bytes may still be read from the program.
    room: Arc<Semaphore>,
    task: AbortHandle,
    over: bool,
}

impl Drop for StreamTask {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
struct ListState {
    sent: Option<AppUrls>,
    /// The app is to be told even if nothing changed, since it asked for the space again.
    asked: bool,
    /// The host had no terminal in the space, which ended its forwards.
    unlisted: bool,
    owed: Option<AppUrls>,
}

/// One connection's part in the app URLs.
#[derive(Default)]
pub(super) struct AppUrlConn {
    forwards: Forwards,
    tasks: BTreeMap<u64, StreamTask>,
    lists: BTreeMap<SpaceId, ListState>,
    out: VecDeque<DaemonMessage>,
}

impl AppUrlConn {
    /// The app watches `space` now, and hears of its URLs until the connection ends.
    pub(super) fn follow(&mut self, space: &SpaceId) {
        self.lists.entry(space.clone()).or_default().asked = true;
    }

    /// The spaces whose settings are to be followed though nobody watches them.
    pub(super) fn spaces(&self) -> impl Iterator<Item = &SpaceId> {
        self.forwards.iter().map(|(_, forward)| &forward.space)
    }

    pub(super) fn terminal_used(&mut self, now: crate::model::Millis) {
        self.forwards.terminal_used(now);
    }

    pub(super) fn owes_lists(&self) -> bool {
        !self.out.is_empty() || self.lists.values().any(|list| list.owed.is_some())
    }

    /// The lists and the news of forwards, which are small and go ahead of the output.
    pub(super) fn take_lists(&mut self) -> Vec<DaemonMessage> {
        let mut out: Vec<DaemonMessage> = self.out.drain(..).collect();
        for list in self.lists.values_mut() {
            if let Some(owed) = list.owed.take() {
                list.sent = Some(owed.clone());
                out.push(DaemonMessage::AppUrls(owed));
            }
        }
        out
    }

    pub(super) fn owes_streams(&self, now: crate::model::Millis) -> bool {
        self.forwards.pending(now)
    }

    pub(super) fn take_streams(&mut self, now: crate::model::Millis) -> Vec<DaemonMessage> {
        let mut out: Vec<DaemonMessage> = Vec::new();
        for item in self.forwards.take(now) {
            out.push(message(item));
        }
        let forwards = &mut self.forwards;
        self.tasks.retain(|stream, task| {
            let over = task.over && forwards.delivered(*stream);
            if over {
                forwards.closed(*stream, false);
            }
            !over
        });
        out
    }

    /// Ends a forward, and drops the connections of its streams that no other leads on.
    fn stop(&mut self, forward: RequestId) {
        for stream in self.forwards.stop(forward) {
            self.tasks.remove(&stream);
        }
    }

    fn close(&mut self, stream: u64, refused: bool) {
        self.forwards.closed(stream, refused);
        self.tasks.remove(&stream);
    }
}

fn message(out: StreamOut) -> DaemonMessage {
    match out {
        StreamOut::Opened(stream) => DaemonMessage::StreamOpened(StreamOpened { stream }),
        StreamOut::Data(stream, bytes) => DaemonMessage::StreamData(StreamData { stream, bytes }),
        StreamOut::Room(stream, bytes) => DaemonMessage::StreamRoom(StreamRoom { stream, bytes }),
        StreamOut::Arrived(bytes) => DaemonMessage::StreamsArrived(StreamsArrived { bytes }),
        StreamOut::End(stream) => DaemonMessage::StreamEnd(StreamEnd { stream }),
        StreamOut::Closed { stream, refused } => {
            DaemonMessage::StreamClosed(StreamClosed { stream, refused })
        }
    }
}

pub(super) struct AppUrlLane {
    loopback: Arc<dyn Loopback>,
    notes_tx: mpsc::Sender<StreamNote>,
    pub(super) notes: mpsc::Receiver<StreamNote>,
    /// What the lists and the forwards were last checked against.
    checked: Option<(u64, Arc<TrustFile>)>,
}

impl AppUrlLane {
    pub(super) fn new(loopback: Arc<dyn Loopback>) -> AppUrlLane {
        let (notes_tx, notes) = mpsc::channel(NOTES_MAX);
        AppUrlLane {
            loopback,
            notes_tx,
            notes,
            checked: None,
        }
    }
}

/// A stream's way to the loop.
struct Says {
    conn: ConnectionId,
    stream: u64,
    notes: mpsc::Sender<StreamNote>,
}

impl Says {
    async fn say(&self, did: StreamDid) -> bool {
        let (conn, stream) = (self.conn, self.stream);
        let note = StreamNote { conn, stream, did };
        self.notes.send(note).await.is_ok()
    }
}

/// Reads from the program while there is room. False when the connection broke.
async fn read_program(
    mut reader: Box<dyn LoopbackReader>,
    room: Arc<Semaphore>,
    says: &Says,
) -> bool {
    loop {
        let Ok(first) = room.acquire().await else {
            return false;
        };
        first.forget();
        let more = room.available_permits().min(STREAM_CHUNK - 1);
        let more = u32::try_from(more)
            .ok()
            .and_then(|more| room.try_acquire_many(more).ok())
            .map_or(0, |permits| {
                let more = permits.num_permits();
                permits.forget();
                more
            });
        let bytes = reader.read(1 + more).await;
        let read = bytes.as_ref().map_or(0, Vec::len);
        room.add_permits((1 + more).saturating_sub(read));
        match bytes {
            Some(bytes) if !bytes.is_empty() => {
                if !says.say(StreamDid::Said(bytes)).await {
                    return false;
                }
            }
            Some(_) => {
                says.say(StreamDid::Ended).await;
                return true;
            }
            None => return false,
        }
    }
}

/// Writes to the program what the app says, until it is done. False when the program takes no more.
async fn write_program(
    mut writer: Box<dyn LoopbackWriter>,
    mut from_app: mpsc::UnboundedReceiver<Option<Vec<u8>>>,
    says: &Says,
) -> bool {
    while let Some(Some(bytes)) = from_app.recv().await {
        if !writer.write(&bytes).await {
            return false;
        }
        says.say(StreamDid::Took(
            u32::try_from(bytes.len()).unwrap_or(u32::MAX),
        ))
        .await;
    }
    writer.end().await;
    true
}

async fn run_stream(
    loopback: Arc<dyn Loopback>,
    at: (ConnectionId, u64),
    (port, v6): (u16, bool),
    room: Arc<Semaphore>,
    from_app: mpsc::UnboundedReceiver<Option<Vec<u8>>>,
    notes: mpsc::Sender<StreamNote>,
) {
    let (conn, stream) = at;
    let says = Says {
        conn,
        stream,
        notes,
    };
    let pair = match loopback.connect(port, v6).await {
        Ok(pair) => pair,
        Err(why) => {
            says.say(StreamDid::NotOpened(why)).await;
            return;
        }
    };
    says.say(StreamDid::Opened).await;
    let read = read_program(pair.reader, room, &says);
    let write = write_program(pair.writer, from_app, &says);
    tokio::pin!(read, write);
    tokio::select! {
        whole = &mut read => {
            if whole {
                write.await;
            }
        }
        took = &mut write => {
            if took {
                read.await;
            } else {
                // What the app says goes nowhere now; the last of an answer may be on its way.
                let _ = tokio::time::timeout(BROKEN_WAIT, read).await;
            }
        }
    }
    says.say(StreamDid::Over).await;
}

impl Server {
    /// The app URLs' answer to a request that can't be done.
    fn app_url_error(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        code: ErrorCode,
        message: impl Into<String>,
    ) {
        let error = ErrorMessage {
            code,
            message: message.into(),
            request: Some(request),
            attachment: None,
        };
        self.queue_panel_out(conn, PanelOut::Error(error));
    }

    /// Whether `conn` may ask about the app URLs of `space`: an app, of a space the host has. An
    /// agent's channel can't.
    fn app_url_request(&mut self, conn: ConnectionId, request: RequestId, space: &SpaceId) -> bool {
        let Some(state) = self.conns.get(&conn) else {
            return false;
        };
        if state.mcp.is_some() {
            let why = "an MCP connection can't use app URLs";
            self.app_url_error(conn, request, ErrorCode::InvalidRequest, why);
            return false;
        }
        if !self.terminals.space_listed(space) {
            let why = format!("unknown space {}", space.0);
            self.app_url_error(conn, request, ErrorCode::UnknownSpace, why);
            return false;
        }
        true
    }

    /// Whether a forward to `app` may stand, by the settings and approvals as last read.
    pub(super) fn standing(&self, space: &SpaceId, app: &AppUrl) -> Result<(), ForwardEndReason> {
        // The settings of a space that is gone are still followed.
        let listed = Some(space).filter(|space| self.terminals.space_listed(space));
        let settings = listed
            .and_then(|space| self.scheduler.space_settings(space))
            .ok_or(ForwardEndReason::Removed)?;
        app_url_standing(space, app, settings, &self.app_url_trust())
    }

    pub(super) fn app_url_trust(&self) -> Arc<TrustFile> {
        match &self.applied_host_trust {
            Some(snapshot) => Arc::clone(&snapshot.file),
            None => Arc::new(TrustFile::empty()),
        }
    }

    pub(super) fn save_app_urls(&mut self, conn: ConnectionId, ask: SaveAppUrls) {
        let SaveAppUrls {
            request,
            space,
            expected,
            urls,
        } = ask;
        let space = SpaceId(space);
        if !self.app_url_request(conn, request, &space) {
            return;
        }
        let lists = parse_app_urls(&expected).and_then(|old| Ok((old, parse_app_urls(&urls)?)));
        let (expected, urls) = match lists {
            Ok(lists) => lists,
            Err(why) => {
                let why = format!("nothing was saved: {why}");
                return self.app_url_error(conn, request, ErrorCode::InvalidRequest, why);
            }
        };
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        if state.saves >= SETTING_SAVES_MAX {
            let why = format!("too many setting saves in flight; the limit is {SETTING_SAVES_MAX}");
            return self.app_url_error(conn, request, ErrorCode::InvalidRequest, why);
        }
        state.saves += 1;
        // What the user takes out or changes loses its approval, as the rest gets one.
        let withdraw = app_urls_typed(&urls, &expected);
        let approve = app_urls_typed(&expected, &urls);
        self.queue_app_url_job(AppUrlJob {
            conn,
            request,
            space,
            kind: AppUrlJobKind::Save { expected, urls },
            approve,
            withdraw,
            at_ms: self.wall.now_unix_ms(),
        });
    }

    pub(super) fn approve_app_url(&mut self, conn: ConnectionId, ask: ApproveAppUrl) {
        let ApproveAppUrl {
            request,
            space,
            url,
            ports,
        } = ask;
        let space = SpaceId(space);
        if !self.app_url_request(conn, request, &space) {
            return;
        }
        let Some(app) = named(&url, &ports) else {
            let why = "that isn't an app URL; nothing was approved";
            return self.app_url_error(conn, request, ErrorCode::InvalidRequest, why);
        };
        // The user approves what they were shown, so it must be what the settings still have.
        if self.standing(&space, &app) == Err(ForwardEndReason::Removed) {
            let why = "the app URL changed since it was shown; nothing was approved";
            return self.app_url_error(conn, request, ErrorCode::SettingConflict, why);
        }
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        if state.approvals >= APPROVALS_MAX {
            let why = format!("too many approvals in flight; the limit is {APPROVALS_MAX}");
            return self.app_url_error(conn, request, ErrorCode::InvalidRequest, why);
        }
        state.approvals += 1;
        self.queue_app_url_job(AppUrlJob {
            conn,
            request,
            space,
            kind: AppUrlJobKind::Approve,
            approve: vec![app],
            withdraw: Vec::new(),
            at_ms: self.wall.now_unix_ms(),
        });
    }

    fn queue_app_url_job(&mut self, job: AppUrlJob) {
        self.layout_queue.push_back(LayoutQueued::AppUrls(job));
        self.start_layout_work();
    }

    /// A save or an approval ended on the layout lane.
    pub(super) fn app_url_job_done(
        &mut self,
        job: AppUrlJob,
        outcome: Result<Option<SavedSetting>, SaveRefusal>,
        approved: Result<(), TrustWriteError>,
    ) {
        let AppUrlJob {
            conn,
            request,
            space,
            kind,
            ..
        } = job;
        let save = matches!(kind, AppUrlJobKind::Save { .. });
        if let Some(state) = self.conns.get_mut(&conn) {
            let running = if save {
                &mut state.saves
            } else {
                &mut state.approvals
            };
            *running = running.saturating_sub(1);
        }
        // Also after a failure, since something may have been taken back before it.
        self.reread_host_trust();
        let out = match outcome {
            Err(refusal) => {
                let (code, message) = match refusal {
                    SaveRefusal::Conflict => (
                        ErrorCode::SettingConflict,
                        "the space's app URLs changed since they were shown, so nothing was saved"
                            .to_owned(),
                    ),
                    refusal => refusal.wire("app_urls"),
                };
                return self.app_url_error(conn, request, code, message);
            }
            Ok(saved) => {
                if let Some(saved) = saved {
                    self.scheduler.setting_saved(
                        &space,
                        saved.settings,
                        saved.hash,
                        None,
                        self.clock.now(),
                        self.wall.now_unix_ms(),
                    );
                }
                match (save, &approved) {
                    (true, _) => DaemonMessage::AppUrlsSaved(AppUrlsSaved {
                        request,
                        space: space.0,
                        approved: approved.is_ok(),
                    }),
                    (false, Ok(())) => DaemonMessage::AppUrlApproved(AppUrlApproved {
                        request,
                        space: space.0,
                    }),
                    (false, Err(error)) => {
                        let why = format!(
                            "couldn't record the approval in trust.json: {error}; nothing was approved"
                        );
                        return self.app_url_error(conn, request, ErrorCode::Internal, why);
                    }
                }
            }
        };
        self.queue_panel_out(conn, PanelOut::Answer(out));
    }

    pub(super) fn start_forward(&mut self, conn: ConnectionId, ask: StartForward) {
        let StartForward {
            request,
            space,
            url,
            ports,
        } = ask;
        let space = SpaceId(space);
        if !self.app_url_request(conn, request, &space) {
            return;
        }
        let Some(app) = named(&url, &ports) else {
            let why = "that isn't an app URL";
            return self.app_url_error(conn, request, ErrorCode::InvalidRequest, why);
        };
        if let Err(reason) = self.standing(&space, &app) {
            let (code, why) = forward_refusal(reason);
            return self.app_url_error(conn, request, code, why);
        }
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        if state.app_urls.forwards.get(request).is_some() {
            let why = "the request's number is the one of an open forward";
            self.app_url_error(conn, request, ErrorCode::InvalidRequest, why);
        } else if state.app_urls.forwards.start(request, space, app) {
            let started = DaemonMessage::ForwardStarted(ForwardStarted { request });
            self.queue_panel_out(conn, PanelOut::Answer(started));
        } else {
            let why = "the app has too many app URLs open on this host";
            self.app_url_error(conn, request, ErrorCode::InvalidRequest, why);
        }
    }

    pub(super) fn stop_forward(&mut self, conn: ConnectionId, stop: StopForward) {
        if let Some(state) = self.conns.get_mut(&conn) {
            state.app_urls.stop(stop.forward);
        }
    }

    pub(super) fn open_stream(&mut self, conn: ConnectionId, open: OpenStream) {
        let OpenStream {
            forward,
            stream,
            port,
            v6,
        } = open;
        // Asked again for each stream: the settings or the approval may have just changed.
        self.recheck_forwards(conn);
        let now = self.clock.now();
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        let at = &mut state.app_urls;
        match at.forwards.open(forward, stream, port, now) {
            Ok(()) => {}
            Err(StreamRefusal::Reused) => {
                let why = "a stream's number was used twice".to_owned();
                return self.handle_event(ConnEvent::Malformed(conn, why));
            }
            Err(StreamRefusal::NotNamed | StreamRefusal::TooMany) => return,
        }
        let window = usize::try_from(STREAM_WINDOW).unwrap_or(usize::MAX);
        let room = Arc::new(Semaphore::new(window));
        let (to_program, from_app) = mpsc::unbounded_channel();
        let task = tokio::spawn(run_stream(
            Arc::clone(&self.app_url_lane.loopback),
            (conn, stream),
            (port, v6),
            Arc::clone(&room),
            from_app,
            self.app_url_lane.notes_tx.clone(),
        ));
        at.tasks.insert(
            stream,
            StreamTask {
                to_program,
                room,
                task: task.abort_handle(),
                over: false,
            },
        );
    }

    pub(super) fn stream_data(&mut self, conn: ConnectionId, data: StreamData) {
        let now = self.clock.now();
        let conn = self.conns.get_mut(&conn).filter(|_| !data.bytes.is_empty());
        let Some(state) = conn else {
            return;
        };
        let at = &mut state.app_urls;
        if !at.forwards.from_app(data.stream, data.bytes.len(), now) {
            at.tasks.remove(&data.stream);
        } else if let Some(task) = at.tasks.get(&data.stream) {
            let _ = task.to_program.send(Some(data.bytes));
        }
    }

    pub(super) fn stream_room(&mut self, conn: ConnectionId, room: StreamRoom) {
        if let Some(state) = self.conns.get_mut(&conn) {
            let at = &mut state.app_urls;
            let more = at.forwards.app_took(room.stream, room.bytes);
            if let Some(task) = at.tasks.get(&room.stream) {
                task.room
                    .add_permits(usize::try_from(more).unwrap_or_default());
            }
        }
    }

    pub(super) fn streams_arrived(&mut self, conn: ConnectionId, arrived: StreamsArrived) {
        if let Some(state) = self.conns.get_mut(&conn) {
            state.app_urls.forwards.arrived(arrived.bytes);
        }
    }

    pub(super) fn stream_end(&mut self, conn: ConnectionId, end: StreamEnd) {
        let now = self.clock.now();
        if let Some(state) = self.conns.get_mut(&conn) {
            let at = &mut state.app_urls;
            if at.forwards.app_ended(end.stream, now) {
                if let Some(task) = at.tasks.get(&end.stream) {
                    let _ = task.to_program.send(None);
                }
            }
        }
    }

    pub(super) fn stream_closed(&mut self, conn: ConnectionId, closed: StreamClosed) {
        if let Some(state) = self.conns.get_mut(&conn) {
            state.app_urls.close(closed.stream, false);
        }
    }

    /// Takes in what the streams' tasks say: `first`, and what else waits.
    pub(super) fn stream_notes(&mut self, first: StreamNote) {
        self.stream_note(first);
        for _ in 1..NOTES_A_TURN {
            match self.app_url_lane.notes.try_recv() {
                Ok(note) => self.stream_note(note),
                Err(_) => return,
            }
        }
    }

    fn stream_note(&mut self, note: StreamNote) {
        let StreamNote { conn, stream, did } = note;
        let now = self.clock.now();
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        let at = &mut state.app_urls;
        // What a stream said before it was closed here.
        if !at.forwards.has(stream) {
            return;
        }
        match did {
            StreamDid::Opened => at.forwards.opened(stream),
            StreamDid::NotOpened(why) => at.close(stream, why == NoLoopback::Refused),
            StreamDid::Said(bytes) => at.forwards.from_program(stream, bytes, now),
            StreamDid::Ended => at.forwards.program_ended(stream),
            StreamDid::Took(bytes) => at.forwards.taken(stream, bytes, now),
            StreamDid::Over => {
                if at.forwards.delivered(stream) {
                    at.close(stream, false);
                } else if let Some(task) = at.tasks.get_mut(&stream) {
                    task.over = true;
                }
            }
        }
    }

    /// Closes the streams that were silent for too long.
    pub(super) fn close_idle_streams(&mut self) {
        let now = self.clock.now();
        for state in self.conns.values_mut() {
            for stream in state.app_urls.forwards.idle(now) {
                state.app_urls.close(stream, false);
            }
        }
    }

    /// Ends the connection's forwards that may not stand any more.
    fn recheck_forwards(&mut self, conn: ConnectionId) {
        let Some(state) = self.conns.get(&conn) else {
            return;
        };
        let ended: Vec<(RequestId, ForwardEndReason)> = state
            .app_urls
            .forwards
            .iter()
            .filter_map(|(id, forward)| {
                let standing = self.standing(&forward.space, &forward.app);
                Some((id, standing.err()?))
            })
            .collect();
        let Some(state) = self.conns.get_mut(&conn).filter(|_| !ended.is_empty()) else {
            return;
        };
        for (forward, reason) in ended {
            state.app_urls.stop(forward);
            let ended = ForwardEnded { forward, reason };
            state
                .app_urls
                .out
                .push_back(DaemonMessage::ForwardEnded(ended));
        }
    }

    /// Ends the forwards of spaces the host has no more, of which no setting tells.
    fn end_unlisted_forwards(&mut self) {
        let gone = |state: &ConnState| {
            let mut spaces = state.app_urls.spaces();
            spaces.any(|space| !self.terminals.space_listed(space))
        };
        let conns = self.conns.iter().filter(|(_, state)| gone(state));
        let conns: Vec<ConnectionId> = conns.map(|(conn, _)| *conn).collect();
        for conn in conns {
            self.recheck_forwards(conn);
        }
    }

    /// Brings the lists the apps have, and their forwards, in line with the settings and the
    /// approvals.
    pub(super) fn pump_app_urls(&mut self) {
        let trust = self.app_url_trust();
        let turn = self.scheduler.settings_turn();
        let checked = self.app_url_lane.checked.as_ref();
        let same = checked.is_some_and(|(t, file)| *t == turn && Arc::ptr_eq(file, &trust));
        if !same {
            let conns: Vec<ConnectionId> = self.conns.keys().copied().collect();
            for conn in conns {
                self.recheck_forwards(conn);
            }
            self.app_url_lane.checked = Some((turn, Arc::clone(&trust)));
        } else {
            self.end_unlisted_forwards();
        }
        self.page_drives_follow_apps();
        for state in self.conns.values_mut() {
            for (space, list) in &mut state.app_urls.lists {
                // With the space back its forwards may be asked for again, which the list tells.
                let unlisted = !self.terminals.space_listed(space);
                if std::mem::replace(&mut list.unlisted, unlisted) && !unlisted {
                    list.asked = true;
                }
                if same && !list.asked {
                    continue;
                }
                let Some(settings) = self.scheduler.space_settings(space) else {
                    continue;
                };
                let now = app_url_list(space, settings, &trust);
                // Also when there are none: the app may have a list from before it was connected.
                let asked = std::mem::take(&mut list.asked) || list.owed.is_some();
                list.owed = (asked || list.sent.as_ref() != Some(&now)).then_some(now);
            }
        }
    }

    /// The part of a flush after the terminals' output.
    pub(super) fn stream_parts(
        state: &mut ConnState,
        batch: &[DaemonMessage],
        now: crate::model::Millis,
    ) -> Vec<DaemonMessage> {
        if batch.iter().any(|m| matches!(m, DaemonMessage::Data(_))) {
            state.app_urls.terminal_used(now);
        }
        state.app_urls.take_streams(now)
    }
}

/// The app URL a request names, which carries no name of it.
fn named(url: &str, ports: &[u16]) -> Option<AppUrl> {
    AppUrl::parse("app", url, ports).ok()
}

/// The records that let `apps` open in `space`.
pub(in crate::rpc) fn approvals(
    space: &SpaceId,
    apps: &[AppUrl],
    at_ms: u64,
) -> Vec<ValueApproval> {
    apps.iter()
        .map(|app| crate::core::app_url_approval(space, app, at_ms))
        .collect()
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;

    use super::*;
    use crate::ports::LoopbackPair;

    /// A program whose connection breaks: after a first word, or at the first write.
    struct Breaks {
        reading: bool,
    }

    #[async_trait]
    impl Loopback for Breaks {
        async fn connect(&self, _: u16, _: bool) -> Result<LoopbackPair, NoLoopback> {
            let said = self.reading.then(|| b"half".to_vec());
            Ok(LoopbackPair {
                reader: Box::new(Reads(said, self.reading)),
                writer: Box::new(TakesNothing),
            })
        }
    }

    struct Reads(Option<Vec<u8>>, bool);

    #[async_trait]
    impl LoopbackReader for Reads {
        async fn read(&mut self, _: usize) -> Option<Vec<u8>> {
            if self.0.is_none() && !self.1 {
                std::future::pending::<()>().await;
            }
            self.0.take()
        }
    }

    struct TakesNothing;

    #[async_trait]
    impl LoopbackWriter for TakesNothing {
        async fn write(&mut self, _: &[u8]) -> bool {
            false
        }

        async fn end(&mut self) {}
    }

    #[tokio::test]
    async fn a_connection_that_breaks_is_over_and_never_passes_for_one_that_ended() {
        for reading in [true, false] {
            let (notes_tx, mut notes) = mpsc::channel(NOTES_MAX);
            let (to_program, from_app) = mpsc::unbounded_channel();
            if !reading {
                to_program.send(Some(b"more".to_vec())).unwrap();
            }
            tokio::spawn(run_stream(
                Arc::new(Breaks { reading }),
                (ConnectionId(1), 1),
                (3000, false),
                Arc::new(Semaphore::new(100)),
                from_app,
                notes_tx,
            ));
            let mut did = Vec::new();
            while let Some(note) = tokio::time::timeout(BROKEN_WAIT * 5, notes.recv())
                .await
                .expect("the stream hangs")
            {
                did.push(match note.did {
                    StreamDid::Opened => "opened",
                    StreamDid::Said(_) => "said",
                    StreamDid::Over => "over",
                    _ => "other",
                });
            }
            let whole: &[_] = if reading {
                &["opened", "said", "over"]
            } else {
                &["opened", "over"]
            };
            assert_eq!(did, whole);
            drop(to_program);
        }
    }
}
