//! Headless View definition checking (SPEC.md, Checking the view itself).

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// An authored error in the View, not a failure of the checker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewDiagnostic {
    /// JSON pointer into the View; empty at the root.
    pub pointer: String,
    pub message: String,
}

/// A check that could not finish. None of these outcomes certifies the View.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewCheckError {
    TimeLimit,
    MemoryLimit,
    Unavailable,
}

/// Checks a View on the calling thread, independently of the loader pool.
pub trait ViewCheck: Send + Sync {
    /// Returns all authored diagnostics in check order, or an empty list for a valid View.
    /// `expired` answers whether the caller's absolute deadline has passed; it must not
    /// block or restart the budget. A set `stop` also ends the check as `TimeLimit`.
    fn check(
        &self,
        view_json: &str,
        expired: Arc<dyn Fn() -> bool + Send + Sync>,
        stop: Arc<AtomicBool>,
    ) -> Result<Vec<ViewDiagnostic>, ViewCheckError>;
}
