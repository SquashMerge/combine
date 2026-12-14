//! A change signal for async waiters, built on std alone: no runtime, no timer and no clock.
//! Ports and core use it to say "something changed, look again"; what changed is read from the
//! state the signal guards, never from the signal.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

/// Wakes every [`ChangeListener`] made from it. Clones share one signal.
#[derive(Clone, Default)]
pub struct ChangeSignal(Arc<Mutex<Inner>>);

#[derive(Default)]
struct Inner {
    version: u64,
    next_key: u64,
    wakers: HashMap<u64, Waker>,
}

impl ChangeSignal {
    pub fn new() -> ChangeSignal {
        ChangeSignal::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Marks a change and wakes every listener waiting on one.
    pub fn notify(&self) {
        let wakers = {
            let mut inner = self.lock();
            inner.version = inner.version.wrapping_add(1);
            std::mem::take(&mut inner.wakers)
        };
        for waker in wakers.into_values() {
            waker.wake();
        }
    }

    /// A listener that sees only the changes after this call. Make it before checking the state
    /// it guards, so a change between the check and the wait is not missed.
    pub fn listen(&self) -> ChangeListener {
        let seen = self.lock().version;
        ChangeListener {
            signal: self.clone(),
            seen,
        }
    }
}

/// One waiter's view of a [`ChangeSignal`]: the last change it has seen.
pub struct ChangeListener {
    signal: ChangeSignal,
    seen: u64,
}

impl ChangeListener {
    /// Resolves at the first change this listener hasn't seen, and marks it seen.
    pub fn changed(&mut self) -> Changed<'_> {
        Changed {
            listener: self,
            key: None,
        }
    }
}

/// The future [`ChangeListener::changed`] returns. Dropping it unregisters its waker.
pub struct Changed<'a> {
    listener: &'a mut ChangeListener,
    key: Option<u64>,
}

impl Future for Changed<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        // A waker's clone and its destructor may run any code, even code that notifies this
        // signal: clone the incoming one before locking, and drop the one it replaces only
        // after unlocking.
        let incoming = cx.waker().clone();
        let signal = this.listener.signal.clone();
        let mut inner = signal.lock();
        if inner.version != this.listener.seen {
            this.listener.seen = inner.version;
            let old = this.key.take().and_then(|key| inner.wakers.remove(&key));
            drop(inner);
            drop(old);
            drop(incoming);
            return Poll::Ready(());
        }
        let key = match this.key {
            Some(key) => key,
            None => {
                let key = inner.next_key;
                inner.next_key = inner.next_key.wrapping_add(1);
                this.key = Some(key);
                key
            }
        };
        let unused = match inner.wakers.get(&key) {
            Some(waker) if waker.will_wake(&incoming) => Some(incoming),
            _ => inner.wakers.insert(key, incoming),
        };
        drop(inner);
        drop(unused);
        Poll::Pending
    }
}

impl Drop for Changed<'_> {
    fn drop(&mut self) {
        if let Some(key) = self.key {
            let old = self.listener.signal.lock().wakers.remove(&key);
            drop(old);
        }
    }
}
