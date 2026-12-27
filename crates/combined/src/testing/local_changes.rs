#![cfg(feature = "test-support")]
//! A git that answers from what a test put there, and can hold its reads.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::model::{
    BaseName, ChangeStatus, ChangedFile, Changes, ChangesCount, ChangesError, ChangesHead,
    ChangesTarget, Checkout, Fingerprint, FollowedPath, LetIn, Worktree, Worktrees,
};
use crate::ports::{BaseVersion, Cancel, CommitFile, FileBase, LocalChanges};

/// One file asked for as the base has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseAsk {
    pub path: String,
    pub base: Option<String>,
    pub known: Option<String>,
}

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
    /// What a file is in the base, `None` for no file.
    in_base: Option<BaseVersion>,
    asks: Vec<BaseAsk>,
    commit_looks: usize,
    /// The repository's worktrees besides the space's own, each with its files.
    worktrees: BTreeMap<String, Vec<ChangedFile>>,
    /// The branches checked out in them, `None` where there is none; `work` if it isn't here. The
    /// space's own folder has the empty path.
    checkouts: BTreeMap<String, Option<String>>,
    /// The folder the space is in every worktree, as git's prefix.
    prefix: String,
    /// Other names of the folders of worktrees, as links make them.
    names: BTreeMap<String, String>,
    /// When a count finds that a worktree changed; at 7 if it isn't here.
    changed: BTreeMap<String, u64>,
    /// The worktree of each read begun, in order.
    read_in: Vec<Option<String>>,
    lists: usize,
    /// The paths whose files were counted, as each count began.
    counts: Vec<String>,
    /// Counts begun wait, and nothing else does.
    counts_held: bool,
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

    /// How many times a commit's file has been looked for.
    pub fn commit_looks(&self) -> usize {
        self.state().commit_looks
    }

    /// The repository has a worktree at `path`, on a branch of the folder's name, with `files`.
    pub fn worktree_at(&self, path: &str, files: Vec<ChangedFile>) {
        let mut state = self.state();
        state.version += 1;
        state.worktrees.insert(path.to_owned(), files);
    }

    /// `branch` is checked out in the worktree at `path`, the space's own for the empty path;
    /// without one, a commit alone is.
    pub fn check_out(&self, path: &str, branch: Option<&str>) {
        let mut state = self.state();
        state.version += 1;
        let branch = branch.map(str::to_owned);
        state.checkouts.insert(path.to_owned(), branch);
    }

    /// The space is the subfolder that git's `prefix` names.
    pub fn in_folder(&self, prefix: &str) {
        self.state().prefix = prefix.to_owned();
    }

    /// `name` leads to the folder `path`, which git calls so.
    pub fn name(&self, name: &str, path: &str) {
        let names = &mut self.state().names;
        names.insert(name.to_owned(), path.to_owned());
    }

    /// Counts find from now on that the worktree at `path` changed at `ms`.
    pub fn changed_at(&self, path: &str, ms: u64) {
        self.state().changed.insert(path.to_owned(), ms);
    }

    /// The worktree at `path` is removed.
    pub fn remove_worktree(&self, path: &str) {
        let mut state = self.state();
        state.version += 1;
        state.worktrees.remove(path);
    }

    /// The worktree of each read begun, in order.
    pub fn read_in(&self) -> Vec<Option<String>> {
        self.state().read_in.clone()
    }

    pub fn lists(&self) -> usize {
        self.state().lists
    }

    pub fn counts(&self) -> Vec<String> {
        self.state().counts.clone()
    }

    /// Whether counts begun from now on wait.
    pub fn hold_counts(&self, held: bool) {
        self.state().counts_held = held;
        self.released.notify_all();
    }

    pub fn checks(&self) -> usize {
        self.state().checks
    }

    pub fn reads(&self) -> Vec<Option<String>> {
        self.state().reads.clone()
    }

    /// What every file is in the base from now on.
    pub fn in_base(&self, version: BaseVersion) {
        self.state().in_base = Some(version);
    }

    /// The files asked for as the base has them, in the order they began.
    pub fn asks(&self) -> Vec<BaseAsk> {
        self.state().asks.clone()
    }

    /// Waits while reads are held. An error if the read was stopped meanwhile.
    fn wait(
        &self,
        mut state: MutexGuard<'_, State>,
        stops: u64,
        cancel: &Cancel,
    ) -> Result<(), ChangesError> {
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
        Ok(())
    }

    pub fn cancelled(&self) -> usize {
        self.state().cancelled
    }
}

impl State {
    /// The path git lists for `worktree`, `None` for the space's own.
    fn listed(&self, folder: &str, worktree: Option<&str>) -> Option<String> {
        let path = worktree?;
        let path = self.names.get(path).map_or(path, String::as_str);
        (path != folder).then(|| path.to_owned())
    }

    fn branch_in(&self, folder: &str, worktree: Option<&str>) -> Option<String> {
        let path = self.listed(folder, worktree).unwrap_or_default();
        match self.checkouts.get(&path) {
            Some(branch) => branch.clone(),
            None => Some(self.branch.clone().unwrap_or_else(|| "work".to_owned())),
        }
    }

    fn checkout(&self, folder: &str, worktree: Option<&str>) -> Option<Arc<Checkout>> {
        let branch = self.branch_in(folder, worktree)?;
        let at = self.listed(folder, worktree);
        let inside = self.prefix.trim_end_matches('/');
        Some(Arc::new(Checkout {
            branch,
            git_folder: format!("{}/.git", at.as_deref().unwrap_or(folder)).into(),
            folder: at.map(|path| LetIn {
                path: match inside {
                    "" => path,
                    inside => format!("{path}/{inside}"),
                },
                seen: Vec::new(),
            }),
        }))
    }

    /// The files of what `target` names.
    fn files_of(
        &self,
        folder: &str,
        target: &ChangesTarget,
    ) -> Result<Vec<ChangedFile>, ChangesError> {
        let Some(path) = self.listed(folder, target.worktree.as_deref()) else {
            return Ok(self.files.clone());
        };
        let files = self.worktrees.get(&path);
        files.cloned().ok_or(ChangesError::WorktreeGone)
    }
}

impl LocalChanges for FakeLocalChanges {
    fn check(
        &self,
        folder: &str,
        target: &ChangesTarget,
        _cancel: &Cancel,
    ) -> Result<Fingerprint, ChangesError> {
        let mut state = self.state();
        state.checks += 1;
        match &state.failure {
            Some(error) => Err(error.clone()),
            None => state
                .files_of(folder, target)
                .map(|_| Fingerprint(state.version.to_string())),
        }
    }

    /// The changes as they were when the read began.
    fn read(
        &self,
        folder: &str,
        target: &ChangesTarget,
        cancel: &Cancel,
    ) -> Result<Changes, ChangesError> {
        let base = target.base.as_ref().map(|base| base.as_str().to_owned());
        let mut state = self.state();
        state.reads.push(base.clone());
        state.read_in.push(target.worktree.clone());
        let stops = state.stops;
        let found = match state.failure.as_ref().or(state.read_failure.as_ref()) {
            Some(error) => Err(error.clone()),
            None => state.files_of(folder, target).map(|files| Changes {
                head: ChangesHead {
                    worktree: state.listed(folder, target.worktree.as_deref()),
                    prefix: state.prefix.clone(),
                    branch: state.branch_in(folder, target.worktree.as_deref()),
                    commit: Some("1".repeat(40)),
                    base_name: base.unwrap_or_else(|| "origin/main".to_owned()),
                    base_commit: Some("2".repeat(40)),
                    doing: None,
                    conflicts: 0,
                    checkout: state.checkout(folder, target.worktree.as_deref()),
                },
                files,
                truncated: false,
                omitted_new: 0,
                fingerprint: Fingerprint(state.version.to_string()),
            }),
        };
        self.wait(state, stops, cancel)?;
        found
    }

    fn count(
        &self,
        folder: &str,
        target: &ChangesTarget,
        wanted: bool,
        cancel: &Cancel,
    ) -> Result<ChangesCount, ChangesError> {
        let mut state = self.state();
        state
            .counts
            .push(target.worktree.clone().unwrap_or_default());
        while state.counts_held && !cancel.is_cancelled() {
            state = self
                .released
                .wait_timeout(state, Duration::from_millis(5))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        if cancel.is_cancelled() {
            return Err(ChangesError::Cancelled);
        }
        state.files_of(folder, target).map(|files| ChangesCount {
            files: wanted.then_some(files.len() as u64),
            changed_ms: target
                .worktree
                .as_ref()
                .and_then(|path| state.changed.get(path).copied())
                .or(Some(7)),
        })
    }

    /// The space's own first, and the rest by their paths.
    fn worktrees(&self, folder: &str, _cancel: &Cancel) -> Result<Worktrees, ChangesError> {
        let mut state = self.state();
        state.lists += 1;
        if let Some(error) = &state.failure {
            return Err(error.clone());
        }
        let one = |path: &str, own| Worktree {
            path: path.to_owned(),
            branch: path.rsplit('/').next().map(str::to_owned),
            commit: Some("1".repeat(40)),
            changed_ms: Some(5),
            locked: false,
            own,
        };
        let others = state.worktrees.keys().map(|path| one(path, false));
        Ok(Worktrees {
            worktrees: [one(folder, true)].into_iter().chain(others).collect(),
            left_out: 0,
        })
    }

    fn worktree(
        &self,
        folder: &str,
        path: &str,
        _cancel: &Cancel,
    ) -> Result<Option<String>, ChangesError> {
        let state = self.state();
        let Some(path) = state.listed(folder, Some(path)) else {
            return Ok(None);
        };
        let found = state.worktrees.contains_key(&path);
        found
            .then_some(Some(path))
            .ok_or(ChangesError::WorktreeGone)
    }

    /// The base's version as it was when this began; the file isn't looked at.
    fn file_base(
        &self,
        _folder: &str,
        path: &FollowedPath,
        base: Option<&BaseName>,
        known: Option<&str>,
        _max_bytes: usize,
        cancel: &Cancel,
    ) -> Result<FileBase, ChangesError> {
        let base = base.map(|base| base.as_str().to_owned());
        let mut state = self.state();
        state.asks.push(BaseAsk {
            path: path.as_str().to_owned(),
            base: base.clone(),
            known: known.map(str::to_owned),
        });
        let stops = state.stops;
        let failure = state.failure.clone();
        let version = match state.in_base.clone() {
            Some(BaseVersion::Text { blob, .. }) if known == Some(blob.as_str()) => {
                BaseVersion::Same
            }
            Some(version) => version,
            None => BaseVersion::Absent,
        };
        self.wait(state, stops, cancel)?;
        match failure {
            Some(error) => Err(error),
            None => Ok(FileBase {
                base_name: base.unwrap_or_else(|| "origin/main".to_owned()),
                base_commit: Some("2".repeat(40)),
                version,
            }),
        }
    }

    fn commit_file(
        &self,
        _folder: &str,
        _commit: &str,
        _path: &str,
        _max_bytes: usize,
        cancel: &Cancel,
    ) -> Result<CommitFile, ChangesError> {
        let mut state = self.state();
        state.commit_looks += 1;
        let stops = state.stops;
        self.wait(state, stops, cancel)?;
        Ok(CommitFile::NoCommit)
    }

    fn shutdown(&self) {
        self.state().stops += 1;
        self.released.notify_all();
    }
}
