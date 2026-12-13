//! One owner per stdio process group, including startup and retirement.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use rmcp::model::{ClientJsonRpcMessage, ServerJsonRpcMessage};
use rmcp::service::{serve_client_with_ct, ClientInitializeError, RunningService};
use rmcp::transport::async_rw::AsyncRwTransport;
use rmcp::transport::Transport;
use rmcp::{RoleClient, ServiceError};
use tokio::io::AsyncWrite;
use tokio::net::unix::pipe::{Receiver, Sender};
use tokio::sync::{mpsc, oneshot, watch};

use super::mcp_runner::{project, Call, MESSAGE_MAX};
use super::{CLI_LANG, CLI_PATH};
use crate::model::McpLaunch;
use crate::ports::{
    McpCancel, McpCancelSender, McpFailure, McpGrant, McpProcessLaunch, McpProcessSpawner,
    McpResult, McpStdioReservation,
};

const MAX_SESSIONS: usize = 16;
const IDLE: Duration = Duration::from_secs(10);
const EXIT_CHECK: Duration = Duration::from_millis(100);

type Session = RunningService<RoleClient, ()>;

struct Command {
    work: Arc<Work>,
    reply: oneshot::Sender<Outcome>,
}

enum Outcome {
    Done(Result<McpResult, McpFailure>),
    RetryUnsent,
}

struct Work {
    call: Call,
    phase: Mutex<Phase>,
}

#[derive(PartialEq, Eq)]
enum Phase {
    Unsent,
    Discarded,
    Started,
}

impl Work {
    fn committed_timeout(&self, error: McpFailure) -> bool {
        error == McpFailure::Timeout && self.call.execution.stdio.is_some()
    }

    fn discard_unsent(&self) -> bool {
        let mut phase = self.phase.lock().unwrap();
        if *phase == Phase::Started {
            return false;
        }
        *phase = Phase::Discarded;
        true
    }

    fn started(&self) -> bool {
        *self.phase.lock().unwrap() == Phase::Started
    }

    fn admit(&self, retiring: &McpCancel) -> Result<(), McpFailure> {
        self.call
            .execution
            .approved
            .grant()
            .try_admit_start(|| {
                self.call.check()?;
                let mut phase = self.phase.lock().unwrap();
                if *phase == Phase::Discarded || retiring.is_cancelled() {
                    return Err(McpFailure::Cancelled);
                }
                *phase = Phase::Started;
                Ok(())
            })
            .ok_or(McpFailure::NotApproved)?
    }
}

#[derive(Clone)]
struct Slot {
    hash: String,
    commands: mpsc::Sender<Command>,
    retire: McpCancelSender,
    done: watch::Receiver<bool>,
    phase: SlotPhase,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotPhase {
    Busy,
    Idle,
    Retiring,
}

#[derive(Default)]
struct SlotBook {
    sessions: HashMap<String, Slot>,
    reserved: HashMap<String, Reservation>,
    next_reservation: u64,
}

struct Reservation {
    id: u64,
    session: Option<watch::Receiver<bool>>,
}

#[cfg(feature = "test-support")]
struct HeldPromotion {
    reached: oneshot::Sender<()>,
    held: oneshot::Receiver<()>,
}

impl SlotBook {
    fn occupied(&self) -> usize {
        self.sessions.len()
            + self
                .reserved
                .keys()
                .filter(|label| !self.sessions.contains_key(*label))
                .count()
    }
}

pub(super) struct Sessions {
    slots: Mutex<SlotBook>,
    changed: watch::Sender<()>,
    home: Option<PathBuf>,
    spawner: Arc<dyn McpProcessSpawner>,
    #[cfg(feature = "test-support")]
    queued: watch::Sender<u64>,
    #[cfg(feature = "test-support")]
    promotion: Mutex<Option<HeldPromotion>>,
}

impl Sessions {
    pub fn new(home: Option<PathBuf>, spawner: Arc<dyn McpProcessSpawner>) -> Self {
        Self {
            slots: Mutex::new(SlotBook::default()),
            changed: watch::Sender::new(()),
            home,
            spawner,
            #[cfg(feature = "test-support")]
            queued: watch::Sender::new(0),
            #[cfg(feature = "test-support")]
            promotion: Mutex::new(None),
        }
    }

    pub fn readiness(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    pub fn reserve(self: &Arc<Self>, label: &str, hash: &str) -> Option<McpStdioReservation> {
        let mut slots = self.slots.lock().unwrap();
        if slots.reserved.contains_key(label) {
            return None;
        }
        let session = match slots.sessions.get(label) {
            Some(slot) if slot.hash == hash && slot.phase == SlotPhase::Idle => {
                Some(slot.done.clone())
            }
            None if slots.occupied() < MAX_SESSIONS => None,
            _ => return None,
        };
        let id = slots.next_reservation;
        slots.next_reservation += 1;
        slots
            .reserved
            .insert(label.to_owned(), Reservation { id, session });
        let sessions = Arc::clone(self);
        let label = label.to_owned();
        Some(McpStdioReservation::new(id, move || {
            sessions.slots.lock().unwrap().reserved.remove(&label);
            sessions.changed.send_replace(());
        }))
    }

    pub async fn execute(self: &Arc<Self>, call: Call) -> Result<McpResult, McpFailure> {
        let work = Arc::new(Work {
            call,
            phase: Mutex::new(Phase::Unsent),
        });
        loop {
            let mut rx = match self.enqueue(Arc::clone(&work)) {
                Ok(rx) => rx,
                Err(error) => {
                    if work.committed_timeout(error) {
                        self.retire_timed_out(&work).await;
                    }
                    return Err(error);
                }
            };
            let outcome = tokio::select! {
                biased;
                result = &mut rx => result,
                reason = work.call.interrupted() => {
                    if work.discard_unsent() {
                        if work.committed_timeout(reason) {
                            self.retire_timed_out(&work).await;
                        }
                        return Err(reason);
                    }
                    // Once started, the owner can distinguish a timeout from
                    // cleanup already in progress for another terminal cause.
                    rx.await
                }
            };
            match outcome.map_err(|_| McpFailure::Failed)? {
                Outcome::Done(result) => return result,
                Outcome::RetryUnsent => continue,
            }
        }
    }

    async fn retire_timed_out(&self, work: &Work) {
        let execution = &work.call.execution;
        let committed = execution.stdio.as_ref().unwrap();
        (committed.on_timeout)();
        let label = &execution.approved.server().label;
        let slot = {
            let mut slots = self.slots.lock().unwrap();
            let SlotBook {
                sessions, reserved, ..
            } = &mut *slots;
            let session = reserved
                .get(label)
                .filter(|reservation| reservation.id == committed.reservation)
                .and_then(|reservation| reservation.session.as_ref());
            sessions
                .get_mut(label)
                .filter(|slot| session.is_some_and(|session| session.same_channel(&slot.done)))
                .map(|slot| {
                    slot.phase = SlotPhase::Retiring;
                    slot.clone()
                })
        };
        if let Some(slot) = slot {
            retire_slot(slot).await;
        }
    }

    #[cfg(feature = "test-support")]
    pub fn observe_queue(&self) -> watch::Receiver<u64> {
        self.queued.subscribe()
    }

    #[cfg(feature = "test-support")]
    pub fn hold_promotion(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (reached, observed) = oneshot::channel();
        let (release, held) = oneshot::channel();
        *self.promotion.lock().unwrap() = Some(HeldPromotion { reached, held });
        (observed, release)
    }

    fn enqueue(
        self: &Arc<Self>,
        work: Arc<Work>,
    ) -> Result<oneshot::Receiver<Outcome>, McpFailure> {
        let call = &work.call;
        let label = call.execution.approved.server().label.clone();
        let hash = call.execution.approved.server().definition_hash.clone();
        let (tx, rx) = oneshot::channel();
        let command = Command {
            work: Arc::clone(&work),
            reply: tx,
        };
        {
            let mut slots = self.slots.lock().unwrap();
            call.check()?;
            if slots.reserved.get(&label).map(|reservation| reservation.id)
                != call
                    .execution
                    .stdio
                    .as_ref()
                    .map(|execution| execution.reservation)
            {
                return Err(McpFailure::Failed);
            }
            if let Some(slot) = slots.sessions.get_mut(&label) {
                if slot.hash != hash || slot.phase == SlotPhase::Retiring {
                    return Err(McpFailure::Failed);
                }
                let permit = slot
                    .commands
                    .try_reserve()
                    .map_err(|_| McpFailure::Failed)?;
                let grant = call.execution.approved.grant().clone();
                grant
                    .try_admit_start(|| permit.send(command))
                    .ok_or(McpFailure::NotApproved)?;
                slot.phase = SlotPhase::Busy;
                #[cfg(feature = "test-support")]
                self.queued.send_modify(|n| *n += 1);
            } else {
                if !slots.reserved.contains_key(&label) && slots.occupied() >= MAX_SESSIONS {
                    return Err(McpFailure::Failed);
                }
                let (commands, pending) = mpsc::channel(1);
                let (retire, retiring) = McpCancel::channel();
                let (finished, done) = watch::channel(false);
                let grant = call.execution.approved.grant().clone();
                grant
                    .try_admit_start(|| {
                        if let Some(reservation) = slots.reserved.get_mut(&label) {
                            reservation.session = Some(done.clone());
                        }
                        slots.sessions.insert(
                            label.clone(),
                            Slot {
                                hash,
                                commands,
                                retire,
                                done,
                                phase: SlotPhase::Busy,
                            },
                        );
                        tokio::spawn(
                            Arc::clone(self).own(label, pending, retiring, finished, command),
                        );
                    })
                    .ok_or(McpFailure::NotApproved)?;
            }
        }
        Ok(rx)
    }

    pub async fn retire(&self, label: &str, definition_hash: &str) {
        let slot = self
            .slots
            .lock()
            .unwrap()
            .sessions
            .get_mut(label)
            .filter(|slot| slot.hash == definition_hash)
            .map(|slot| {
                slot.phase = SlotPhase::Retiring;
                slot.clone()
            });
        if let Some(slot) = slot {
            retire_slot(slot).await;
        }
    }

    pub async fn shutdown(&self) {
        let slots: Vec<_> = self
            .slots
            .lock()
            .unwrap()
            .sessions
            .values_mut()
            .map(|slot| {
                slot.phase = SlotPhase::Retiring;
                slot.clone()
            })
            .collect();
        futures::future::join_all(slots.into_iter().map(retire_slot)).await;
    }

    async fn own(
        self: Arc<Self>,
        label: String,
        mut pending: mpsc::Receiver<Command>,
        retiring: McpCancel,
        finished: watch::Sender<bool>,
        mut command: Command,
    ) {
        let writing = Arc::new(Mutex::new(None));
        let mut group = None;
        let mut session = None;
        let mut idle_at = tokio::time::Instant::now() + IDLE;
        let terminal = loop {
            let Command { work, reply } = command;
            let call = &work.call;
            let result = tokio::select! {
                biased;
                why = call.interrupted() => Err(why),
                _ = retiring.cancelled() => Err(McpFailure::Cancelled),
                result = async {
                    #[cfg(feature = "test-support")]
                    {
                        let promotion = self.promotion.lock().unwrap().take();
                        if let Some(HeldPromotion { reached, held }) = promotion {
                            let _ = reached.send(());
                            let _ = held.await;
                        }
                    }
                    if session.is_none() {
                        work.admit(&retiring)?;
                        *writing.lock().unwrap() = Some(WriteGrant::new(call, &retiring));
                        let process = self.spawn(call, &retiring)?;
                        group = Some(process.group);
                        let stdout = Receiver::from_owned_fd(process.stdout).map_err(|_| McpFailure::Failed)?;
                        let stdin = Sender::from_owned_fd(process.stdin).map_err(|_| McpFailure::Failed)?;
                        let io = AsyncRwTransport::new(stdout, CheckedWrite(stdin, Arc::clone(&writing)))
                            .with_max_line_length(MESSAGE_MAX);
                        match serve_client_with_ct((), ReplyOnly(io), Default::default()).await {
                            Ok(service) => session = Some(service),
                            Err(ClientInitializeError::ResponseTooLarge { .. }) => return std::future::pending().await,
                            Err(_) => return Err(McpFailure::Failed),
                        }
                    }
                    let params = call.params();
                    work.admit(&retiring)?;
                    *writing.lock().unwrap() = Some(WriteGrant::new(call, &retiring));
                    let service: &Session = session.as_ref().unwrap();
                    match service.peer().call_tool(params).await {
                        Ok(result) => project(result),
                        Err(ServiceError::ResponseTooLarge { .. }) => std::future::pending().await,
                        Err(_) => Err(McpFailure::Failed),
                    }
                } => call.check().and(result),
            };
            *writing.lock().unwrap() = None;
            match result {
                Ok(result) => {
                    idle_at = tokio::time::Instant::now() + IDLE;
                    self.between_calls(&label, &pending, false);
                    let _ = reply.send(Outcome::Done(Ok(result)));
                }
                Err(error) if work.committed_timeout(error) => {
                    (call.execution.stdio.as_ref().unwrap().on_timeout)();
                    break Some((reply, error));
                }
                Err(error) if work.started() => break Some((reply, error)),
                Err(error) => {
                    if self.between_calls(&label, &pending, session.is_none()) {
                        break Some((reply, error));
                    }
                    let _ = reply.send(Outcome::Done(Err(error)));
                }
            }

            let mut changed = self.readiness();
            let idle = tokio::time::sleep_until(idle_at);
            tokio::pin!(idle);
            let mut exit = tokio::time::interval(EXIT_CHECK);
            let mut retire_idle = false;
            let next = loop {
                if retire_idle && self.mark_idle_retiring(&label) {
                    break None;
                }
                tokio::select! {
                    biased;
                    _ = call.stop.cancelled() => break None,
                    _ = retiring.cancelled() => break None,
                    _ = &mut idle, if !retire_idle => retire_idle = true,
                    _ = exit.tick(), if !retire_idle => {
                        retire_idle = session.as_ref().is_some_and(Session::is_closed)
                            || group.as_mut().is_some_and(|group| group.has_exited());
                    }
                    next = pending.recv() => break next,
                    _ = changed.changed(), if retire_idle => {}
                }
            };
            let Some(next) = next else { break None };
            command = next;
        };

        self.slots
            .lock()
            .unwrap()
            .sessions
            .get_mut(&label)
            .unwrap()
            .phase = SlotPhase::Retiring;
        pending.close();
        if let Some(group) = group {
            let _ = tokio::task::spawn_blocking(move || group.kill_and_reap()).await;
        }
        if let Some(mut session) = session {
            let _ = session.close().await;
        }
        // Free capacity only after reap. Keep the retire sender alive while
        // forwarding unsent work: removing the slot isn't an explicit retire.
        let _slot = self.slots.lock().unwrap().sessions.remove(&label);
        self.changed.send_replace(());
        let reason = match terminal {
            Some((reply, reason)) => {
                let _ = reply.send(Outcome::Done(Err(reason)));
                Some(reason)
            }
            None => None,
        };
        while let Ok(Command { work, reply }) = pending.try_recv() {
            let outcome = match (work.call.check(), reason) {
                (Err(error), _) => Outcome::Done(Err(error)),
                (Ok(()), Some(McpFailure::Timeout)) => Outcome::Done(Err(McpFailure::Timeout)),
                // This command was never promoted. A different tool's revoke cannot
                // deny it or authorize replay of the retired session's active call.
                (Ok(()), Some(McpFailure::NotApproved | McpFailure::Cancelled) | None)
                    if !retiring.is_cancelled() =>
                {
                    Outcome::RetryUnsent
                }
                _ => Outcome::Done(Err(McpFailure::Failed)),
            };
            let _ = reply.send(outcome);
        }
        finished.send_replace(true);
    }

    fn between_calls(
        &self,
        label: &str,
        pending: &mpsc::Receiver<Command>,
        empty_session: bool,
    ) -> bool {
        let mut slots = self.slots.lock().unwrap();
        let slot = slots.sessions.get_mut(label).unwrap();
        if !pending.is_empty() || slot.phase == SlotPhase::Retiring {
            return false;
        }
        if empty_session {
            slot.phase = SlotPhase::Retiring;
            return true;
        }
        slot.phase = SlotPhase::Idle;
        self.changed.send_replace(());
        false
    }

    fn mark_idle_retiring(&self, label: &str) -> bool {
        let mut slots = self.slots.lock().unwrap();
        // Unsolicited cleanup must win this transition before it can close the
        // queue. A reservation that got here first will either enqueue or drop.
        if slots.reserved.contains_key(label) {
            return false;
        }
        let slot = slots.sessions.get_mut(label).unwrap();
        if slot.phase != SlotPhase::Idle {
            return false;
        }
        slot.phase = SlotPhase::Retiring;
        true
    }

    fn spawn(
        &self,
        call: &Call,
        retiring: &McpCancel,
    ) -> Result<crate::ports::McpProcess, McpFailure> {
        let McpLaunch::Stdio {
            program,
            args,
            env,
            cwd,
        } = &call.execution.approved.server().launch
        else {
            return Err(McpFailure::Failed);
        };
        let mut child_env = BTreeMap::from([
            (OsString::from("PATH"), OsString::from(CLI_PATH)),
            (OsString::from("LANG"), OsString::from(CLI_LANG)),
        ]);
        if let Some(home) = &self.home {
            child_env.insert("HOME".into(), home.as_os_str().into());
        }
        child_env.extend(env.iter().map(|(name, value)| (name.into(), value.into())));
        call.execution
            .approved
            .grant()
            .try_admit_start(|| {
                if retiring.is_cancelled() {
                    Err(McpFailure::Cancelled)
                } else {
                    call.check()
                }
            })
            .ok_or(McpFailure::NotApproved)??;
        self.spawner
            .spawn(McpProcessLaunch {
                program,
                args,
                cwd,
                env: &child_env,
            })
            .map_err(|_| McpFailure::Failed)
    }
}

async fn retire_slot(mut slot: Slot) {
    slot.retire.cancel();
    let _ = slot.done.wait_for(|done| *done).await;
}

struct WriteGrant {
    grant: McpGrant,
    deadline: Instant,
    cancel: [McpCancel; 4],
}

impl WriteGrant {
    fn new(call: &Call, retiring: &McpCancel) -> Self {
        Self {
            grant: call.execution.approved.grant().clone(),
            deadline: call.execution.deadline,
            cancel: [
                call.execution.cancel.clone(),
                call.abandoned.clone(),
                call.stop.clone(),
                retiring.clone(),
            ],
        }
    }
}

struct CheckedWrite(Sender, Arc<Mutex<Option<WriteGrant>>>);

struct ReplyOnly(AsyncRwTransport<RoleClient, Receiver, CheckedWrite>);

impl Transport<RoleClient> for ReplyOnly {
    type Error = io::Error;

    fn send(
        &mut self,
        item: ClientJsonRpcMessage,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        self.0.send(item)
    }

    async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
        loop {
            let message = self.0.receive().await?;
            if matches!(
                message,
                ServerJsonRpcMessage::Response(_) | ServerJsonRpcMessage::Error(_)
            ) {
                return Some(message);
            }
            tokio::task::consume_budget().await;
        }
    }

    async fn close(&mut self) -> io::Result<()> {
        self.0.close().await
    }
}

impl AsyncWrite for CheckedWrite {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let Self(pipe, writing) = self.get_mut();
        let writing = writing.lock().unwrap();
        let permitted = writing.as_ref().is_some_and(|write| {
            write.grant.try_admit_start(|| {
                Instant::now() < write.deadline && !write.cancel.iter().any(McpCancel::is_cancelled)
            }) == Some(true)
        });
        if !permitted {
            return Poll::Ready(Err(io::ErrorKind::PermissionDenied.into()));
        }
        Pin::new(pipe).poll_write(cx, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
