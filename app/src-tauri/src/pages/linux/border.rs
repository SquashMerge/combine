//! The border between WebKit and Rust. A panic that went on into WebKit would end the app, so
//! nothing gets out of a call it makes but an answer.

use std::panic::{catch_unwind, AssertUnwindSafe};

use super::super::engine::{EngineEvent, ViewEvent, ViewId};
use super::super::service::EngineReports;

/// What `call` gives, or none when it panicked, which the panic hook has said.
pub fn caught<T>(call: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(call)).ok()
}

/// Answers a call WebKit makes for `view`. When Combine fails at it the answer is `otherwise`, and
/// the page is ended, which its tile says.
pub fn answer<T>(
    view: ViewId,
    reports: &EngineReports,
    otherwise: T,
    call: impl FnOnce() -> T,
) -> T {
    caught(call).unwrap_or_else(|| {
        reports.send(EngineEvent::View(view, ViewEvent::Broke));
        otherwise
    })
}

#[cfg(test)]
mod tests {
    use super::super::super::service::PagesQueue;
    use super::*;

    #[test]
    fn a_panic_ends_the_page_and_not_the_app() {
        let queue = PagesQueue::default();
        let reports = queue.engine();
        let view = ViewId(3);
        assert!(answer(view, &reports, false, || true));
        assert!(queue.reported().is_none());
        assert!(!answer(view, &reports, false, || panic!("as if")));
        let broke = Some(EngineEvent::View(view, ViewEvent::Broke));
        assert_eq!(queue.reported(), broke);
    }
}
