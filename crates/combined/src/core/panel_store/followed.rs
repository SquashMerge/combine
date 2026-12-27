//! File panels: Markdown panels whose `panel.json` names a project file. The text shown is that
//! file's, read again after each change; the store never asks for the file to be written or
//! deleted, and stores nothing of its text.

use std::collections::BTreeSet;

use combine_protocol::{PanelError, PanelState};

use super::{
    bump_range, plain_error, IdSource, Out, PanelApiError, PanelEffect, PanelView, Record,
    SpaceState,
};
use crate::core::panels::PANEL_FILE;
use crate::model::{ContentHash, FollowedPath, Millis, PanelBody};
use crate::ports::{FileMark, FileProblem, FollowedText};

/// What the store knows of the file a panel follows. The text itself is the record's `source`.
#[derive(Default)]
pub(super) struct FollowState {
    /// The hash of the text, once one was read.
    hash: Option<ContentHash>,
    /// Why the file couldn't be shown at its last read.
    problem: Option<PanelError>,
    /// The first and the last change reported since the last read was asked for.
    change: Option<(Millis, Millis)>,
    /// A read of the file is out.
    reading: bool,
    retry_at: Option<Millis>,
}

impl FollowState {
    /// The problem, while a text read earlier is still shown.
    pub(super) fn problem_beside_text(&self) -> Option<&PanelError> {
        self.problem.as_ref().filter(|_| self.hash.is_some())
    }

    /// The panel's state, and its error while it is `failed`.
    fn state(&self) -> (PanelState, Option<PanelError>) {
        match (&self.hash, &self.problem) {
            (Some(_), _) => (PanelState::Validated, None),
            (None, Some(problem)) => (PanelState::Failed, Some(problem.clone())),
            (None, None) => (PanelState::Validating, None),
        }
    }
}

impl Record {
    fn followed_path(&self) -> Option<&FollowedPath> {
        match &self.file.body {
            PanelBody::File(path) => Some(path),
            PanelBody::Static(_) | PanelBody::Plugin(_) | PanelBody::Web(_) => None,
        }
    }

    /// The path of the file the panel follows now: none once it is closed or removed.
    fn live_path(&self) -> Option<&FollowedPath> {
        self.followed_path().filter(|_| self.live())
    }

    /// Forgets the text and what is known of the file.
    pub(super) fn drop_followed(&mut self) {
        if self.followed_path().is_some() {
            self.source = String::new();
            self.follow = FollowState::default();
        }
    }
}

impl SpaceState {
    /// The first live file panel of `path`, by ID.
    pub(super) fn live_file_panel(&self, path: &FollowedPath) -> Option<PanelView> {
        self.records
            .iter()
            .find(|(_, rec)| rec.live_path() == Some(path))
            .map(|(id, rec)| self.view_of(id, rec))
    }

    /// The first closed file panel of `path`, by ID.
    pub(super) fn closed_file_panel(&self, path: &FollowedPath) -> Option<String> {
        self.records
            .iter()
            .find(|(_, rec)| rec.closed && rec.followed_path() == Some(path))
            .map(|(id, _)| id.clone())
    }

    /// Shows a closed file panel again as it was, at a new revision, and reads its file.
    pub(super) fn show_closed(
        &mut self,
        out: &mut Out,
        id: &str,
        ids: &mut dyn IdSource,
    ) -> Result<PanelView, PanelApiError> {
        if let Some(rec) = self.records.get_mut(id) {
            rec.revision = ids.take_id();
            rec.dropped = None;
            // A save failed, or the close dropped one that hadn't landed.
            if rec.known.0 == FileMark::Missing || rec.save_failed {
                rec.pending.insert(PANEL_FILE);
            }
        }
        self.begin_validation(out, id, None);
        self.service(out, id);
        self.view_now(id)
    }

    /// Sets a file panel's state from what was read of its file, and asks for the first read if
    /// there was none and none is out or due. Whether the panel is a file panel.
    pub(super) fn settle_followed(&mut self, out: &mut Out, id: &str) -> bool {
        let Some(rec) = self.records.get_mut(id) else {
            return false;
        };
        if rec.followed_path().is_none() {
            return false;
        }
        (rec.state, rec.error) = rec.follow.state();
        if rec.state == PanelState::Validating && !rec.follow.reading && rec.follow.change.is_none()
        {
            self.read_followed(out, id);
        }
        true
    }

    fn read_followed(&mut self, out: &mut Out, id: &str) {
        let Some(rec) = self.records.get_mut(id) else {
            return;
        };
        let Some(path) = rec.followed_path().cloned() else {
            return;
        };
        rec.follow.reading = true;
        rec.follow.change = None;
        rec.follow.retry_at = None;
        out.effects.push(PanelEffect::ReadFollowed {
            space: self.id.clone(),
            panel: id.to_owned(),
            path,
        });
    }

    /// Asks for a live file panel's file to be read now, whether or not a change was reported.
    /// Whether there is such a read to wait for.
    pub(super) fn read_followed_now(&mut self, out: &mut Out, id: &str) -> bool {
        let Some(rec) = self.records.get(id).filter(|rec| rec.live_path().is_some()) else {
            return false;
        };
        if !rec.follow.reading {
            self.read_followed(out, id);
        }
        true
    }

    /// The file `path` may have changed.
    pub(super) fn followed_changed(&mut self, path: &FollowedPath, now: Millis) {
        for rec in self.records.values_mut() {
            if rec.live_path() == Some(path) {
                bump_range(&mut rec.follow.change, now);
            }
        }
    }

    /// When the panel's file is read next. None while the space rests, and while a read is out:
    /// a change reported meanwhile is due once that has ended.
    fn followed_due(&self, rec: &Record) -> Option<Millis> {
        if self.follow_rests || rec.live_path().is_none() || rec.follow.reading {
            return None;
        }
        let change = rec.follow.change.map(|range| self.debounce_due(range));
        change.into_iter().chain(rec.follow.retry_at).min()
    }

    pub(super) fn followed_deadline(&self) -> Option<Millis> {
        self.records
            .values()
            .filter_map(|rec| self.followed_due(rec))
            .min()
    }

    pub(super) fn tick_followed(&mut self, out: &mut Out, now: Millis) {
        let due: Vec<String> = self
            .records
            .iter()
            .filter(|(_, rec)| self.followed_due(rec).is_some_and(|at| at <= now))
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            self.read_followed(out, &id);
        }
    }

    /// The paths of the live file panels, each once.
    pub(super) fn followed_files(&self) -> Vec<FollowedPath> {
        let paths: BTreeSet<&FollowedPath> = self
            .records
            .values()
            .filter_map(Record::live_path)
            .collect();
        paths.into_iter().cloned().collect()
    }

    /// The paths of the space's file panels, those of live panels before those of closed ones.
    pub(super) fn file_panel_paths(&self) -> Vec<FollowedPath> {
        let live = self.records.values().filter_map(Record::live_path);
        let closed = self.records.values().filter(|rec| rec.closed);
        live.chain(closed.filter_map(Record::followed_path))
            .cloned()
            .collect()
    }

    /// A read of `path` for the panel ended. The first text fills the revision that waits for
    /// it; another text takes a new revision; a problem never does.
    pub(super) fn on_followed(
        &mut self,
        out: &mut Out,
        id: &str,
        path: &FollowedPath,
        read: Result<FollowedText, FileProblem>,
        now: Millis,
        ids: &mut dyn IdSource,
    ) {
        let retry_ms = self.timing.retry_ms;
        let Some(rec) = self
            .records
            .get_mut(id)
            .filter(|rec| rec.followed_path() == Some(path))
        else {
            return;
        };
        rec.follow.reading = false;
        if !rec.live() {
            return;
        }
        // These may end without a change of the file itself: a folder turns readable, or a real
        // one takes the place of a link.
        if matches!(
            read,
            Err(FileProblem::Unreadable(_) | FileProblem::Outside | FileProblem::InsideGit)
        ) {
            rec.follow.retry_at = Some(now.saturating_add(Millis(retry_ms)));
        }
        match read {
            Err(problem) => {
                let problem = plain_error(problem.code(), problem.to_string());
                if rec.follow.problem.as_ref() == Some(&problem) {
                    return;
                }
                rec.follow.problem = Some(problem);
            }
            Ok(read) => {
                let had_problem = rec.follow.problem.take().is_some();
                if rec.follow.hash == Some(read.hash) {
                    if !had_problem {
                        return;
                    }
                } else {
                    if rec.follow.hash.is_some() || had_problem {
                        rec.revision = ids.take_id();
                        rec.dropped = None;
                    }
                    rec.follow.hash = Some(read.hash);
                    rec.source = read.text;
                }
            }
        }
        (rec.state, rec.error) = rec.follow.state();
        self.changed(out, id);
    }
}
