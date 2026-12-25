#![cfg(feature = "test-support")]
//! A git that answers from what a test put there, and can hold its reads.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::model::{
    BaseName, ChangeStatus, ChangedFile, Changes, ChangesError, ChangesHead, Fingerprint,
};
use crate::ports::{Cancel, LocalChanges};

#[derive(Default)]
struct State {
    /// Moves on with every edit, so a check tells them apart.
    version: u64,
    files: Vec<ChangedFile>,
    /// The branch switched to, in place of `work`.
    branch: Option<String>,
    failure: Option<ChangesError>,
    read_failure: Option<ChangesError>,
    held: bool,
    /// Moves on at each shutdown; a read begun before it ends cancelled.
    stops: u64,
    checks: usize,
    /// The base of each read begun, in order.
    reads: Vec<Option<String>>,
    cancelled: usize,
}

#[derive(Default)]
pub struct FakeLocalChanges {
    state: Mutex<State>,
    released: Condvar,
}

/// A changed file at `path` whose patch is `patch`.
pub fn changed_file(path: &str, patch: &str) -> ChangedFile {
    ChangedFile {
        path: path.to_owned(),
        old_path: None,
        status: ChangeStatus::Modified,
        binary: false,
        additions: 1,
        deletions: 0,
        patch: patch.to_owned(),
        truncated: false,
    }
}

impl FakeLocalChanges {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The folder's changes from now on.
    pub fn change(&self, files: Vec<ChangedFile>) {
        let mut state = self.state();
        state.version += 1;
        state.files = files;
        state.failure = None;
    }

    /// Another branch is checked out, its files the same.
    pub fn switch(&self, branch: &str) {
        let mut state = self.state();
        state.version += 1;
        state.branch = Some(branch.to_owned());
    }

    pub fn fail(&self, error: ChangesError) {
        let mut state = self.state();
        state.version += 1;
        state.failure = Some(error);
    }

    /// Reads begun from now on fail so, or succeed again, over a folder that stays as it is.
    pub fn fail_reads(&self, error: Option<ChangesError>) {
        self.state().read_failure = error;
    }

    /// Reads begun from now on wait for [`FakeLocalChanges::release`].
    pub fn hold(&self) {
        self.state().held = true;
    }

    pub fn release(&self) {
        self.state().held = false;
        self.released.notify_all();
    }

    pub fn checks(&self) -> usize {
        self.state().checks
    }

    pub fn reads(&self) -> Vec<Option<String>> {
        self.state().reads.clone()
    }

    pub fn cancelled(&self) -> usize {
        self.state().cancelled
    }
}

impl LocalChanges for FakeLocalChanges {
    fn check(
        &self,
        _folder: &str,
        _base: Option<&BaseName>,
        _cancel: &Cancel,
    ) -> Result<Fingerprint, ChangesError> {
        let mut state = self.state();
        state.checks += 1;
        match &state.failure {
            Some(error) => Err(error.clone()),
            None => Ok(Fingerprint(state.version.to_string())),
        }
    }

    /// The changes as they were when the read began.
    fn read(
        &self,
        _folder: &str,
        base: Option<&BaseName>,
        cancel: &Cancel,
    ) -> Result<Changes, ChangesError> {
        let base = base.map(|base| base.as_str().to_owned());
        let mut state = self.state();
        state.reads.push(base.clone());
        let stops = state.stops;
        let found = match state.failure.as_ref().or(state.read_failure.as_ref()) {
            Some(error) => Err(error.clone()),
            None => Ok(Changes {
                head: ChangesHead {
                    prefix: String::new(),
                    branch: Some(state.branch.clone().unwrap_or_else(|| "work".to_owned())),
                    commit: Some("1".repeat(40)),
                    base_name: base.unwrap_or_else(|| "origin/main".to_owned()),
                    base_commit: Some("2".repeat(40)),
                    doing: None,
                    conflicts: 0,
                },
                files: state.files.clone(),
                truncated: false,
                omitted_new: 0,
                fingerprint: Fingerprint(state.version.to_string()),
            }),
        };
        while state.held && state.stops == stops && !cancel.is_cancelled() {
            state = self
                .released
                .wait_timeout(state, Duration::from_millis(5))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        if state.stops != stops || cancel.is_cancelled() {
            state.cancelled += 1;
            return Err(ChangesError::Cancelled);
        }
        found
    }

    fn shutdown(&self) {
        self.state().stops += 1;
        self.released.notify_all();
    }
}
