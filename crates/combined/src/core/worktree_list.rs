//! The list a worktree menu opens with: the newest first by what is known, cut to what one
//! message holds. A list comes with the times git's own files give, which edits that aren't
//! staged don't move; the later ones that counts found are remembered for the next list.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use combine_protocol::{Worktree as WireWorktree, WorktreesResult};

use crate::model::{SpaceId, Worktrees, WORKTREES_MAX};

/// The most spaces whose times are remembered; past that they start over.
const SPACES_MAX: usize = 64;
/// The most bytes the rows of one list take, well under one frame.
const LIST_BYTES_MAX: usize = 900 * 1024;

/// When the worktrees of each space's last list changed, as counts found it.
#[derive(Debug, Default)]
pub struct WorktreeTimes(BTreeMap<SpaceId, BTreeMap<String, Option<u64>>>);

impl WorktreeTimes {
    /// A look at the worktree `path` of the last list found that it changed at `changed_ms`.
    pub fn found(&mut self, space: &SpaceId, path: &str, changed_ms: Option<u64>) {
        let known = self.0.get_mut(space).and_then(|known| known.get_mut(path));
        if let Some(known) = known {
            *known = changed_ms.max(*known);
        }
    }

    /// `found` with what is known, the space's own first and the rest newest first. The times of
    /// worktrees that aren't in it are forgotten.
    pub fn list(&mut self, space: &SpaceId, found: Worktrees) -> WorktreesResult {
        if self.0.len() >= SPACES_MAX && !self.0.contains_key(space) {
            self.0.clear();
        }
        let before = self.0.remove(space).unwrap_or_default();
        let mut rows: Vec<WireWorktree> = found
            .worktrees
            .into_iter()
            .map(|worktree| WireWorktree {
                changed_ms: before
                    .get(&worktree.path)
                    .copied()
                    .flatten()
                    .max(worktree.changed_ms),
                path: worktree.path,
                branch: worktree.branch,
                commit: worktree.commit,
                locked: worktree.locked,
                own: worktree.own,
            })
            .collect();
        let times = rows.iter().map(|row| (row.path.clone(), row.changed_ms));
        self.0.insert(space.clone(), times.collect());
        rows.sort_by(|one, other| {
            let order = |row: &WireWorktree| (Reverse(row.own), Reverse(row.changed_ms));
            (order(one), &one.path).cmp(&(order(other), &other.path))
        });
        let mut bytes = 0;
        let fits = rows.iter().take(WORKTREES_MAX).take_while(|row| {
            bytes += serde_json::to_vec(row).map_or(LIST_BYTES_MAX, |text| text.len() + 1);
            bytes <= LIST_BYTES_MAX
        });
        let kept = fits.count();
        let left_out = found.left_out + (rows.len() - kept) as u64;
        rows.truncate(kept);
        WorktreesResult::List {
            worktrees: rows,
            left_out,
        }
    }
}
