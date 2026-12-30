#![cfg(feature = "test-support")]
//! The fake [`TerminalBackend`]: the adapter layer over the world. It filters other machines'
//! terminals out of `list` and `watch` and rejects them in `attach`, `kill` and `remove`.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use async_trait::async_trait;
use combine_protocol::TermId;
use futures::stream::{BoxStream, Stream, StreamExt};

use super::fake_attachment::FakeAttachment;
use super::world::{address_of, is_remote, lock, Shared, World, ID_PREFIX};
use super::{FakeConfig, FakeControl, FakePromptEnd, FakePutAnswer, FakeSendAnswer};
use crate::model::{Foreground, SpawnSpec, TermEvent, TermInfo};
use crate::ports::{
    AttachOptions, Attachment, BackendError, BackendResult, Blocked, Capabilities, CursorRow,
    PromptOutcome, PutResult, TerminalBackend,
};

/// An in-memory [`TerminalBackend`]; see [`FakeConfig`] for what it simulates.
pub struct FakeBackend {
    world: Shared,
}

impl FakeBackend {
    /// The backend and the handle that drives it. The backend's `id()` is `"fake"`.
    pub fn new(config: FakeConfig) -> (Arc<FakeBackend>, FakeControl) {
        let world = Arc::new(Mutex::new(World::new(config)));
        let backend = Arc::new(FakeBackend {
            world: Arc::clone(&world),
        });
        (backend, FakeControl::new(world))
    }

    /// The address of a live terminal on this machine, or why the call can't have it.
    fn resolve(&self, id: &TermId) -> BackendResult<String> {
        let address = address_of(id).ok_or_else(|| BackendError::UnknownTerminal(id.clone()))?;
        if is_remote(address) {
            return Err(BackendError::RemoteTerminal(id.clone()));
        }
        if lock(&self.world).live_local(address).is_none() {
            return Err(BackendError::UnknownTerminal(id.clone()));
        }
        Ok(address.to_string())
    }
}

/// Marks a send `Cancelled` if its future is dropped before it answers.
struct PromptEnd {
    world: Shared,
    index: usize,
    answered: bool,
}

impl Drop for PromptEnd {
    fn drop(&mut self) {
        if !self.answered {
            lock(&self.world).end_prompt(self.index, FakePromptEnd::Cancelled);
        }
    }
}

/// Marks a put `Cancelled` if its future is dropped before it answers.
struct PutEnd {
    world: Shared,
    index: usize,
    answered: bool,
}

impl Drop for PutEnd {
    fn drop(&mut self) {
        if !self.answered {
            lock(&self.world).end_put(self.index, FakePromptEnd::Cancelled);
        }
    }
}

struct Watch {
    world: Shared,
    subscriber: usize,
}

impl Stream for Watch {
    type Item = TermEvent;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<TermEvent>> {
        match lock(&self.world).poll_subscriber(self.subscriber, cx.waker()) {
            Some(event) => Poll::Ready(Some(event)),
            None => Poll::Pending,
        }
    }
}

#[async_trait]
impl TerminalBackend for FakeBackend {
    fn id(&self) -> &'static str {
        ID_PREFIX
    }

    fn instance(&self) -> Option<String> {
        Some("fake-core".to_string())
    }

    fn core_version(&self) -> Option<String> {
        Some(lock(&self.world).version())
    }

    fn capabilities(&self) -> Capabilities {
        lock(&self.world).capabilities()
    }

    async fn list(&self) -> BackendResult<Vec<TermInfo>> {
        Ok(lock(&self.world).list())
    }

    async fn watch(&self) -> BackendResult<BoxStream<'static, TermEvent>> {
        let subscriber = lock(&self.world).subscribe();
        Ok(Watch {
            world: Arc::clone(&self.world),
            subscriber,
        }
        .boxed())
    }

    async fn spawn(&self, spec: SpawnSpec) -> BackendResult<TermId> {
        lock(&self.world).spawn(spec)
    }

    async fn attach(&self, id: &TermId, opts: AttachOptions) -> BackendResult<Box<dyn Attachment>> {
        let address = self.resolve(id)?;
        let reference = lock(&self.world).attach(&address, opts)?;
        Ok(Box::new(FakeAttachment::new(
            Arc::clone(&self.world),
            reference.0,
        )))
    }

    async fn kill(&self, id: &TermId) -> BackendResult<()> {
        if let Some(error) = lock(&self.world).take_kill_error() {
            return Err(error);
        }
        let address = self.resolve(id)?;
        lock(&self.world).kill(&address);
        Ok(())
    }

    async fn remove(&self, id: &TermId) -> BackendResult<()> {
        if let Some(error) = lock(&self.world).take_remove_error() {
            return Err(error);
        }
        let address = address_of(id).ok_or_else(|| BackendError::UnknownTerminal(id.clone()))?;
        if is_remote(address) {
            return Err(BackendError::RemoteTerminal(id.clone()));
        }
        lock(&self.world).remove(address)
    }

    async fn rename(&self, id: &TermId, name: Option<&str>) -> BackendResult<()> {
        let address = self.resolve(id)?;
        lock(&self.world).rename(&address, name)
    }

    async fn send_prompt(&self, id: &TermId, text: &str) -> BackendResult<PromptOutcome> {
        let (index, answer, hold, delivery) = {
            let mut world = lock(&self.world);
            let (index, answer, hold) = world.start_prompt(id, text);
            (index, answer, hold, world.capabilities().prompt_delivery)
        };
        let mut end = PromptEnd {
            world: Arc::clone(&self.world),
            index,
            answered: false,
        };
        if !delivery {
            end.answered = true;
            lock(&self.world).end_prompt(index, FakePromptEnd::Answered);
            return Err(BackendError::InvalidRequest(
                "the fake has prompt_delivery off".to_string(),
            ));
        }
        if let Some(mut released) = hold {
            // `Err` means the hold was dropped, which releases the send too.
            match released.wait_for(|released| *released).await {
                Ok(_) | Err(_) => {}
            }
        }
        let result = match answer {
            Some(FakeSendAnswer::Sent { turn }) => Ok(PromptOutcome::Sent { turn }),
            Some(FakeSendAnswer::Blocked) => Ok(PromptOutcome::Held(Blocked)),
            Some(FakeSendAnswer::NotFound) => Err(BackendError::UnknownTerminal(id.clone())),
            Some(FakeSendAnswer::Finished) => {
                Err(BackendError::InvalidRequest("finished".to_string()))
            }
            Some(FakeSendAnswer::Timeout) => {
                Err(BackendError::Failed("terminal.send timed out".to_string()))
            }
            Some(FakeSendAnswer::Lost) => Err(BackendError::Failed(
                "the connection closed before the reply".to_string(),
            )),
            Some(FakeSendAnswer::Unsubmitted) => Ok(PromptOutcome::Unsubmitted),
            None => self.resolve(id).map(|_| PromptOutcome::Sent { turn: 0 }),
        };
        end.answered = true;
        lock(&self.world).end_prompt(index, FakePromptEnd::Answered);
        result
    }

    async fn cursor_row(&self, id: &TermId) -> BackendResult<Option<CursorRow>> {
        let address = self.resolve(id)?;
        let (answer, hold) = lock(&self.world).cursor_row(&address);
        if let Some(mut released) = hold {
            // `Err` means the hold was dropped, which releases the call too.
            match released.wait_for(|released| *released).await {
                Ok(_) | Err(_) => {}
            }
        }
        answer
    }

    async fn foreground(&self, id: &TermId) -> BackendResult<Option<Foreground>> {
        let address = self.resolve(id)?;
        let (answer, hold) = lock(&self.world).foreground(&address);
        if let Some(mut released) = hold {
            // `Err` means the hold was dropped, which releases the call too.
            match released.wait_for(|released| *released).await {
                Ok(_) | Err(_) => {}
            }
        }
        answer
    }

    async fn put_file(&self, id: &TermId, name: &str, bytes: &[u8]) -> BackendResult<PutResult> {
        let (index, answer, hold, capable) = {
            let mut world = lock(&self.world);
            let (index, answer, hold) = world.start_put(id, name, bytes);
            (index, answer, hold, world.capabilities().file_put)
        };
        let mut end = PutEnd {
            world: Arc::clone(&self.world),
            index,
            answered: false,
        };
        if !capable {
            end.answered = true;
            lock(&self.world).end_put(index, FakePromptEnd::Answered);
            return Err(BackendError::InvalidRequest(
                "the fake has file_put off".to_string(),
            ));
        }
        if let Some(mut released) = hold {
            // `Err` means the hold was dropped, which releases the put too.
            match released.wait_for(|released| *released).await {
                Ok(_) | Err(_) => {}
            }
        }
        let landed = |address: &str| PutResult {
            path: format!("/fake-core/files/{address}/{name}"),
            bytes: bytes.len() as u64,
        };
        let result = match answer {
            Some(FakePutAnswer::NotFound) => Err(BackendError::UnknownTerminal(id.clone())),
            Some(FakePutAnswer::Finished) => {
                Err(BackendError::InvalidRequest("finished".to_string()))
            }
            Some(FakePutAnswer::Failed(why)) => Err(BackendError::Failed(why)),
            Some(FakePutAnswer::Path(path)) => self.resolve(id).map(|_| PutResult {
                path,
                bytes: bytes.len() as u64,
            }),
            Some(FakePutAnswer::Put) | None => self.resolve(id).map(|address| landed(&address)),
        };
        end.answered = true;
        lock(&self.world).end_put(index, FakePromptEnd::Answered);
        result
    }
}
