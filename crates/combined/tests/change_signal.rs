//! `ChangeSignal` runs no waker code under its lock: a waker whose last drop notifies the same
//! signal neither deadlocks a dropped waiter nor a waiter polled again with another waker.

use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread;
use std::time::Duration;

use combined::ports::ChangeSignal;

/// Long enough that only a deadlock misses it.
const BOUND: Duration = Duration::from_secs(10);

/// A waker that counts its wakes and notifies `signal` when its last reference is dropped.
struct NotifyOnDrop {
    signal: ChangeSignal,
    woken: Arc<AtomicUsize>,
    dropped: Arc<AtomicUsize>,
}

impl Wake for NotifyOnDrop {
    fn wake(self: Arc<Self>) {
        self.woken.fetch_add(1, Ordering::SeqCst);
    }
}

impl Drop for NotifyOnDrop {
    fn drop(&mut self) {
        self.signal.notify();
        self.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

fn notifying_waker(signal: &ChangeSignal, dropped: &Arc<AtomicUsize>) -> Waker {
    Waker::from(Arc::new(NotifyOnDrop {
        signal: signal.clone(),
        woken: Arc::new(AtomicUsize::new(0)),
        dropped: Arc::clone(dropped),
    }))
}

/// Runs `body` on its own thread and fails if it doesn't return within [`BOUND`].
fn within_bound(body: impl FnOnce() + Send + 'static) {
    let (done, finished) = mpsc::channel();
    thread::spawn(move || {
        body();
        let _ = done.send(());
    });
    finished
        .recv_timeout(BOUND)
        .expect("the waiter deadlocked on its own signal");
}

#[test]
fn dropping_a_pending_waiter_drops_its_waker_outside_the_lock() {
    within_bound(|| {
        let signal = ChangeSignal::new();
        let dropped = Arc::new(AtomicUsize::new(0));
        let mut listener = signal.listen();
        {
            let mut changed = pin!(listener.changed());
            let waker = notifying_waker(&signal, &dropped);
            let mut cx = Context::from_waker(&waker);
            assert_eq!(changed.as_mut().poll(&mut cx), Poll::Pending);
            drop(waker);
            assert_eq!(
                dropped.load(Ordering::SeqCst),
                0,
                "the signal holds its waker"
            );
        }
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        // The waker's own notification is a change the listener sees.
        let noop = Waker::noop();
        let mut cx = Context::from_waker(noop);
        assert_eq!(pin!(listener.changed()).poll(&mut cx), Poll::Ready(()));
    });
}

#[test]
fn polling_again_with_another_waker_drops_the_old_one_outside_the_lock() {
    within_bound(|| {
        let signal = ChangeSignal::new();
        let dropped = Arc::new(AtomicUsize::new(0));
        let mut listener = signal.listen();
        let mut changed = pin!(listener.changed());
        let first = notifying_waker(&signal, &dropped);
        assert_eq!(
            changed.as_mut().poll(&mut Context::from_waker(&first)),
            Poll::Pending
        );
        drop(first);
        let second = notifying_waker(&signal, &dropped);
        // Replacing the first waker drops its last reference, which notifies the signal.
        assert_eq!(
            changed.as_mut().poll(&mut Context::from_waker(&second)),
            Poll::Pending
        );
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        // That notification is a change, and resolving drops the second waker's registration.
        assert_eq!(
            changed.as_mut().poll(&mut Context::from_waker(&second)),
            Poll::Ready(())
        );
        drop(second);
        assert_eq!(dropped.load(Ordering::SeqCst), 2);
    });
}
