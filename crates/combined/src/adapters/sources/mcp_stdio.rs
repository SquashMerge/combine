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
    McpResult,
};

const MAX_SESSIONS: usize = 16;
const IDLE: Duration = Duration::from_secs(10);
const EXIT_CHECK: Duration = Duration::from_millis(100);

type ResultTx = oneshot::Sender<Result<McpResult, McpFailure>>;
type Session = RunningService<RoleClient, ()>;

#[derive(Clone)]
struct Slot {
    hash: String,
    commands: mpsc::Sender<(Call, ResultTx)>,
    retire: McpCancelSender,
    retiring: McpCancel,
    done: watch::Receiver<bool>,
}

pub(super) struct Sessions {
    slots: Mutex<HashMap<String, Slot>>,
    home: Option<PathBuf>,
    spawner: Arc<dyn McpProcessSpawner>,
}

impl Sessions {
    pub fn new(home: Option<PathBuf>, spawner: Arc<dyn McpProcessSpawner>) -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            home,
            spawner,
        }
    }

    pub async fn execute(self: &Arc<Self>, call: Call) -> Result<McpResult, McpFailure> {
        let label = call.execution.approved.server().label.clone();
        let hash = call.execution.approved.server().definition_hash.clone();
        let (tx, rx) = oneshot::channel();
        {
            let mut slots = self.slots.lock().unwrap();
            call.check()?;
            if let Some(slot) = slots.get(&label) {
                if slot.hash != hash || slot.retiring.is_cancelled() {
                    return Err(McpFailure::Failed);
                }
                let permit = slot
                    .commands
                    .try_reserve()
                    .map_err(|_| McpFailure::Failed)?;
                let grant = call.execution.approved.grant().clone();
                grant
                    .try_admit_start(|| permit.send((call, tx)))
                    .ok_or(McpFailure::NotApproved)?;
            } else {
                if slots.len() == MAX_SESSIONS {
                    return Err(McpFailure::Failed);
                }
                let (commands, pending) = mpsc::channel(1);
                let (retire, retiring) = McpCancel::channel();
                let (finished, done) = watch::channel(false);
                let grant = call.execution.approved.grant().clone();
                grant
                    .try_admit_start(|| {
                        slots.insert(
                            label.clone(),
                            Slot {
                                hash,
                                commands,
                                retire,
                                retiring: retiring.clone(),
                                done,
                            },
                        );
                        tokio::spawn(Arc::clone(self).own(
                            label,
                            pending,
                            retiring,
                            finished,
                            (call, tx),
                        ));
                    })
                    .ok_or(McpFailure::NotApproved)?;
            }
        }
        rx.await.unwrap_or(Err(McpFailure::Failed))
    }

    pub async fn retire(&self, label: &str, definition_hash: &str) {
        let slot = self
            .slots
            .lock()
            .unwrap()
            .get(label)
            .filter(|slot| slot.hash == definition_hash)
            .cloned();
        if let Some(slot) = slot {
            retire_slot(slot).await;
        }
    }

    pub async fn shutdown(&self) {
        let slots: Vec<_> = self.slots.lock().unwrap().values().cloned().collect();
        futures::future::join_all(slots.into_iter().map(retire_slot)).await;
    }

    async fn own(
        self: Arc<Self>,
        label: String,
        mut pending: mpsc::Receiver<(Call, ResultTx)>,
        retiring: McpCancel,
        finished: watch::Sender<bool>,
        (mut call, mut reply): (Call, ResultTx),
    ) {
        let writing = Arc::new(Mutex::new(None));
        let mut group = None;
        let mut session = None;
        let mut stop = call.stop.clone();
        let terminal = loop {
            let params = call.params();
            *writing.lock().unwrap() = Some(WriteGrant::new(&call, &retiring));
            let result = tokio::select! {
                biased;
                why = call.interrupted() => Err(why),
                _ = retiring.cancelled() => Err(McpFailure::Cancelled),
                result = async {
                    if session.is_none() {
                        call.check()?;
                        let process = self.spawn(&call, &retiring)?;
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
                    let _ = reply.send(Ok(result));
                }
                Err(error) => break Some((reply, error)),
            }

            let idle = tokio::time::sleep(IDLE);
            tokio::pin!(idle);
            let mut exit = tokio::time::interval(EXIT_CHECK);
            let next = loop {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => break None,
                    _ = retiring.cancelled() => break None,
                    _ = &mut idle => break None,
                    _ = exit.tick() => {
                        if session.as_ref().is_some_and(Session::is_closed)
                            || group.as_mut().is_some_and(|group| group.has_exited()) {
                            break None;
                        }
                    }
                    next = pending.recv() => break next,
                }
            };
            let Some(next) = next else { break None };
            (call, reply) = next;
            stop = call.stop.clone();
        };

        pending.close();
        if let Some(group) = group {
            let _ = tokio::task::spawn_blocking(move || group.kill_and_reap()).await;
        }
        if let Some(mut session) = session {
            let _ = session.close().await;
        }
        self.slots.lock().unwrap().remove(&label);
        finished.send_replace(true);
        let reason = match terminal {
            Some((reply, reason)) => {
                let _ = reply.send(Err(reason));
                reason
            }
            None => McpFailure::Failed,
        };
        while let Ok((call, reply)) = pending.try_recv() {
            let _ = reply.send(Err(call.check().err().unwrap_or(reason)));
        }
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
