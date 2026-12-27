//! Layout sync: one state machine for every space's `layout.json`. No I/O, no clock.
//!
//! The server feeds it what it learned from the file store (reads, write outcomes, change
//! events), what clients asked for (watch, unwatch, mutate) and the time. It answers with
//! effects to run, replies to send and spaces whose layout changed. Time arrives as [`Millis`].
//!
//! Per space it keeps the layout as last read from disk (`disk`), that layout with the pending
//! ops applied (`current`), and the hash of the last bytes read or written (`known_hash`), which
//! is how the daemon tells its own writes from outside edits.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use combine_protocol as wire;

use crate::core::effects::ConnectionId;
use crate::core::layout::{
    apply_ops, default_layout, diff_fields, encode_layout, find_tile, first_tile, has_tile,
    identity_origins, parse_layout, tile_holding, validate_layout, AppliedOps, FieldPath,
    LayoutError, LayoutOp, OpReach, Origins, LAYOUT_MAX_BYTES,
};
use crate::model::{
    ContentHash, LayoutRevision, LayoutTabId, Millis, PanelId, SpaceId, SpaceLayout, SplitDir,
    SplitNode, TileId,
};
use crate::ports::{StoreError, StoredFile, WriteOutcome};

/// How long the sync waits before writing, and before retrying a write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutTiming {
    /// Quiet time after the latest mutation before the batch is written.
    pub debounce_ms: u64,
    /// The longest a batch may wait, counted from its first mutation, however busy.
    pub max_wait_ms: u64,
    /// The wait before trying again after a failed or read-only write.
    pub retry_ms: u64,
}

impl Default for LayoutTiming {
    fn default() -> LayoutTiming {
        LayoutTiming {
            debounce_ms: 500,
            max_wait_ms: 2_000,
            retry_ms: 5_000,
        }
    }
}

/// What the file store found when it read a space's `layout.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutRead {
    Missing,
    Found {
        bytes: Vec<u8>,
        hash: ContentHash,
        read_only: bool,
    },
    /// The file is larger than [`LAYOUT_MAX_BYTES`], so the store didn't read it whole.
    TooLarge {
        size: u64,
        read_only: bool,
    },
    /// The read itself failed, so nothing is known about the file's content.
    Failed(String),
}

/// How a write ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutWritten {
    Ok {
        hash: ContentHash,
        read_only: bool,
    },
    /// The project can't be written and there is no fallback.
    ReadOnly(String),
    Failed(String),
}

impl From<StoredFile> for LayoutRead {
    fn from(file: StoredFile) -> LayoutRead {
        LayoutRead::Found {
            bytes: file.bytes,
            hash: file.hash,
            read_only: file.read_only,
        }
    }
}

impl From<Option<StoredFile>> for LayoutRead {
    fn from(file: Option<StoredFile>) -> LayoutRead {
        file.map_or(LayoutRead::Missing, LayoutRead::from)
    }
}

impl From<StoreError> for LayoutRead {
    fn from(error: StoreError) -> LayoutRead {
        match error {
            StoreError::TooLarge { size, read_only } => LayoutRead::TooLarge { size, read_only },
            other => LayoutRead::Failed(store_error_detail(other)),
        }
    }
}

impl From<WriteOutcome> for LayoutWritten {
    fn from(outcome: WriteOutcome) -> LayoutWritten {
        LayoutWritten::Ok {
            hash: outcome.hash,
            read_only: outcome.read_only,
        }
    }
}

impl From<StoreError> for LayoutWritten {
    fn from(error: StoreError) -> LayoutWritten {
        match error {
            StoreError::ReadOnly(detail) => LayoutWritten::ReadOnly(detail),
            other => LayoutWritten::Failed(store_error_detail(other)),
        }
    }
}

pub(super) fn store_error_detail(error: StoreError) -> String {
    match error {
        StoreError::InvalidPath => "invalid path".to_string(),
        StoreError::Unavailable(detail) | StoreError::ReadOnly(detail) => detail,
        StoreError::TooLarge { size, .. } => format!("the file is {size} bytes"),
    }
}

/// What a write that is starting carries: the bytes of the layout at that moment, and the hash
/// of the file's content the write replaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteStart {
    pub bytes: Vec<u8>,
    pub known_hash: Option<ContentHash>,
}

/// Work for the server to do and report back with [`Layouts::apply_read`] or
/// [`Layouts::apply_write`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutEffect {
    Watch {
        space: SpaceId,
    },
    Read {
        space: SpaceId,
    },
    /// `bytes` are the batch as it was at flush time. The write itself takes its bytes when it
    /// starts, from [`Layouts::start_write`], because reads applied in between can rebase or
    /// drop the batch.
    Write {
        space: SpaceId,
        bytes: Vec<u8>,
        op_count: usize,
    },
}

/// A reply owed to a client: the space's [`SpaceLayoutStatus`] at the time of sending, tagged
/// with the request it answers. A client that got a reply for the current revision doesn't need
/// the push for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutReply {
    pub conn: ConnectionId,
    pub request: u64,
    pub space: SpaceId,
}

/// Why a mutation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MutateError {
    UnknownSpace,
    NotWatched,
    Stale,
    Invalid(String),
}

/// Why a watch was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchError {
    UnknownSpace,
}

/// A batch of ops that was thrown away because an outside edit conflicted with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroppedBatch {
    pub op_count: usize,
    pub fields: BTreeSet<FieldPath>,
}

/// What clients are told about a space.
#[derive(Debug, Clone, PartialEq)]
pub struct SpaceLayoutStatus {
    pub layout: SpaceLayout,
    pub layout_revision: LayoutRevision,
    pub read_only: bool,
    pub error: Option<String>,
    pub dropped: Option<DroppedBatch>,
}

/// The most ops one `mutate_layout` may carry.
pub const MAX_WIRE_OPS: usize = 32;

/// The file a space's layout lives in, relative to `<space>/.workspace/`.
pub const LAYOUT_FILE: &str = "layout.json";

/// The wire form of a space's layout for its clients: every tab, without unknown keys. It fails
/// only on a ratio the wire can't carry, which a validated layout never holds.
pub fn layout_snapshot(
    space: &SpaceId,
    status: &SpaceLayoutStatus,
) -> Result<wire::LayoutSnapshot, LayoutError> {
    Ok(wire::LayoutSnapshot {
        space: space.0.clone(),
        layout_revision: status.layout_revision.0,
        tabs: status
            .layout
            .tabs
            .iter()
            .map(|tab| {
                Ok(wire::LayoutTab {
                    id: tab.id.as_str().to_string(),
                    name: tab.name.clone(),
                    root: wire_node(&tab.root)?,
                })
            })
            .collect::<Result<_, LayoutError>>()?,
        read_only: status.read_only,
        error: status.error.clone(),
        dropped: status.dropped.as_ref().map(dropped_notice),
    })
}

fn wire_node(node: &SplitNode) -> Result<wire::LayoutNode, LayoutError> {
    Ok(match node {
        SplitNode::Split(split) => wire::LayoutNode::Split {
            dir: match split.dir {
                SplitDir::H => wire::SplitDirection::H,
                SplitDir::V => wire::SplitDirection::V,
            },
            ratio: wire::Ratio::new(split.ratio)
                .ok_or(LayoutError::RatioOutOfRange(split.ratio))?,
            a: Box::new(wire_node(&split.a)?),
            b: Box::new(wire_node(&split.b)?),
        },
        SplitNode::Tile(tile) => wire::LayoutNode::Tile {
            id: tile.id.as_str().to_string(),
            panels: tile
                .panels
                .iter()
                .map(|panel| panel.as_str().to_string())
                .collect(),
            active: tile.active.as_ref().map(|panel| panel.as_str().to_string()),
        },
    })
}

pub fn dropped_notice(dropped: &DroppedBatch) -> wire::DroppedNotice {
    wire::DroppedNotice {
        op_count: u32::try_from(dropped.op_count).unwrap_or(u32::MAX),
        message: format!(
            "{} pending change(s) were dropped because the layout was edited outside Combine",
            dropped.op_count
        ),
    }
}

/// Converts the ops of a `mutate_layout` for [`Layouts::mutate`]. The batch holds 1 to
/// [`MAX_WIRE_OPS`] ops, and every ID must be valid. The error text is for the client.
pub fn ops_from_wire(ops: Vec<wire::LayoutOp>) -> Result<Vec<LayoutOp>, String> {
    if ops.is_empty() || ops.len() > MAX_WIRE_OPS {
        return Err(format!(
            "a mutation carries 1 to {MAX_WIRE_OPS} ops, not {}",
            ops.len()
        ));
    }
    ops.into_iter().map(op_from_wire).collect()
}

fn op_from_wire(op: wire::LayoutOp) -> Result<LayoutOp, String> {
    let tile = |id: String| TileId::new(id).map_err(|e| format!("invalid tile ID: {e}"));
    let panel = |id: String| PanelId::new(id).map_err(|e| format!("invalid panel ID: {e}"));
    let tab = |id: String| LayoutTabId::new(id).map_err(|e| format!("invalid tab ID: {e}"));
    Ok(match op {
        wire::LayoutOp::SetActive { tile: t, panel: p } => LayoutOp::SetActive {
            tile: tile(t)?,
            panel: panel(p)?,
        },
        wire::LayoutOp::SetRatio { leaves, ratio } => LayoutOp::SetRatio {
            leaves: leaves.into_iter().map(tile).collect::<Result<_, _>>()?,
            ratio: ratio.get(),
        },
        wire::LayoutOp::MovePanel {
            panel: p,
            from_tile,
            to_tile,
            index,
        } => LayoutOp::MovePanel {
            panel: panel(p)?,
            from: Some(tile(from_tile)?),
            to_tile: tile(to_tile)?,
            index: usize::try_from(index).unwrap_or(usize::MAX),
        },
        wire::LayoutOp::SplitTile {
            tile: t,
            dir,
            new_tile,
            ratio,
            panel: p,
            new_first,
        } => LayoutOp::SplitTile {
            tile: tile(t)?,
            dir: match dir {
                wire::SplitDirection::H => SplitDir::H,
                wire::SplitDirection::V => SplitDir::V,
            },
            new_tile: tile(new_tile)?,
            ratio: ratio.get(),
            panel: p.map(panel).transpose()?,
            new_first,
        },
        wire::LayoutOp::CloseTile { tile: t } => LayoutOp::CloseTile { tile: tile(t)? },
        wire::LayoutOp::AddPanel { panel: p, tile: t } => LayoutOp::AddPanel {
            panel: panel(p)?,
            tile: t.map(tile).transpose()?,
            activate: true,
        },
        wire::LayoutOp::RemovePanel { panel: p, tile: t } => LayoutOp::RemovePanel {
            panel: panel(p)?,
            tile: Some(tile(t)?),
        },
        wire::LayoutOp::AddTab { new_tab, new_tile } => LayoutOp::AddTab {
            new_tab: tab(new_tab)?,
            new_tile: tile(new_tile)?,
        },
        wire::LayoutOp::RenameTab { tab: id, name } => LayoutOp::RenameTab {
            tab: tab(id)?,
            name,
        },
        wire::LayoutOp::CloseTab { tab: id } => LayoutOp::CloseTab { tab: tab(id)? },
        wire::LayoutOp::MoveTab { tab: id, index } => LayoutOp::MoveTab {
            tab: tab(id)?,
            index: usize::try_from(index).unwrap_or(usize::MAX),
        },
    })
}

fn invalid_file_error(reason: &str) -> String {
    format!(
        "layout.json can't be used: {reason}. Showing the last good layout. Changes made now \
         aren't saved, and are lost if the daemon restarts, until layout.json is fixed."
    )
}

fn read_failed_error(detail: &str) -> String {
    format!(
        "Couldn't read layout.json ({detail}). Showing the last good layout. Changes made now \
         aren't saved, and are lost if the daemon restarts, until layout.json can be read."
    )
}

fn read_only_error(detail: &str) -> String {
    format!("Can't write .workspace/ ({detail}). Changes aren't saved, and are lost if the daemon restarts.")
}

fn write_failed_error(detail: &str) -> String {
    format!("Couldn't save layout.json ({detail}); retrying.")
}

/// What an error is about, which decides what clears it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorSource {
    /// A read found a file that can't be used. A valid read clears it.
    Invalid,
    /// A read failed. A successful read clears it.
    Read,
    /// A write failed. A successful write clears it.
    Write,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SpaceError {
    source: ErrorSource,
    text: String,
}

#[derive(Debug, Clone)]
struct TimedOp {
    op: LayoutOp,
    at: Millis,
    by_client: bool,
    /// What the op reached when last applied, its fields in the coordinates of `disk`.
    reach: OpReach,
}

#[derive(Debug, Clone)]
struct Pending {
    ops: Vec<TimedOp>,
}

impl Pending {
    fn first_at(&self) -> Option<Millis> {
        self.ops.first().map(|timed| timed.at)
    }
}

/// A write that was emitted and not yet acknowledged.
#[derive(Debug, Clone)]
struct Writing {
    layout: SpaceLayout,
    /// How many of the pending ops the write carries.
    op_count: usize,
    /// The batch was dropped while the write was in flight, so every pending op is newer.
    cut_off: bool,
}

#[derive(Debug)]
struct SpaceState {
    loaded: bool,
    pending_reads: usize,
    disk: SpaceLayout,
    current: SpaceLayout,
    origins: Origins,
    pending: Option<Pending>,
    deadline: Option<Millis>,
    writing: Option<Writing>,
    known_hash: Option<ContentHash>,
    revision: LayoutRevision,
    error: Option<SpaceError>,
    read_only: bool,
    dropped: Option<DroppedBatch>,
    /// The file can't be used, so nothing is written over it.
    invalid: bool,
    /// The last read failed, so the file's content is unknown and nothing is written over it
    /// until a read succeeds. While ops are pending, `deadline` is when to read again.
    unread: bool,
    /// Watchers that asked before the first read finished.
    waiting: Vec<(ConnectionId, u64)>,
    /// MCP-created panels of this run whose placement isn't settled yet (both `disk` and
    /// `current` hold it), in creation order.
    placements: Vec<Placement>,
    /// IDs to take out of the tree at the next read that finds a usable layout.
    unplacing: Vec<PanelId>,
    /// The revision the space's first read left: what the layout was before this run saw it.
    baseline: Option<LayoutRevision>,
}

/// Why a space's layout can't be answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutUnread {
    /// Its first read hasn't finished.
    Loading,
    /// The file is invalid or couldn't be read, with the error clients are shown.
    Unusable(String),
}

/// A panel waiting to be put in a tile.
#[derive(Debug, Clone)]
struct Placement {
    panel: PanelId,
    hint: Option<TileId>,
    /// Goes in the hinted tile or nowhere.
    strict: bool,
    /// It was applied once, so a later application never activates it.
    placed: bool,
}

impl SpaceState {
    fn new() -> SpaceState {
        let layout = default_layout();
        SpaceState {
            loaded: false,
            pending_reads: 1,
            origins: identity_origins(&layout),
            disk: layout.clone(),
            current: layout,
            pending: None,
            deadline: None,
            writing: None,
            known_hash: None,
            revision: LayoutRevision(0),
            error: None,
            read_only: false,
            dropped: None,
            invalid: false,
            unread: false,
            waiting: Vec::new(),
            placements: Vec::new(),
            unplacing: Vec::new(),
            baseline: None,
        }
    }

    /// The layout has been read, can be used and its content is known.
    fn usable(&self) -> bool {
        self.loaded && !self.invalid && !self.unread
    }

    /// Both the file as last read or written and the held tree hold `panel`.
    fn settled(&self, panel: &PanelId) -> bool {
        tile_holding(&self.disk, panel).is_some() && self.holds(panel)
    }

    fn holds(&self, panel: &PanelId) -> bool {
        tile_holding(&self.current, panel).is_some()
    }

    /// Applies one daemon op to the held tree and queues it like a client change, but never
    /// clears `dropped`. A failed op changes nothing and returns false.
    fn apply_daemon_op(&mut self, op: LayoutOp, now: Millis) -> bool {
        let Ok(applied) = apply_ops(&self.current, &self.origins, std::slice::from_ref(&op)) else {
            return false;
        };
        self.current = applied.layout;
        self.origins = applied.origins;
        self.queue(vec![op], applied.reach, false, now);
        true
    }

    /// Appends ops that were just applied to the held tree to the pending batch.
    fn queue(&mut self, ops: Vec<LayoutOp>, reach: Vec<OpReach>, by_client: bool, at: Millis) {
        let timed = ops.into_iter().zip(reach).map(|(op, reach)| TimedOp {
            op,
            at,
            by_client,
            reach,
        });
        match &mut self.pending {
            Some(pending) => pending.ops.extend(timed),
            None => {
                self.pending = Some(Pending {
                    ops: timed.collect(),
                });
            }
        }
    }

    /// Removals first, then placements in creation order. Applies nothing unless the layout is
    /// usable, and forgets a strict placement whose tile it doesn't have. Returns whether the
    /// held tree changed.
    fn reconcile(&mut self, now: Millis, timing: LayoutTiming) -> bool {
        if !self.usable() {
            return false;
        }
        let current = &self.current;
        self.placements.retain(|placement| {
            !placement.strict
                || placement
                    .hint
                    .as_ref()
                    .is_some_and(|tile| has_tile(current, tile))
        });
        let mut applied = false;
        for panel in std::mem::take(&mut self.unplacing) {
            if self.holds(&panel) {
                applied |= self.apply_daemon_op(LayoutOp::RemovePanel { panel, tile: None }, now);
            }
        }
        for mut placement in std::mem::take(&mut self.placements) {
            if self.settled(&placement.panel) {
                continue;
            }
            if !self.holds(&placement.panel) {
                let (panel, activate) = (placement.panel.clone(), !placement.placed);
                let op = match &placement.hint {
                    Some(tile) if placement.strict => LayoutOp::PlacePanel {
                        panel,
                        tile: tile.clone(),
                        activate,
                    },
                    hint => LayoutOp::AddPanel {
                        panel,
                        tile: hint.clone(),
                        activate,
                    },
                };
                if self.apply_daemon_op(op, now) {
                    placement.placed = true;
                    applied = true;
                }
            }
            self.placements.push(placement);
        }
        if applied {
            self.arm_deadline(now, timing);
        }
        applied
    }

    fn status(&self) -> SpaceLayoutStatus {
        SpaceLayoutStatus {
            layout: self.current.clone(),
            layout_revision: self.revision,
            read_only: self.read_only,
            error: self.error.as_ref().map(|error| error.text.clone()),
            dropped: self.dropped.clone(),
        }
    }

    /// Nothing may be written: the file is invalid, or its content is unknown.
    fn blocked(&self) -> bool {
        self.invalid || self.unread
    }

    fn arm_deadline(&mut self, now: Millis, timing: LayoutTiming) {
        if self.unread {
            self.arm_reread(now, timing);
            return;
        }
        self.deadline = match (&self.pending, self.invalid, &self.writing) {
            (Some(pending), false, None) => pending.first_at().map(|first| {
                let quiet = now.saturating_add(Millis(timing.debounce_ms));
                let latest = first.saturating_add(Millis(timing.max_wait_ms));
                quiet.min(latest)
            }),
            _ => None,
        };
    }

    fn clear_error(&mut self, sources: &[ErrorSource]) -> bool {
        let matches = self
            .error
            .as_ref()
            .is_some_and(|error| sources.contains(&error.source));
        if matches {
            self.error = None;
        }
        matches
    }

    /// After a failed read, held ops and waiting placements or removals wait for a read that
    /// succeeds: one is due `retry_ms` after the failure, and later changes don't push it back.
    fn arm_reread(&mut self, now: Millis, timing: LayoutTiming) {
        let waiting =
            self.pending.is_some() || !self.placements.is_empty() || !self.unplacing.is_empty();
        self.deadline = match (waiting, self.deadline) {
            (false, _) => None,
            (true, Some(due)) => Some(due),
            (true, None) => Some(now.saturating_add(Millis(timing.retry_ms))),
        };
    }

    fn set_error(&mut self, source: ErrorSource, text: String) -> bool {
        let error = SpaceError { source, text };
        let changed = self.error.as_ref() != Some(&error);
        self.error = Some(error);
        changed
    }

    /// Takes in a read. Returns whether clients must hear about it: every read that isn't
    /// ignored counts, and so does a failed read that changes the error.
    ///
    /// A failed read says nothing about what the file holds, so it blocks writes (`unread`)
    /// until a read succeeds. That read is never ignored, even if the file looks the same: it
    /// clears the read error and runs the conflict rule against any ops held meanwhile.
    fn apply_read(&mut self, read: LayoutRead, now: Millis, timing: LayoutTiming) -> bool {
        let first = !self.loaded;
        self.loaded = true;
        match read {
            LayoutRead::Failed(detail) => {
                self.unread = true;
                self.deadline = None;
                self.arm_reread(now, timing);
                let changed = self.set_error(ErrorSource::Read, read_failed_error(&detail));
                changed && !first
            }
            LayoutRead::Missing => {
                // `invalid` with no hash is an oversized file, so a missing one now is a change.
                if !first && self.known_hash.is_none() && !self.unread && !self.invalid {
                    return false;
                }
                self.known_hash = None;
                self.read_only = false;
                self.reload(Ok(default_layout()), first, now, timing);
                !first
            }
            LayoutRead::Found {
                bytes,
                hash,
                read_only,
            } => {
                if !first && self.known_hash == Some(hash) && !self.unread {
                    return false;
                }
                self.known_hash = Some(hash);
                self.read_only = read_only;
                self.reload(parse_bytes(&bytes), first, now, timing);
                !first
            }
            LayoutRead::TooLarge { size, read_only } => {
                // Unread past the limit, so there is no hash: such a read is never ignored.
                self.known_hash = None;
                self.read_only = read_only;
                let size = usize::try_from(size).unwrap_or(usize::MAX);
                self.reload(Err(LayoutError::TooLarge(size)), first, now, timing);
                !first
            }
        }
    }

    fn reload(
        &mut self,
        parsed: Result<SpaceLayout, LayoutError>,
        first: bool,
        now: Millis,
        timing: LayoutTiming,
    ) {
        self.dropped = None;
        let was_blocked = self.blocked();
        self.unread = false;
        match parsed {
            Err(why) => {
                self.invalid = true;
                self.error = Some(SpaceError {
                    source: ErrorSource::Invalid,
                    text: invalid_file_error(&why.to_string()),
                });
                self.deadline = None;
            }
            Ok(layout) => {
                self.invalid = false;
                self.clear_error(&[ErrorSource::Invalid, ErrorSource::Read]);
                if first {
                    self.origins = identity_origins(&layout);
                    self.disk = layout.clone();
                    self.current = layout;
                } else {
                    self.rebase(layout);
                }
                if was_blocked && self.pending.is_some() && self.writing.is_none() {
                    self.deadline = Some(now.saturating_add(Millis(timing.debounce_ms)));
                }
            }
        }
    }

    /// Moves the pending ops onto an outside edit. When they don't all survive it, the ones
    /// that share no layout tab with a conflicting op are kept, and the rest are dropped. A
    /// strict placement whose tile is gone is forgotten, not counted as dropped. A client's add into a tile that is gone
    /// stays in that tile's layout tab, and clashes when the tab is gone too.
    fn rebase(&mut self, new: SpaceLayout) {
        let Some(mut pending) = self.pending.take() else {
            self.origins = identity_origins(&new);
            self.disk = new.clone();
            self.current = new;
            return;
        };
        let mut changed = diff_fields(&self.disk, &new);
        changed.extend(retarget_adds(&self.disk, &new, &mut pending.ops));
        let overlap: BTreeSet<FieldPath> = pending
            .ops
            .iter()
            .flat_map(|timed| &timed.reach.touched)
            .filter(|field| changed.contains(field))
            .cloned()
            .collect();
        let total = pending.ops.len();
        let mut keep = vec![true; total];
        let mut replayed = None;
        if overlap.is_empty() {
            replayed = replay(&new, &pending.ops, &keep);
        }
        if replayed.is_none() {
            keep = surviving(&new, &changed, &pending.ops);
            replayed = replay(&new, &pending.ops, &keep);
        }
        if replayed.is_none() {
            keep = vec![false; total];
        }
        let lost = pending
            .ops
            .iter()
            .zip(&keep)
            .filter(|(timed, kept)| !**kept && !misses_its_tile(&timed.op, &new))
            .count();
        if let Some(applied) = &mut replayed {
            forget_missed_placements(&pending.ops, &mut keep, &mut applied.reach);
        }
        let survivors = keep.iter().filter(|kept| **kept).count();
        if let Some(writing) = &mut self.writing {
            writing.op_count = keep
                .iter()
                .take(writing.op_count)
                .filter(|kept| **kept)
                .count();
            writing.cut_off |= survivors == 0;
        }
        if lost > 0 {
            self.dropped = Some(DroppedBatch {
                op_count: lost,
                fields: if overlap.is_empty() { changed } else { overlap },
            });
        }
        match replayed {
            Some(applied) if survivors > 0 => {
                let ops = pending
                    .ops
                    .into_iter()
                    .zip(keep)
                    .filter_map(|(timed, kept)| kept.then_some(timed))
                    .zip(applied.reach)
                    .map(|(timed, reach)| TimedOp { reach, ..timed })
                    .collect();
                self.disk = new;
                self.current = applied.layout;
                self.origins = applied.origins;
                self.pending = Some(Pending { ops });
            }
            _ => {
                self.origins = identity_origins(&new);
                self.disk = new.clone();
                self.current = new;
                self.deadline = None;
            }
        }
    }

    /// Takes in a write outcome. Returns whether clients must hear about it.
    fn apply_written(&mut self, written: LayoutWritten, now: Millis, timing: LayoutTiming) -> bool {
        let writing = self.writing.take();
        match written {
            LayoutWritten::Ok { hash, read_only } => {
                self.known_hash = Some(hash);
                let mut changed = self.read_only != read_only;
                self.read_only = read_only;
                changed |= self.clear_error(&[ErrorSource::Write]);
                if let Some(writing) = writing {
                    changed |= self.finish_write(writing, now, timing);
                }
                let retired: Vec<PanelId> = self
                    .placements
                    .iter()
                    .filter(|placement| self.settled(&placement.panel))
                    .map(|placement| placement.panel.clone())
                    .collect();
                self.placements
                    .retain(|placement| !retired.contains(&placement.panel));
                changed
            }
            LayoutWritten::ReadOnly(detail) => {
                let mut changed = !self.read_only;
                self.read_only = true;
                changed |= self.set_write_error(read_only_error(&detail));
                self.retry_later(now, timing);
                changed
            }
            LayoutWritten::Failed(detail) => {
                let changed = self.set_write_error(write_failed_error(&detail));
                self.retry_later(now, timing);
                changed
            }
        }
    }

    /// A write error, unless a failed read's error is up: that one says why nothing is written.
    fn set_write_error(&mut self, text: String) -> bool {
        if self.unread {
            return false;
        }
        self.set_error(ErrorSource::Write, text)
    }

    fn retry_later(&mut self, now: Millis, timing: LayoutTiming) {
        if self.unread {
            self.arm_reread(now, timing);
            return;
        }
        self.deadline = (self.pending.is_some() && !self.invalid)
            .then(|| now.saturating_add(Millis(timing.retry_ms)));
    }

    /// The file now holds what was written. Ops added since stay pending on top of it.
    /// Returns whether the layout clients see changed.
    fn finish_write(&mut self, writing: Writing, now: Millis, timing: LayoutTiming) -> bool {
        let before = self.current.clone();
        let mut ops = self
            .pending
            .take()
            .map(|pending| pending.ops)
            .unwrap_or_default();
        let skip = if writing.cut_off {
            0
        } else {
            writing.op_count.min(ops.len())
        };
        let remaining = ops.split_off(skip);
        self.disk = writing.layout;
        self.origins = identity_origins(&self.disk);
        self.current = self.disk.clone();
        self.deadline = None;
        if remaining.is_empty() {
            return self.current != before;
        }
        let plain: Vec<LayoutOp> = remaining.iter().map(|timed| timed.op.clone()).collect();
        match apply_ops(&self.disk, &self.origins, &plain) {
            Ok(applied) => {
                self.current = applied.layout;
                self.origins = applied.origins;
                let ops = remaining
                    .into_iter()
                    .zip(applied.reach)
                    .map(|(timed, reach)| TimedOp { reach, ..timed })
                    .collect();
                self.pending = Some(Pending { ops });
                self.arm_deadline(now, timing);
            }
            Err(_) => {
                self.dropped = Some(DroppedBatch {
                    op_count: remaining.len(),
                    fields: BTreeSet::new(),
                });
            }
        }
        self.current != before
    }
}

/// The ops `keep` marks, replayed in their original order on `new`.
fn replay(new: &SpaceLayout, ops: &[TimedOp], keep: &[bool]) -> Option<AppliedOps> {
    let kept: Vec<LayoutOp> = ops
        .iter()
        .zip(keep)
        .filter(|(_, kept)| **kept)
        .map(|(timed, _)| timed.op.clone())
        .collect();
    apply_ops(new, &identity_origins(new), &kept).ok()
}

/// Points each client add into a tile that `new` no longer has at the first tile of the same
/// layout tab. Returns the fields of the adds whose tab is gone too.
fn retarget_adds(
    disk: &SpaceLayout,
    new: &SpaceLayout,
    ops: &mut [TimedOp],
) -> BTreeSet<FieldPath> {
    let mut lost = BTreeSet::new();
    for timed in ops.iter_mut().filter(|timed| timed.by_client) {
        let LayoutOp::AddPanel {
            tile: Some(tile), ..
        } = &mut timed.op
        else {
            continue;
        };
        if has_tile(new, tile) {
            continue;
        }
        let Some(held) = disk
            .tabs
            .iter()
            .find(|tab| find_tile(&tab.root, tile).is_some())
        else {
            continue;
        };
        match new.tabs.iter().find(|tab| tab.id == held.id) {
            Some(tab) => *tile = first_tile(&tab.root).id.clone(),
            None => {
                lost.insert(FieldPath::TilePanels(tile.clone()));
            }
        }
    }
    lost
}

/// Unmarks the strict placements that found no tile when replayed, and removes their reach:
/// they touched nothing. `reach` has one entry for each op `keep` marks.
fn forget_missed_placements(ops: &[TimedOp], keep: &mut [bool], reach: &mut Vec<OpReach>) {
    let mut replayed = std::mem::take(reach).into_iter();
    for (timed, kept) in ops.iter().zip(keep) {
        if !*kept {
            continue;
        }
        let Some(reached) = replayed.next() else {
            break;
        };
        *kept = !matches!(timed.op, LayoutOp::PlacePanel { .. }) || !reached.touched.is_empty();
        if *kept {
            reach.push(reached);
        }
    }
}

/// Whether `op` is a strict placement into a tile `layout` doesn't have.
fn misses_its_tile(op: &LayoutOp, layout: &SpaceLayout) -> bool {
    matches!(op, LayoutOp::PlacePanel { tile, .. } if !has_tile(layout, tile))
}

/// Which ops survive an outside edit, group by group: a group is dropped when one of its ops
/// touches a changed field, or when its ops don't apply on top of the groups kept before it.
fn surviving(new: &SpaceLayout, changed: &BTreeSet<FieldPath>, ops: &[TimedOp]) -> Vec<bool> {
    let mut keep = vec![false; ops.len()];
    let mut layout = new.clone();
    let mut origins = identity_origins(new);
    for group in tab_groups(ops) {
        if group
            .iter()
            .any(|&index| !ops[index].reach.touched.is_disjoint(changed))
        {
            continue;
        }
        let plain: Vec<LayoutOp> = group.iter().map(|&index| ops[index].op.clone()).collect();
        let Ok(applied) = apply_ops(&layout, &origins, &plain) else {
            continue;
        };
        layout = applied.layout;
        origins = applied.origins;
        group.into_iter().for_each(|index| keep[index] = true);
    }
    keep
}

/// The positions of the ops, grouped so that ops naming the same layout tab, directly or
/// through another op, are together. Each group is in order, and so are their first ops.
fn tab_groups(ops: &[TimedOp]) -> Vec<Vec<usize>> {
    let mut groups: Vec<(BTreeSet<&LayoutTabId>, Vec<usize>)> = Vec::new();
    for (index, timed) in ops.iter().enumerate() {
        let mut tabs: BTreeSet<&LayoutTabId> = timed.reach.tabs.iter().collect();
        let mut members = vec![index];
        groups.retain_mut(|(named, held)| {
            let apart = named.is_disjoint(&tabs);
            if !apart {
                tabs.append(named);
                members.append(held);
            }
            apart
        });
        members.sort_unstable();
        groups.push((tabs, members));
    }
    let mut groups: Vec<Vec<usize>> = groups.into_iter().map(|(_, members)| members).collect();
    groups.sort_unstable();
    groups
}

fn parse_bytes(bytes: &[u8]) -> Result<SpaceLayout, LayoutError> {
    if bytes.len() > LAYOUT_MAX_BYTES {
        return Err(LayoutError::TooLarge(bytes.len()));
    }
    let value =
        serde_json::from_slice(bytes).map_err(|why| LayoutError::Malformed(why.to_string()))?;
    let layout = parse_layout(&value)?;
    validate_layout(&layout)?;
    Ok(layout)
}

/// Every space's layout state, the clients watching them and the work they cause.
#[derive(Debug)]
pub struct Layouts {
    timing: LayoutTiming,
    spaces: BTreeMap<SpaceId, SpaceState>,
    watching: BTreeMap<ConnectionId, SpaceId>,
    effects: Vec<LayoutEffect>,
    changed: BTreeSet<SpaceId>,
    replies: Vec<LayoutReply>,
}

impl Layouts {
    pub fn new(timing: LayoutTiming) -> Layouts {
        Layouts {
            timing,
            spaces: BTreeMap::new(),
            watching: BTreeMap::new(),
            effects: Vec::new(),
            changed: BTreeSet::new(),
            replies: Vec::new(),
        }
    }

    /// Subscribes `conn` to `space`, replacing and flushing its previous watch. `known` says
    /// whether the space is one the daemon lists. The reply is queued now if the space has been
    /// read, and when the first read lands otherwise.
    pub fn watch(
        &mut self,
        conn: ConnectionId,
        space: SpaceId,
        request: u64,
        known: bool,
        now: Millis,
    ) -> Result<(), WatchError> {
        if !known {
            return Err(WatchError::UnknownSpace);
        }
        if self
            .watching
            .get(&conn)
            .is_some_and(|watched| *watched != space)
        {
            self.unwatch(conn, now);
        }
        self.watching.insert(conn, space.clone());
        match self.spaces.get_mut(&space) {
            Some(state) if state.loaded => {
                self.replies.push(LayoutReply {
                    conn,
                    request,
                    space: space.clone(),
                });
                if state.reconcile(now, self.timing) {
                    self.publish(&space);
                }
            }
            Some(state) => state.waiting.push((conn, request)),
            None => {
                let mut state = SpaceState::new();
                state.waiting.push((conn, request));
                self.spaces.insert(space.clone(), state);
                self.effects.push(LayoutEffect::Watch {
                    space: space.clone(),
                });
                self.effects.push(LayoutEffect::Read { space });
            }
        }
        Ok(())
    }

    /// Places an MCP-created or reopened panel of this run. `space` is one the panel store holds, so there
    /// is no `known` check. Holds the space's layout if it isn't held. A panel already waiting
    /// isn't added twice. On a usable layout the panel is in the held tree when this returns;
    /// before the first read, and while the layout is invalid or unreadable, the placement waits
    /// and nothing is written over the file. An entry for the same ID in `unplacing` stays: the
    /// next reconcile removes the old tab first and then places this panel, appended and active.
    pub fn place(&mut self, space: &SpaceId, panel: PanelId, hint: Option<TileId>, now: Millis) {
        self.await_placement(space, panel, hint, false, now);
    }

    /// [`Layouts::place`] in `tile` or nowhere: the placement is forgotten if the layout has no
    /// such tile when it would be applied.
    pub fn place_in(&mut self, space: &SpaceId, panel: PanelId, tile: TileId, now: Millis) {
        self.await_placement(space, panel, Some(tile), true, now);
    }

    fn await_placement(
        &mut self,
        space: &SpaceId,
        panel: PanelId,
        hint: Option<TileId>,
        strict: bool,
        now: Millis,
    ) {
        let timing = self.timing;
        let state = self.hold(space);
        if !state
            .placements
            .iter()
            .any(|waiting| waiting.panel == panel)
        {
            state.placements.push(Placement {
                panel,
                hint,
                strict,
                placed: false,
            });
        }
        let applied = state.reconcile(now, timing);
        if state.loaded && state.unread {
            state.arm_reread(now, timing);
        }
        if applied {
            self.publish(space);
        }
    }

    /// Holds `space`'s layout as [`Layouts::place`] does, and answers it if it can be used. A
    /// file whose last read failed is read again after the retry interval.
    pub fn open(&mut self, space: &SpaceId, now: Millis) -> Result<&SpaceLayout, LayoutUnread> {
        let timing = self.timing;
        let state = self.hold(space);
        if !state.loaded {
            return Err(LayoutUnread::Loading);
        }
        if state.unread && state.pending_reads == 0 && state.deadline.is_none() {
            state.deadline = Some(now.saturating_add(Millis(timing.retry_ms)));
        }
        if state.blocked() {
            let why = state.error.as_ref().map(|error| error.text.clone());
            return Err(LayoutUnread::Unusable(why.unwrap_or_default()));
        }
        Ok(&state.current)
    }

    /// Takes `panel` out of the tree and forgets its waiting placement. On a usable layout the
    /// removal applies at once when a tile holds the panel, and otherwise only the placement is
    /// forgotten. Before the first read, and while the layout is blocked, the ID waits in
    /// `unplacing`; a blocked layout's held tree also loses the panel now, though nothing is
    /// written until the layout can be used.
    pub fn unplace(&mut self, space: &SpaceId, panel: &PanelId, now: Millis) {
        let timing = self.timing;
        let state = self.hold(space);
        state
            .placements
            .retain(|placement| placement.panel != *panel);
        let mut applied = false;
        if state.usable() {
            if state.holds(panel) {
                applied = state.apply_daemon_op(
                    LayoutOp::RemovePanel {
                        panel: panel.clone(),
                        tile: None,
                    },
                    now,
                );
                state.arm_deadline(now, timing);
            }
        } else {
            if !state.unplacing.contains(panel) {
                state.unplacing.push(panel.clone());
            }
            if state.loaded && state.holds(panel) {
                applied = state.apply_daemon_op(
                    LayoutOp::RemovePanel {
                        panel: panel.clone(),
                        tile: None,
                    },
                    now,
                );
            }
            if state.loaded && state.unread {
                state.arm_reread(now, timing);
            }
        }
        if applied {
            self.publish(space);
        }
    }

    /// Effects, replies or pushes are waiting to be taken.
    pub fn has_work(&self) -> bool {
        !self.effects.is_empty() || !self.replies.is_empty() || !self.changed.is_empty()
    }

    /// Holds `space`'s layout if it isn't held: queues the watch and the first read, with no
    /// watcher and no waiting reply.
    fn hold(&mut self, space: &SpaceId) -> &mut SpaceState {
        match self.spaces.entry(space.clone()) {
            Entry::Occupied(held) => held.into_mut(),
            Entry::Vacant(vacant) => {
                self.effects.push(LayoutEffect::Watch {
                    space: space.clone(),
                });
                self.effects.push(LayoutEffect::Read {
                    space: space.clone(),
                });
                vacant.insert(SpaceState::new())
            }
        }
    }

    /// How many answers to `conn`'s watches wait for its space's first read.
    pub fn waiting_for(&self, conn: ConnectionId) -> usize {
        self.watching
            .get(&conn)
            .and_then(|space| self.spaces.get(space))
            .map_or(0, |state| {
                state
                    .waiting
                    .iter()
                    .filter(|(waiting, _)| *waiting == conn)
                    .count()
            })
    }

    /// Ends `conn`'s watch, also on disconnect, and writes the space's pending ops now.
    pub fn unwatch(&mut self, conn: ConnectionId, now: Millis) {
        let Some(space) = self.watching.remove(&conn) else {
            return;
        };
        if let Some(state) = self.spaces.get_mut(&space) {
            state.waiting.retain(|(waiting, _)| *waiting != conn);
        }
        self.flush(&space, now);
    }

    /// A change event arrived for `space`: read it again.
    pub fn apply_change(&mut self, space: &SpaceId) {
        if let Some(state) = self.spaces.get_mut(space) {
            state.pending_reads += 1;
            self.effects.push(LayoutEffect::Read {
                space: space.clone(),
            });
        }
    }

    pub fn apply_read(&mut self, space: &SpaceId, read: LayoutRead, now: Millis) {
        if let Some(state) = self.spaces.get_mut(space) {
            state.pending_reads = state.pending_reads.saturating_sub(1);
        }
        self.accept_read(space, read, now);
    }

    fn accept_read(&mut self, space: &SpaceId, read: LayoutRead, now: Millis) {
        let Some(state) = self.spaces.get_mut(space) else {
            return;
        };
        let first = !state.loaded;
        let publish = state.apply_read(read, now, self.timing);
        let reconciled = state.reconcile(now, self.timing);
        if first {
            for (conn, request) in std::mem::take(&mut state.waiting) {
                self.replies.push(LayoutReply {
                    conn,
                    request,
                    space: space.clone(),
                });
            }
        }
        if publish || reconciled {
            self.publish(space);
        }
        if let Some(state) = self.spaces.get_mut(space) {
            state.baseline.get_or_insert(state.revision);
        }
    }

    /// The hash of the layout file as the daemon last read or wrote it, `None` when the file was
    /// missing or too large to hash, or `space` is unknown.
    pub fn known_hash(&self, space: &SpaceId) -> Option<ContentHash> {
        self.spaces.get(space).and_then(|state| state.known_hash)
    }

    /// A write was not made because the file is not what the daemon last saw. The write is no
    /// longer in flight, the held ops get a new deadline, and `read` (what the server found
    /// instead) runs through the usual conflict rule, which moves the ops onto the outside edit
    /// or drops them.
    pub fn apply_write_conflict(&mut self, space: &SpaceId, read: LayoutRead, now: Millis) {
        let timing = self.timing;
        let Some(state) = self.spaces.get_mut(space) else {
            return;
        };
        state.writing = None;
        if state.pending.is_some() {
            state.arm_deadline(now, timing);
        }
        self.accept_read(space, read, now);
    }

    /// Applies `ops` for `conn`, which must be watching `space` at revision `base`.
    pub fn mutate(
        &mut self,
        conn: ConnectionId,
        space: &SpaceId,
        request: u64,
        base: LayoutRevision,
        ops: Vec<LayoutOp>,
        now: Millis,
    ) -> Result<(), MutateError> {
        if self.watching.get(&conn) != Some(space) {
            return Err(if self.spaces.contains_key(space) {
                MutateError::NotWatched
            } else {
                MutateError::UnknownSpace
            });
        }
        let state = self
            .spaces
            .get_mut(space)
            .ok_or(MutateError::UnknownSpace)?;
        if !state.loaded || state.revision != base {
            return Err(MutateError::Stale);
        }
        if ops.is_empty() {
            return Err(MutateError::Invalid(
                "a change needs at least one op".to_string(),
            ));
        }
        let applied = apply_ops(&state.current, &state.origins, &ops)
            .map_err(|why| MutateError::Invalid(why.to_string()))?;
        let held_before: Vec<PanelId> = state
            .placements
            .iter()
            .filter(|placement| state.holds(&placement.panel))
            .map(|placement| placement.panel.clone())
            .collect();
        state.current = applied.layout;
        state.origins = applied.origins;
        state.queue(ops, applied.reach, true, now);
        state.dropped = None;
        let ended: Vec<PanelId> = held_before
            .into_iter()
            .filter(|panel| !state.holds(panel))
            .collect();
        state
            .placements
            .retain(|placement| !ended.contains(&placement.panel));
        state.arm_deadline(now, self.timing);
        self.replies.push(LayoutReply {
            conn,
            request,
            space: space.clone(),
        });
        self.publish(space);
        Ok(())
    }

    /// Writes every space whose deadline is at or before `now`. A space whose last read failed
    /// is read again instead.
    pub fn tick(&mut self, now: Millis) {
        let due: Vec<SpaceId> = self
            .spaces
            .iter()
            .filter(|(_, state)| state.deadline.is_some_and(|deadline| deadline <= now))
            .map(|(space, _)| space.clone())
            .collect();
        for space in due {
            let reread = self.spaces.get_mut(&space).is_some_and(|state| {
                if state.unread {
                    state.deadline = None;
                    state.pending_reads += 1;
                }
                state.unread
            });
            if reread {
                self.effects.push(LayoutEffect::Read { space });
            } else {
                self.flush(&space, now);
            }
        }
    }

    /// Writes `space`'s pending ops now. Nothing happens while the file is invalid, while its
    /// last read failed (its content is unknown), while a write is in flight, or when nothing is
    /// pending. Held ops stay pending in every case. The write effect's bytes are the batch at
    /// flush time; the server writes what [`Layouts::start_write`] returns when the write starts.
    pub fn flush(&mut self, space: &SpaceId, now: Millis) {
        let Some(state) = self.spaces.get_mut(space) else {
            return;
        };
        if state.unread {
            return;
        }
        state.deadline = None;
        if state.invalid || state.writing.is_some() {
            return;
        }
        let Some(pending) = &state.pending else {
            return;
        };
        let op_count = pending.ops.len();
        match encode_layout(&state.current) {
            Ok(bytes) => {
                state.writing = Some(Writing {
                    layout: state.current.clone(),
                    op_count,
                    cut_off: false,
                });
                self.effects.push(LayoutEffect::Write {
                    space: space.clone(),
                    bytes,
                    op_count,
                });
            }
            Err(why) => {
                self.apply_write(space, LayoutWritten::Failed(why.to_string()), now);
            }
        }
    }

    /// Takes the bytes for the write of `space` that is about to start, after every earlier
    /// outcome has been applied. Returns `None`, and writes nothing, when no write is in flight
    /// for `space` or when the batch is gone or must not be written any more (the file is
    /// invalid, its last read failed, or a read dropped the batch).
    pub fn start_write(&mut self, space: &SpaceId, now: Millis) -> Option<WriteStart> {
        let timing = self.timing;
        let state = self.spaces.get_mut(space)?;
        state.writing.as_ref()?;
        let op_count = match &state.pending {
            Some(pending) if !state.blocked() => pending.ops.len(),
            _ => {
                state.writing = None;
                state.arm_deadline(now, timing);
                return None;
            }
        };
        match encode_layout(&state.current) {
            Ok(bytes) => {
                state.writing = Some(Writing {
                    layout: state.current.clone(),
                    op_count,
                    cut_off: false,
                });
                Some(WriteStart {
                    bytes,
                    known_hash: state.known_hash,
                })
            }
            Err(why) => {
                self.apply_write(space, LayoutWritten::Failed(why.to_string()), now);
                None
            }
        }
    }

    pub fn flush_all(&mut self, now: Millis) {
        let spaces: Vec<SpaceId> = self.spaces.keys().cloned().collect();
        for space in spaces {
            self.flush(&space, now);
        }
    }

    pub fn apply_write(&mut self, space: &SpaceId, written: LayoutWritten, now: Millis) {
        let Some(state) = self.spaces.get_mut(space) else {
            return;
        };
        let changed = state.apply_written(written, now, self.timing);
        let reconciled = state.reconcile(now, self.timing);
        if changed || reconciled {
            self.publish(space);
        }
    }

    fn publish(&mut self, space: &SpaceId) {
        if let Some(state) = self.spaces.get_mut(space) {
            state.revision = LayoutRevision(state.revision.0 + 1);
            self.changed.insert(space.clone());
        }
    }

    pub fn take_effects(&mut self) -> Vec<LayoutEffect> {
        std::mem::take(&mut self.effects)
    }

    /// The earliest moment [`Layouts::tick`] has work, if any.
    pub fn next_deadline(&self) -> Option<Millis> {
        self.spaces
            .values()
            .filter_map(|state| state.deadline)
            .min()
    }

    /// The spaces whose revision went up since the last call, for pushing to their watchers.
    pub fn take_changed(&mut self) -> Vec<SpaceId> {
        std::mem::take(&mut self.changed).into_iter().collect()
    }

    pub fn take_replies(&mut self) -> Vec<LayoutReply> {
        std::mem::take(&mut self.replies)
    }

    /// The connections watching `space`.
    pub fn subscribers(&self, space: &SpaceId) -> Vec<ConnectionId> {
        self.watching
            .iter()
            .filter(|(_, watched)| *watched == space)
            .map(|(conn, _)| *conn)
            .collect()
    }

    /// The spaces some connection watches.
    pub fn watched_spaces(&self) -> impl Iterator<Item = &SpaceId> + '_ {
        self.watching.values()
    }

    /// The space `conn` is watching.
    pub fn watched(&self, conn: ConnectionId) -> Option<&SpaceId> {
        self.watching.get(&conn)
    }

    /// The panel is in a tile of the space's layout as it is held now.
    pub fn is_placed(&self, space: &SpaceId, panel: &PanelId) -> bool {
        self.spaces
            .get(space)
            .is_some_and(|state| state.loaded && state.holds(panel))
    }

    /// The space's layout revision, once it is above what its first read left: `None` until
    /// that read has run, and while the revision is still the one it left.
    pub fn event_revision(&self, space: &SpaceId) -> Option<LayoutRevision> {
        let state = self.spaces.get(space)?;
        state
            .baseline
            .filter(|baseline| state.revision > *baseline)
            .map(|_| state.revision)
    }

    /// The space's layout and state, once it has been read.
    pub fn status(&self, space: &SpaceId) -> Option<SpaceLayoutStatus> {
        self.spaces
            .get(space)
            .filter(|state| state.loaded)
            .map(SpaceState::status)
    }

    /// A read of the space's file is all that keeps [`Layouts::authoritative`] from its tree.
    pub fn rereading(&self, space: &SpaceId) -> bool {
        self.spaces
            .get(space)
            .is_some_and(|state| state.usable() && state.pending_reads > 0)
    }

    /// The current tree only when it is backed by a usable read. A write error alone
    /// doesn't invalidate a known tree.
    pub fn authoritative(&self, space: &SpaceId) -> Option<&SpaceLayout> {
        let state = self
            .spaces
            .get(space)
            .filter(|state| state.usable() && state.pending_reads == 0)?;
        Some(&state.current)
    }
}
