//! Reports changes to each watched space's `.workspace/layout.json`, its panel files, its
//! `settings.json` and its `plugins.lock.json`.
//!
//! The watcher covers `<space>/.workspace/` recursively, so it sees the file being written,
//! renamed over or removed, and panel folders and files below it. [`classify`] turns a raw
//! notify event into the changes the daemon cares about; everything else, including the writer's
//! own temp files, is dropped. The scratch area is the daemon's own and is not watched.
//!
//! The project folder itself is not watched. FSEvents reports everything below a watched folder,
//! however notify was asked to watch it, so watching a home folder or a folder of repositories
//! would hand the daemon every change in it (#265). The check every second ([`poll`]) sees
//! `.workspace/` created, removed or replaced, and has the watch follow it.
//!
//! Whether a `.workspace/` is watched never rests on one event alone. Under load FSEvents can
//! report a replaced folder as only a creation, without its removal, and can drop or hold back
//! events, so an event naming the folder, a rescan and a watcher error each make the re-arm
//! thread compare the watch with the disk, and so do both checks. The watch remembers
//! which folder (device and inode) it armed, so a replaced `.workspace/` is armed again, and
//! asks notify whether it still watches the folder, since a new one can take the inode number
//! of one that was removed.
//!
//! Nor does a change to a file rest on its event. On a busy host `fseventsd` delivers events
//! minutes late (#320, #329), so the re-arm thread also checks every second what each space's
//! `.workspace/` holds ([`poll`]): it stats, without reading, `.workspace/` itself, the three
//! files at its top, `panels/`, each panel folder and its panel files, and reports what changed
//! since the check before. It never looks through a symlink, as the file store doesn't. It
//! checks the panel folders the daemon serves, which the daemon tells the file store, and every
//! panel folder among the entries the daemon's own listing reads. It
//! checks the files of web pages too, up to [`PAGE_ENTRIES_MAX`] entries a space, in the panels'
//! order; past that a page's change is known from its event alone. A space costs at most 1,785
//! stats a check besides those, and a listing of `panels/` only when `panels/` itself changed or the last
//! listing failed.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use notify::event::{AccessKind, AccessMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc::UnboundedSender;

use super::file_store::read_listing;
use super::file_watch::{Stamp, CHECK};
use super::page_files::page_digest;
use crate::core::{valid_panel_folder, MAX_PANELS, PANELS_ENTRIES, PANEL_LIST_MAX};
use crate::model::SpaceId;
use crate::ports::{EntryKind, FileChange, StoreError, PAGE_DIR};

const LAYOUT_FILE: &str = "layout.json";
const WORKSPACE: &str = ".workspace";
const PANELS_DIR: &str = "panels";
const SETTINGS_FILE: &str = "settings.json";
const LOCKFILE: &str = "plugins.lock.json";
/// The most entries of web pages one check of a space looks at.
const PAGE_ENTRIES_MAX: usize = 2_500;
const PANEL_FILES: [&str; 3] = ["panel.json", "diagram.mmd", "content.md"];

/// How often every watch is compared with the disk: a `.workspace/` that failed to arm is tried
/// again, one that exists but isn't watched or was replaced since it was armed is armed, and one
/// that is watched but gone is no longer watched. [`poll`] settles a `.workspace/` it finds
/// changed sooner.
const ARM_RETRY: Duration = Duration::from_secs(30);

struct WatchedSpace {
    space: SpaceId,
    /// Every spelling of the space's `.workspace/` that an event may carry: the one the space
    /// names, and the canonical one, which is what the platform reports on a symlinked prefix.
    workspaces: Vec<PathBuf>,
    /// The folder (device and inode) that was armed, while `.workspace/` itself is watched.
    armed: Option<FolderId>,
    /// Why the last attempt to watch an existing `.workspace/` failed, until one succeeds.
    arm_error: Option<String>,
}

/// A folder's device and inode, which tell a replaced `.workspace/` from the one that was armed.
type FolderId = (u64, u64);

/// The identity of the folder at `path`, following a symlink as the watch does. None when
/// nothing is there.
fn folder_id(path: &Path) -> Option<FolderId> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path)
        .ok()
        .map(|metadata| (metadata.dev(), metadata.ino()))
}

impl WatchedSpace {
    fn workspace(&self) -> PathBuf {
        Path::new(&self.space.0).join(WORKSPACE)
    }

    fn names_workspace(&self, path: &Path) -> bool {
        self.workspaces.iter().any(|workspace| workspace == path)
    }
}

/// Every spelling of `space`'s `.workspace/` an event may carry: the one the space names, and
/// the canonical one. Reads the filesystem.
fn workspace_spellings(space: &SpaceId) -> Vec<PathBuf> {
    let folder = Path::new(&space.0);
    let mut workspaces = vec![folder.join(WORKSPACE)];
    if let Ok(canonical) = std::fs::canonicalize(folder) {
        let workspace = canonical.join(WORKSPACE);
        if !workspaces.contains(&workspace) {
            workspaces.push(workspace);
        }
    }
    workspaces
}

/// The spaces being watched.
#[derive(Default)]
pub struct WatchRoots {
    spaces: Vec<WatchedSpace>,
    /// What [`SpaceWatcher::watch`] found on disk when it added each space, until [`poll`] takes
    /// it.
    baselines: BTreeMap<SpaceId, Seen>,
}

impl WatchRoots {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a space. False when it was already there.
    pub fn add(&mut self, space: &SpaceId) -> bool {
        self.add_spelled(space, workspace_spellings(space), None)
    }

    /// [`WatchRoots::add`] with the `.workspace/` spellings, and what is on disk when the poll
    /// checks it, already found, so a caller that holds the roots' lock does no filesystem work
    /// under it.
    fn add_spelled(
        &mut self,
        space: &SpaceId,
        workspaces: Vec<PathBuf>,
        baseline: Option<Seen>,
    ) -> bool {
        if self.spaces.iter().any(|watched| &watched.space == space) {
            return false;
        }
        self.spaces.push(WatchedSpace {
            space: space.clone(),
            workspaces,
            armed: None,
            arm_error: None,
        });
        if let Some(baseline) = baseline {
            self.baselines.insert(space.clone(), baseline);
        }
        true
    }

    /// Removes a space. False when it wasn't there.
    fn remove(&mut self, space: &SpaceId) -> bool {
        let before = self.spaces.len();
        self.spaces.retain(|watched| &watched.space != space);
        self.baselines.remove(space);
        self.spaces.len() < before
    }
}

/// The changes in `event`, for the paths under a watched space's `.workspace/`:
/// - `layout.json` reports `layout.json`;
/// - `panels` and `panels/<id>` (a panel folder created, removed, renamed or replaced) report
///   `panels`;
/// - `panels/<id>/<file>` for `panel.json`, `diagram.mmd` and `content.md` reports
///   `panels/<id>/<file>`;
/// - `panels/<id>/page` and anything in it, the files of a web page, report `panels/<id>/page`;
/// - `settings.json` and `plugins.lock.json` report themselves.
///
/// A path with any segment starting with `.` (a temp file, `.DS_Store`, a folder renamed away)
/// is never reported, and neither is anything else. Every event kind counts (a rename onto the
/// file and a removal included) except the ones that only observe a read, which the daemon's own
/// reads would otherwise feed back. An event that asks for a rescan (events were lost) gives
/// `layout.json`, `panels`, `settings.json` and `plugins.lock.json` for every watched space, since
/// a re-read that finds the same bytes is ignored.
pub fn classify(event: &Event, roots: &WatchRoots) -> Vec<FileChange> {
    if event.need_rescan() {
        return all_changes(roots);
    }
    if matches!(
        event.kind,
        EventKind::Access(
            AccessKind::Open(_) | AccessKind::Read | AccessKind::Close(AccessMode::Read)
        )
    ) {
        return Vec::new();
    }
    let mut changes = Vec::new();
    for path in &event.paths {
        for watched in &roots.spaces {
            let Some(relative) = watched
                .workspaces
                .iter()
                .find_map(|workspace| path.strip_prefix(workspace).ok())
            else {
                continue;
            };
            let Some(change) = panel_or_layout_change(&watched.space, relative) else {
                continue;
            };
            if !changes.contains(&change) {
                changes.push(change);
            }
        }
    }
    changes
}

/// The change for `relative`, a path below a space's `.workspace/`, if it is one to report.
fn panel_or_layout_change(space: &SpaceId, relative: &Path) -> Option<FileChange> {
    let mut segments = Vec::new();
    for component in relative.components() {
        let Component::Normal(segment) = component else {
            return None;
        };
        let segment = segment.to_str()?;
        if segment.starts_with('.') {
            return None;
        }
        segments.push(segment);
    }
    match segments[..] {
        [LAYOUT_FILE] => Some(layout_change(space)),
        [SETTINGS_FILE] => Some(settings_change(space)),
        [LOCKFILE] => Some(lockfile_change(space)),
        [PANELS_DIR] | [PANELS_DIR, _] => Some(panels_change(space)),
        [PANELS_DIR, id, file] if PANEL_FILES.contains(&file) => Some(FileChange {
            space: space.clone(),
            path: format!("{PANELS_DIR}/{id}/{file}"),
        }),
        // One name for the whole page: its files are read together, whichever of them changed.
        [PANELS_DIR, id, PAGE_DIR, ..] => Some(page_change(space, id)),
        _ => None,
    }
}

fn page_change(space: &SpaceId, id: &str) -> FileChange {
    FileChange {
        space: space.clone(),
        path: format!("{PANELS_DIR}/{id}/{PAGE_DIR}"),
    }
}

fn layout_change(space: &SpaceId) -> FileChange {
    FileChange {
        space: space.clone(),
        path: LAYOUT_FILE.to_string(),
    }
}

fn panels_change(space: &SpaceId) -> FileChange {
    FileChange {
        space: space.clone(),
        path: PANELS_DIR.to_string(),
    }
}

fn settings_change(space: &SpaceId) -> FileChange {
    FileChange {
        space: space.clone(),
        path: SETTINGS_FILE.to_string(),
    }
}

fn lockfile_change(space: &SpaceId) -> FileChange {
    FileChange {
        space: space.clone(),
        path: LOCKFILE.to_string(),
    }
}

/// `layout.json`, `panels`, `settings.json` then `plugins.lock.json` for one space.
fn space_changes(space: &SpaceId) -> [FileChange; 4] {
    [
        layout_change(space),
        panels_change(space),
        settings_change(space),
        lockfile_change(space),
    ]
}

fn all_changes(roots: &WatchRoots) -> Vec<FileChange> {
    roots
        .spaces
        .iter()
        .flat_map(|watched| space_changes(&watched.space))
        .collect()
}

/// The panel folders the daemon serves, by space, as the file store is told them
/// ([`crate::ports::FileStore::served_panels`]). The store and its watcher share it, so telling
/// it never waits on the watcher.
#[derive(Clone, Default)]
pub(super) struct ServedPanels(Arc<Mutex<BTreeMap<SpaceId, Vec<String>>>>);

impl ServedPanels {
    pub(super) fn set(&self, space: &SpaceId, ids: &[String]) {
        let mut served = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if ids.is_empty() {
            served.remove(space);
        } else {
            served.insert(space.clone(), ids.to_vec());
        }
    }

    fn of(&self, space: &SpaceId) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(space)
            .cloned()
            .unwrap_or_default()
    }
}

/// Called as each call of the file store starts and as it ends: `true` at its end, just before the
/// `.workspace/` there then is noted.
#[cfg(feature = "test-support")]
type CallHook = Arc<dyn Fn(&SpaceId, bool) + Send + Sync>;

/// Which `.workspace/` the file store's calls since the last check found, by space, shared as
/// [`ServedPanels`] is. The daemon reads some time after a report, so it can read a `.workspace/`
/// that came after one check and goes before the next. Neither check sees that one, so
/// [`poll`] compares what the calls found with what is there (#483).
#[derive(Clone, Default)]
pub(super) struct FoldersUsed {
    found: Arc<Mutex<BTreeMap<SpaceId, Vec<Stamp>>>>,
    #[cfg(feature = "test-support")]
    hook: Arc<Mutex<Option<CallHook>>>,
}

impl FoldersUsed {
    /// Notes what a call on `space` finds, from the check of its folders on. The caller has
    /// accepted the space and the path.
    pub(super) fn start(&self, space: &SpaceId) -> FolderUse {
        #[cfg(feature = "test-support")]
        self.call_hook(space, false);
        FolderUse {
            used: self.clone(),
            space: space.clone(),
            checked: None,
        }
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<SpaceId, Vec<Stamp>>> {
        self.found.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(feature = "test-support")]
    pub(super) fn set_hook(&self, hook: CallHook) {
        *self.hook.lock().unwrap_or_else(PoisonError::into_inner) = Some(hook);
    }

    #[cfg(feature = "test-support")]
    fn call_hook(&self, space: &SpaceId, ending: bool) {
        let hook = self
            .hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(hook) = hook {
            hook(space, ending);
        }
    }
}

/// A call of the file store under way. It uses the `.workspace/` its check of the folders found,
/// or one that took its place since, so it notes the one checked and the one there as it ends,
/// before the daemon has the outcome: a report they cause always follows the call it corrects.
/// One that takes the checked one's place and gives it back before the call ends is missed, as
/// the file store's checks aren't race-free either.
pub(super) struct FolderUse {
    used: FoldersUsed,
    space: SpaceId,
    checked: Option<Stamp>,
}

impl FolderUse {
    /// Notes what the call's own stat of `.workspace/` found.
    pub(super) fn checked(&mut self, found: &std::io::Result<std::fs::Metadata>) {
        self.checked = Some(Stamp::of(found).identity());
    }
}

impl Drop for FolderUse {
    fn drop(&mut self) {
        #[cfg(feature = "test-support")]
        self.used.call_hook(&self.space, true);
        let after = workspace_identity(&self.space);
        let mut used = self.used.lock();
        let found = used.entry(self.space.clone()).or_default();
        for folder in self.checked.take().into_iter().chain([after]) {
            if !found.contains(&folder) {
                found.push(folder);
            }
        }
    }
}

/// Which `.workspace/` is there, if any, as [`Seen::workspace`] is compared.
fn workspace_identity(space: &SpaceId) -> Stamp {
    Stamp::lstat(&Path::new(&space.0).join(WORKSPACE)).identity()
}

/// The files at the top of `.workspace/` whose changes are reported, in [`Seen::files`] order.
const TOP_FILES: [&str; 3] = [LAYOUT_FILE, SETTINGS_FILE, LOCKFILE];

/// What one check found of a space's `.workspace/`. Each path is stamped with `lstat`, so a
/// symlink put in place of a file or folder changes its stamp as any replacement does, and
/// nothing beneath a path is looked at unless the path is a real directory: the file store
/// refuses a path through a symlink, so a change behind one is no change to the space.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    /// `.workspace/` itself, compared by identity only: its own times change with every entry
    /// at its top, which `files` already tells apart.
    workspace: Stamp,
    /// `layout.json`, `settings.json` and `plugins.lock.json`.
    files: [Stamp; 3],
    /// `panels/` itself: its modification time changes when a folder in it is created, removed
    /// or renamed, so it is listed again only then.
    panels: Stamp,
    /// The last listing of `panels/` that succeeded.
    listing: Listing,
    /// Whether `listing` was read at this `panels` stamp. A listing that failed leaves the one
    /// before in place and this false, so the next check lists again.
    listed: bool,
    /// The panel folders checked, by name: those [`cover`] picked.
    folders: Vec<SeenFolder>,
}

/// What a listing of `panels/` found: the entries whose name is a valid panel folder, from the
/// entries the daemon's own listing reads ([`read_listing`]), each sorted by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Listing {
    /// Real directories.
    folders: Vec<String>,
    /// Symlinks, which the daemon lists as skipped and never follows.
    links: Vec<String>,
    /// Whether `panels/` held more entries than the listing read. The daemon refuses new panels
    /// while it does, so a change either way is reported.
    truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SeenFolder {
    name: String,
    /// The folder, compared by identity only: a write of a panel file renames a temp file into
    /// it, which changes its times.
    folder: Stamp,
    /// `panel.json`, `diagram.mmd` and `content.md`, in [`PANEL_FILES`] order; missing unless
    /// the folder is a real directory.
    files: [Stamp; 3],
    /// What its web page holds ([`page_digest`]); `None` while the check before it, too, was
    /// left out of the space's [`PAGE_ENTRIES_MAX`].
    page: Option<u64>,
}

impl SeenFolder {
    fn same_folder(&self, other: &SeenFolder) -> bool {
        self.name == other.name && self.folder.identity() == other.folder.identity()
    }
}

/// Stats what `space`'s `.workspace/` holds, listing `panels/` with [`list_panels`].
fn look(space: &SpaceId, previous: Option<&Seen>, served: &[String]) -> Seen {
    look_with(space, previous, served, &list_panels)
}

/// Stats what `space`'s `.workspace/` holds. `previous` is the check before: its listing is kept
/// while `panels/` is unchanged, so `panels/` is listed only when it changed or the last listing
/// failed. `served` names the panel folders the daemon serves. The folders checked are those
/// [`cover`] picks: at most [`MAX_PANELS`] served and [`PANEL_LIST_MAX`] listed, so a check
/// costs at most 5 + 5 x 356 = 1,785 stats, and [`PAGE_ENTRIES_MAX`] for the files of web pages.
fn look_with(
    space: &SpaceId,
    previous: Option<&Seen>,
    served: &[String],
    list: &dyn Fn(&Path) -> Result<Listing, StoreError>,
) -> Seen {
    let root = Path::new(&space.0).join(WORKSPACE);
    let workspace = Stamp::lstat(&root);
    if !workspace.is_dir() {
        return Seen {
            files: [Stamp::Missing, Stamp::Missing, Stamp::Missing],
            panels: Stamp::Missing,
            listing: Listing::default(),
            listed: true,
            folders: Vec::new(),
            workspace,
        };
    }
    let files = TOP_FILES.map(|name| Stamp::lstat(&root.join(name)));
    let panels_dir = root.join(PANELS_DIR);
    let panels = Stamp::lstat(&panels_dir);
    let previous =
        previous.filter(|previous| previous.workspace.identity() == workspace.identity());
    let (listing, listed) = match previous {
        _ if !panels.is_dir() => (Listing::default(), true),
        Some(previous) if previous.listed && previous.panels == panels => {
            (previous.listing.clone(), true)
        }
        _ => match list(&panels_dir) {
            Ok(listing) => (listing, true),
            Err(_) => (
                previous
                    .map(|previous| previous.listing.clone())
                    .unwrap_or_default(),
                false,
            ),
        },
    };
    let names = if panels.is_dir() {
        cover(served, &listing)
    } else {
        Vec::new()
    };
    let mut budget = PAGE_ENTRIES_MAX;
    let folders = names
        .into_iter()
        .map(|name| {
            let path = panels_dir.join(&name);
            let folder = Stamp::lstat(&path);
            let files = if folder.is_dir() {
                PANEL_FILES.map(|file| Stamp::lstat(&path.join(file)))
            } else {
                [Stamp::Missing, Stamp::Missing, Stamp::Missing]
            };
            let page = if folder.is_dir() {
                page_digest(&path.join(PAGE_DIR), &mut budget)
            } else {
                None
            };
            // Left out this time: what was known stays, for the next check to compare with.
            let page = page.or_else(|| {
                let before = &previous?.folders;
                before.iter().find(|before| before.name == name)?.page
            });
            SeenFolder {
                folder,
                files,
                page,
                name,
            }
        })
        .collect();
    Seen {
        workspace,
        files,
        panels,
        listing,
        listed,
        folders,
    }
}

/// The folders to check, sorted by name: those the daemon serves, whatever the listing left
/// out, and every real directory the listing found, so a `panel.json` written into a folder the
/// daemon doesn't serve yet is seen too. The daemon serves at most [`MAX_PANELS`]; more is never
/// checked.
fn cover(served: &[String], listing: &Listing) -> Vec<String> {
    let mut names: Vec<String> = served
        .iter()
        .filter(|name| valid_panel_folder(name))
        .take(MAX_PANELS)
        .chain(&listing.folders)
        .cloned()
        .collect();
    names.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    names.dedup();
    names
}

/// Lists `panels` as the daemon's own listing does ([`read_listing`]), so both read the same
/// entries. A listing that fails, or an entry it can't read, is an error, never a shorter list.
fn list_panels(panels: &Path) -> Result<Listing, StoreError> {
    let read = read_listing(panels, PANEL_LIST_MAX)?;
    let mut listing = Listing {
        truncated: read.truncated,
        ..Listing::default()
    };
    for entry in read.entries {
        if !valid_panel_folder(&entry.name) {
            continue;
        }
        match entry.kind {
            EntryKind::Directory => listing.folders.push(entry.name),
            EntryKind::Symlink => listing.links.push(entry.name),
            EntryKind::File | EntryKind::Other => {}
        }
    }
    Ok(listing)
}

/// The changes between two checks of `space`, as the watch would report them: another
/// `.workspace/` reports everything, as a re-arm does; another `panels/`, or a panel folder
/// created, removed or replaced, reports `panels`, which re-reads every panel folder, so the
/// panel files' own changes aren't reported with it. A folder whose name starts with `.` is no
/// panel folder, so creating, renaming or removing one reports no `panels`. Any change of
/// `panels/` that doesn't report `panels` reports [`PANELS_ENTRIES`]: the daemon may have listed
/// it since the check before, and found what neither check did.
fn differences(space: &SpaceId, before: &Seen, now: &Seen) -> Vec<FileChange> {
    if before.workspace.identity() != now.workspace.identity() {
        return space_changes(space).to_vec();
    }
    let mut changes: Vec<FileChange> = TOP_FILES
        .iter()
        .zip(before.files.iter().zip(&now.files))
        .filter(|(_, (before, now))| before != now)
        .map(|(name, _)| FileChange {
            space: space.clone(),
            path: (*name).to_string(),
        })
        .collect();
    // `panels/`'s own times change with a temp or dot folder too, so such a change alone doesn't
    // report `panels`, only `panels/` (`PANELS_ENTRIES`). `panels` is reported for a panel
    // folder or symlink the listing finds created or removed, as the daemon lists it, for a
    // listing that read all of `panels/` after one that didn't, or the other way, and for a
    // folder checked both times that was removed or replaced.
    let both = || {
        now.folders.iter().filter_map(|now| {
            before
                .folders
                .binary_search_by(|before| before.name.as_bytes().cmp(now.name.as_bytes()))
                .ok()
                .map(|at| (&before.folders[at], now))
        })
    };
    let same_folders = before.panels.identity() == now.panels.identity()
        && before.listing == now.listing
        && both().all(|(before, now)| before.same_folder(now));
    if !same_folders {
        changes.push(panels_change(space));
        return changes;
    }
    if before.panels != now.panels {
        changes.push(FileChange {
            space: space.clone(),
            path: PANELS_ENTRIES.to_string(),
        });
    }
    for now in &now.folders {
        let at = before
            .folders
            .binary_search_by(|before| before.name.as_bytes().cmp(now.name.as_bytes()));
        let Ok(at) = at else {
            // Checked for the first time, as a panel the daemon has just started serving: what
            // the check found is its first stamp, so an edit made since the daemon read it would
            // go unseen. One change has the daemon read the folder again.
            changes.push(FileChange {
                space: space.clone(),
                path: format!("{PANELS_DIR}/{}/{}", now.name, PANEL_FILES[0]),
            });
            continue;
        };
        let before = &before.folders[at];
        for (file, (was, is)) in PANEL_FILES.iter().zip(before.files.iter().zip(&now.files)) {
            if was != is {
                changes.push(FileChange {
                    space: space.clone(),
                    path: format!("{PANELS_DIR}/{}/{file}", now.name),
                });
            }
        }
        if before.page != now.page {
            changes.push(page_change(space, &now.name));
        }
    }
    changes
}

/// Checks every watched space's `.workspace/` against the check before, and sends what changed.
/// `seen` is the re-arm thread's own record of the last check of each space; a space seen for
/// the first time, or again after a stop, is compared with what [`SpaceWatcher::watch`] found when
/// it added it. The roots' lock is held only to read the spaces, never across a stat.
///
/// Another `.workspace/`, or one that came or went, is settled first ([`settle_and_report`]):
/// nothing else reports one created where none was watched. So is one whose watch doesn't match
/// what is there, though the check before found the same: one watched but gone was made and
/// removed since, and one there but not watched was gone for a moment. One that failed to arm
/// waits for the check every [`ARM_RETRY`]. Settling reports everything once the watch is in
/// place or gone, so the differences are sent only when it changed nothing.
///
/// Everything is reported too when the daemon used another `.workspace/` since the check before
/// than the one there now ([`FoldersUsed`]), though both checks found the same. The daemon then
/// reads again, so a `.workspace/` that keeps coming and going costs one report a check.
fn poll(shared: &Shared, cell: &WatcherCell, seen: &mut BTreeMap<SpaceId, Seen>) {
    // Taken before the spaces are, so a space missing below was read before it was watched, and
    // its caller reads it again.
    let mut used = std::mem::take(&mut *shared.used.lock());
    let (spaces, baselines) = {
        let mut roots = shared.roots();
        let spaces: Vec<SpaceId> = roots
            .spaces
            .iter()
            .map(|watched| watched.space.clone())
            .collect();
        (spaces, std::mem::take(&mut roots.baselines))
    };
    seen.retain(|space, _| spaces.contains(space));
    // An older record is of the checks before the space was watched again. The caller has read
    // the space since, so a change back to that record must be reported too.
    seen.extend(baselines);
    for space in spaces {
        let used = used.remove(&space).unwrap_or_default();
        let served = shared.served.of(&space);
        let before = seen.get(&space);
        let now = look(&space, before, &served);
        if let Some(before) = before {
            let other = before.workspace.identity() != now.workspace.identity();
            let changes = differences(&space, before, &now);
            let found = matches!(now.workspace, Stamp::Found { .. });
            if (other || shared.out_of_step(&space, found))
                && settle_and_report(shared, cell, &space, seen).changed()
            {
                continue;
            }
            let there = now.workspace.identity();
            if used.iter().any(|folder| *folder != there) {
                send_space_changes(shared, &space);
            } else {
                for change in changes {
                    let _ = shared.changes.send(change);
                }
            }
        }
        seen.insert(space, now);
    }
}

/// What a test is told of each registration.
#[cfg(test)]
type OnRegister = Box<dyn Fn(&Path) + Send + Sync>;

/// What a test makes of each refusal.
#[cfg(test)]
type OnRefusal = Box<dyn Fn(&Path, notify::Error) -> notify::Error + Send + Sync>;

/// Looks up a folder's identity; [`folder_id`] outside tests.
type Identify = Box<dyn Fn(&Path) -> Option<FolderId> + Send + Sync>;

/// A path the notify watcher was asked to watch.
struct Registration {
    path: PathBuf,
    /// Where `path` led when it was registered. FSEvents watches this folder, so it is what must
    /// be unwatched once a symlinked `.workspace/` leads elsewhere.
    real: PathBuf,
}

/// What the event handler and the re-arm thread share. It never owns the notify watcher: the
/// handler runs on the watcher's own thread, and dropping a watcher from there would hang.
///
/// The handler takes `roots` for every event, so nothing holds it across filesystem work or a
/// call into notify: such work reads what it needs under the lock, lets go, does the work, and
/// takes the lock again to apply the result only if the space is still as it was read.
struct Shared {
    roots: Mutex<WatchRoots>,
    identify: Identify,
    /// The panels the daemon serves, which [`poll`] checks whatever the listing leaves out.
    served: ServedPanels,
    /// Which `.workspace/` the daemon used since the last check.
    used: FoldersUsed,
    changes: UnboundedSender<FileChange>,
    /// The number of successful [`arm`] calls.
    arms: AtomicU64,
    /// The paths registered with the notify watcher, each once.
    registered: Mutex<Vec<Registration>>,
    /// Told each path just after notify accepted a watch on it.
    #[cfg(test)]
    on_register: Option<OnRegister>,
    /// Told each path just after notify refused it, and what for; answers with the refusal to use.
    #[cfg(test)]
    on_refusal: Option<OnRefusal>,
}

impl Shared {
    fn roots(&self) -> MutexGuard<'_, WatchRoots> {
        self.roots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn registered(&self) -> MutexGuard<'_, Vec<Registration>> {
        self.registered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn registered_paths(&self) -> Vec<PathBuf> {
        self.registered()
            .iter()
            .map(|known| known.path.clone())
            .collect()
    }

    /// Registers `path` with `watcher`, recursively. A path that is already registered is
    /// unregistered first, so it never counts twice.
    fn register(&self, watcher: &mut RecommendedWatcher, path: &Path) -> notify::Result<()> {
        self.unregister(watcher, path);
        let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let watched = watcher.watch(path, RecursiveMode::Recursive);
        #[cfg(test)]
        let watched = watched.map_err(|error| match &self.on_refusal {
            Some(on_refusal) => on_refusal(path, error),
            None => error,
        });
        watched?;
        #[cfg(test)]
        if let Some(on_register) = &self.on_register {
            on_register(path);
        }
        self.registered().push(Registration {
            path: path.to_path_buf(),
            real,
        });
        Ok(())
    }

    /// Has `watcher` stop watching `path`, if it is registered. A refusal is ignored: inotify's
    /// watch ends with a removed folder, and notify then no longer knows the path. FSEvents
    /// keeps a removed path, which would go on counting towards its limit. It watches a folder
    /// two paths lead to once, so that folder stays watched until the last of them goes.
    fn unregister(&self, watcher: &mut RecommendedWatcher, path: &Path) {
        let mut registered = self.registered();
        let Some(index) = registered.iter().position(|known| known.path == path) else {
            return;
        };
        let gone = registered.remove(index);
        if !cfg!(target_os = "macos") {
            let _ = watcher.unwatch(&gone.path);
            return;
        }
        match registered.iter().find(|known| known.real == gone.real) {
            // Its events name the path it was last watched by, so it is watched by one that
            // stays, unless that leads elsewhere by now: then its own settle moves it.
            Some(kept) => {
                if std::fs::canonicalize(&kept.path).is_ok_and(|real| real == kept.real) {
                    let _ = watcher.watch(&kept.path, RecursiveMode::Recursive);
                }
            }
            None => {
                let _ = watcher.unwatch(&gone.real);
            }
        }
    }

    /// `space`'s `.workspace/` and the folder armed for it, read under the lock. None when the
    /// space isn't watched.
    fn armed_state(&self, space: &SpaceId) -> Option<(PathBuf, Option<FolderId>)> {
        self.roots()
            .spaces
            .iter()
            .find(|watched| &watched.space == space)
            .map(|watched| (watched.workspace(), watched.armed))
    }

    /// Whether `space`'s `.workspace/` is watched though a check found none, or isn't though a
    /// check found one and no attempt to watch it failed.
    fn out_of_step(&self, space: &SpaceId, found: bool) -> bool {
        self.roots().spaces.iter().any(|watched| {
            &watched.space == space
                && watched.armed.is_some() != found
                && watched.arm_error.is_none()
        })
    }

    /// The spaces whose watch doesn't match the disk, each with whether an event about its
    /// `.workspace/` was missed: one that failed to arm, one that exists but isn't watched or
    /// was replaced since it was armed (an event missed), and one that is watched but gone.
    fn unsettled(&self) -> Vec<(SpaceId, bool)> {
        let spaces: Vec<(SpaceId, PathBuf, Option<FolderId>, bool)> = self
            .roots()
            .spaces
            .iter()
            .map(|watched| {
                (
                    watched.space.clone(),
                    watched.workspace(),
                    watched.armed,
                    watched.arm_error.is_some(),
                )
            })
            .collect();
        spaces
            .into_iter()
            .filter_map(|(space, workspace, armed, refused)| {
                let found = (self.identify)(&workspace);
                let missed = found.is_some() && found != armed && !refused;
                (refused || found != armed).then_some((space, missed))
            })
            .collect()
    }

    /// Every space whose `.workspace/` is armed, with that folder's path.
    fn armed(&self) -> Vec<(SpaceId, PathBuf)> {
        self.roots()
            .spaces
            .iter()
            .filter(|watched| watched.armed.is_some())
            .map(|watched| (watched.space.clone(), watched.workspace()))
            .collect()
    }

    fn arm_error(&self, space: &SpaceId) -> Option<String> {
        self.roots()
            .spaces
            .iter()
            .find(|watched| &watched.space == space)
            .and_then(|watched| watched.arm_error.clone())
    }
}

/// Held while a watch is added. The event handler never takes it: notify runs the handler on
/// the thread that serves `watch`, so waiting on a watch from the handler would hang.
type WatcherCell = Mutex<Option<RecommendedWatcher>>;

/// Watches `space`'s `.workspace/` when it exists and isn't watched yet, and remembers which
/// folder it watched. True when this call began watching it. A `.workspace/` that doesn't
/// exist is not a failure: the check every [`CHECK`] arms it when it appears. Any other refusal,
/// such as the platform's cap on watched paths, is returned and kept on the space until a later
/// call succeeds.
///
/// It holds the watcher's cell across the call into notify, which serializes arms, but not
/// `roots`: the folder's identity and the outcome are worked out first, and applied only if
/// the space is still watched and still not armed. The identity it records is always the
/// folder notify was asked to watch.
fn arm(shared: &Shared, cell: &WatcherCell, space: &SpaceId) -> notify::Result<bool> {
    let mut guard = cell.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(watcher) = guard.as_mut() else {
        return Ok(false);
    };
    let workspace = match shared.armed_state(space) {
        Some((workspace, None)) => workspace,
        _ => return Ok(false),
    };
    for _ in 0..ARM_TRIES {
        // The folder notify watches is the one at the path while `watch` runs. Only a folder
        // found both just before and just after the watch was set up is certain to be it: one
        // that appeared, or was replaced, meanwhile may not be, so the watch is set up again.
        let before = (shared.identify)(&workspace);
        let outcome = match shared.register(watcher, &workspace) {
            Ok(()) => match (before, (shared.identify)(&workspace)) {
                (Some(before), Some(after)) if before == after => Ok(before),
                _ => continue,
            },
            Err(error) => match std::fs::symlink_metadata(&workspace) {
                Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(false);
                }
                // It was missing when notify looked and has appeared since. A link that leads
                // nowhere stays missing to notify.
                Ok(found)
                    if names_missing(&error)
                        && (!found.is_symlink() || (shared.identify)(&workspace).is_some()) =>
                {
                    continue;
                }
                _ => Err(error),
            },
        };
        let mut roots = shared.roots();
        let Some(watched) = roots
            .spaces
            .iter_mut()
            .find(|watched| &watched.space == space)
        else {
            drop(roots);
            shared.unregister(watcher, &workspace);
            return Ok(false);
        };
        return match outcome {
            Err(error) => {
                watched.arm_error = Some(error.to_string());
                Err(error)
            }
            // Arms hold the cell, so nothing armed it meanwhile; checked all the same.
            Ok(_) if watched.armed.is_some() => Ok(false),
            Ok(found) => {
                watched.armed = Some(found);
                watched.arm_error = None;
                drop(roots);
                shared.arms.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            }
        };
    }
    // The folder kept changing under the watch. The space stays unarmed, so the next request
    // or check settles it.
    shared.unregister(watcher, &workspace);
    Ok(false)
}

/// Whether notify refused a path because nothing was there, which it also reports as an I/O error
/// when the path goes while it is looked up.
fn names_missing(error: &notify::Error) -> bool {
    match &error.kind {
        notify::ErrorKind::PathNotFound => true,
        notify::ErrorKind::Io(error) => error.kind() == std::io::ErrorKind::NotFound,
        _ => false,
    }
}

/// How many times [`arm`] sets up a watch whose folder changed while it was set up, before
/// leaving the space unarmed for the next request or check.
const ARM_TRIES: usize = 2;

/// How many times [`settle`] reads a space again when it changed while its folder was looked
/// up, before leaving it to the next request or check.
const SETTLE_TRIES: usize = 3;

/// What [`settle`] did.
#[derive(Debug, Default)]
struct Settled {
    /// It ended the watch of a `.workspace/` that is gone or was replaced.
    disarmed: bool,
    /// It began watching the one on disk.
    armed: bool,
    /// Why the one on disk couldn't be watched.
    refused: Option<notify::Error>,
}

impl Settled {
    /// Whether what the daemon read of the space may no longer be what is there.
    fn changed(&self) -> bool {
        self.disarmed || self.armed
    }
}

/// Brings `space`'s watch in line with its `.workspace/` on disk: one that is watched but gone
/// is disarmed, one that was replaced since it was armed, or whose watch notify dropped
/// ([`still_watched`]), is disarmed and armed again, and [`arm`] watches one that exists and
/// isn't watched.
///
/// Only the re-arm thread calls this, and nothing else disarms a space that stays in the roots,
/// so such a space has one owner. On other threads [`SpaceWatcher::watch`] only ever arms one
/// that isn't watched, and [`unwatch`] takes the space out of the roots altogether.
///
/// The folder is looked up without `roots` held. If the space changed meanwhile, the lookup is
/// stale: it is dropped and the space read again.
fn settle(shared: &Shared, cell: &WatcherCell, space: &SpaceId) -> Settled {
    let mut settled = Settled::default();
    for _ in 0..SETTLE_TRIES {
        let Some((workspace, armed)) = shared.armed_state(space) else {
            break;
        };
        if let Some(armed) = armed {
            let found = (shared.identify)(&workspace);
            if found == Some(armed) && still_watched(cell, &workspace) {
                break;
            }
            if !disarm(shared, cell, space, armed) {
                continue;
            }
            settled.disarmed = true;
            if found.is_none() {
                break;
            }
        }
        match arm(shared, cell, space) {
            Ok(armed) => settled.armed = armed,
            Err(error) => settled.refused = Some(error),
        }
        break;
    }
    settled
}

/// Marks `space` as not watched and has notify stop watching its `.workspace/`, if the space is
/// still armed on the folder `armed`. False, and nothing done, otherwise. It holds the watcher's
/// cell throughout, as [`arm`] does, so it never drops the watch of an arm that ran meanwhile.
fn disarm(shared: &Shared, cell: &WatcherCell, space: &SpaceId, armed: FolderId) -> bool {
    let mut guard = cell.lock().unwrap_or_else(PoisonError::into_inner);
    let workspace = {
        let mut roots = shared.roots();
        let Some(watched) = roots
            .spaces
            .iter_mut()
            .find(|watched| &watched.space == space && watched.armed == Some(armed))
        else {
            return false;
        };
        watched.armed = None;
        watched.workspace()
    };
    if let Some(watcher) = guard.as_mut() {
        shared.unregister(watcher, &workspace);
    }
    true
}

/// Stops watching `space`: takes it out of the roots, so no event or check of it is reported, and
/// has notify stop watching its `.workspace/`. Nothing is done for a space that isn't watched,
/// and a folder that is gone is no failure.
///
/// It holds the watcher's cell throughout, as [`arm`] does, so an arm that is under way ends
/// first and its watch is dropped here, and a later one finds no space. It doesn't hold the
/// roots across the call into notify: on macOS that waits for the thread that runs the event
/// handler, which takes them.
fn unwatch(shared: &Shared, cell: &WatcherCell, space: &SpaceId) {
    let mut guard = cell.lock().unwrap_or_else(PoisonError::into_inner);
    if !shared.roots().remove(space) {
        return;
    }
    if let Some(watcher) = guard.as_mut() {
        shared.unregister(watcher, &Path::new(&space.0).join(WORKSPACE));
    }
}

/// Whether the notify watcher still watches `workspace`. The folder's identity alone can't
/// tell: a folder made where the armed one was removed can take its inode number, as ext4
/// gives a freed one out again at once, and inotify's watch ended with the removed folder, so
/// notify dropped it. True when [`watched_paths`] can't tell.
fn still_watched(cell: &WatcherCell, workspace: &Path) -> bool {
    watched_paths(cell).is_none_or(|paths| paths.iter().any(|path| path == workspace))
}

/// The paths notify watches, or `None` when that list can't tell whether a `.workspace/` is
/// still watched: there is no watcher, it can't list its watches, or it isn't inotify. Only
/// inotify's watch ends with the folder it was added on; FSEvents watches paths, and lists two
/// spellings of one folder under one of them, so its list says nothing about a given spelling.
fn watched_paths(cell: &WatcherCell) -> Option<Vec<PathBuf>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let guard = cell.lock().unwrap_or_else(PoisonError::into_inner);
    let paths = guard.as_ref()?.watched_paths().ok()?;
    Some(paths.into_iter().map(|watched| watched.path).collect())
}

/// One notify watcher for every watched space. Dropping it stops the watching.
pub struct SpaceWatcher {
    shared: Arc<Shared>,
    watcher: Arc<WatcherCell>,
    /// The re-arm thread checks the spaces' files ([`poll`]).
    check: bool,
}

impl SpaceWatcher {
    /// Reports what the notify watch reports, and what a check of the disk every [`CHECK`]
    /// finds changed ([`poll`]).
    pub fn new(changes: UnboundedSender<FileChange>) -> notify::Result<SpaceWatcher> {
        Self::start(
            changes,
            ARM_RETRY,
            Some(CHECK),
            true,
            ServedPanels::default(),
            FoldersUsed::default(),
        )
    }

    /// [`SpaceWatcher::new`] without the check every [`CHECK`]: only the notify watch reports a
    /// change. For tests of the watch itself, which the check would hide. It sees a `.workspace/`
    /// created where none was watched only when it compares the watches with the disk.
    pub fn events_only(changes: UnboundedSender<FileChange>) -> notify::Result<SpaceWatcher> {
        Self::with_arm_retry(changes, ARM_RETRY)
    }

    /// [`SpaceWatcher::events_only`] with the interval of its check of the watches against the
    /// disk (see [`ARM_RETRY`]) named, for tests.
    pub fn with_arm_retry(
        changes: UnboundedSender<FileChange>,
        arm_retry: Duration,
    ) -> notify::Result<SpaceWatcher> {
        Self::start(
            changes,
            arm_retry,
            None,
            true,
            ServedPanels::default(),
            FoldersUsed::default(),
        )
    }

    /// [`SpaceWatcher::new`] with a notify watch that is armed but never reports an event, as
    /// when `fseventsd` holds the events back: only the check every [`CHECK`] reports a change.
    #[cfg(feature = "test-support")]
    pub fn without_events(changes: UnboundedSender<FileChange>) -> notify::Result<SpaceWatcher> {
        Self::start(
            changes,
            ARM_RETRY,
            Some(CHECK),
            false,
            ServedPanels::default(),
            FoldersUsed::default(),
        )
    }

    /// [`SpaceWatcher::new`] whose check also covers the panels `served` names for each space,
    /// as the file store is told them, and compares the `.workspace/` each call of the store
    /// used, from `used`. With `events` unset, as [`SpaceWatcher::without_events`].
    pub(super) fn serving(
        changes: UnboundedSender<FileChange>,
        served: ServedPanels,
        used: FoldersUsed,
        events: bool,
    ) -> notify::Result<SpaceWatcher> {
        Self::start(changes, ARM_RETRY, Some(CHECK), events, served, used)
    }

    /// A watcher whose watches are compared with the disk every `arm_retry`, whose files are
    /// checked every `check` when it is given, and whose notify events are handled when
    /// `events` is set.
    fn start(
        changes: UnboundedSender<FileChange>,
        arm_retry: Duration,
        check: Option<Duration>,
        events: bool,
        served: ServedPanels,
        used: FoldersUsed,
    ) -> notify::Result<SpaceWatcher> {
        let shared = Arc::new(Shared {
            roots: Mutex::new(WatchRoots::new()),
            identify: Box::new(folder_id),
            served,
            used,
            changes,
            arms: AtomicU64::new(0),
            registered: Mutex::new(Vec::new()),
            #[cfg(test)]
            on_register: None,
            #[cfg(test)]
            on_refusal: None,
        });
        let (rearm, requests) = mpsc::channel();
        let handler_shared = Arc::clone(&shared);
        let watcher = notify::recommended_watcher(move |result| {
            if events {
                handle(&handler_shared, &rearm, result);
            }
        })?;
        let cell = Arc::new(Mutex::new(Some(watcher)));
        let thread_shared = Arc::clone(&shared);
        let thread_cell = Arc::downgrade(&cell);
        thread::Builder::new()
            .name("layout-rearm".to_string())
            .spawn(move || {
                rearm_loop(&thread_shared, &thread_cell, &requests, arm_retry, check);
            })
            .map_err(notify::Error::io)?;
        Ok(SpaceWatcher {
            shared,
            watcher: cell,
            check: check.is_some(),
        })
    }

    /// Starts watching `space`'s `.workspace/`, now or once it exists. When the space's folder is
    /// missing or no folder, or its `.workspace/` can't be watched, the space is left as if it had
    /// never been added, so a later call tries again, and the error is returned. A call for a
    /// space whose `.workspace/` failed to arm after it appeared tries that arm again. What is on
    /// disk when the space is added is what the first check compares with, so a change made once
    /// this returns is reported, and a caller that reads the space then misses nothing. That goes
    /// for a space watched again after [`SpaceWatcher::unwatch`] too: what changed in between is
    /// for the caller to read.
    pub fn watch(&self, space: &SpaceId) -> notify::Result<()> {
        let spellings = workspace_spellings(space);
        let baseline = self
            .check
            .then(|| look(space, None, &self.shared.served.of(space)));
        if !self.shared.roots().add_spelled(space, spellings, baseline) {
            if self.shared.arm_error(space).is_none() {
                return Ok(());
            }
            if arm(&self.shared, &self.watcher, space)? {
                send_space_changes(&self.shared, space);
            }
            return Ok(());
        }
        let ready = project_folder(space)
            .and_then(|()| arm(&self.shared, &self.watcher, space).map(|_| ()));
        if ready.is_err() {
            self.unwatch(space);
        }
        ready
    }

    /// Stops watching and checking `space`, until [`SpaceWatcher::watch`] adds it again. A change
    /// noticed just before may still be reported. On macOS it waits for an event that is being
    /// handled.
    pub fn unwatch(&self, space: &SpaceId) {
        unwatch(&self.shared, &self.watcher, space);
    }

    /// True while `space`'s `.workspace/` is being watched.
    pub fn is_armed(&self, space: &SpaceId) -> bool {
        self.shared
            .roots()
            .spaces
            .iter()
            .any(|watched| &watched.space == space && watched.armed.is_some())
    }

    /// The number of times a `.workspace/` watch has been set up. A re-arm is counted before
    /// its synthetic changes are sent.
    pub fn arms(&self) -> u64 {
        self.shared.arms.load(Ordering::SeqCst)
    }

    /// The paths registered with the notify watcher, each once.
    pub fn watched_paths(&self) -> Vec<PathBuf> {
        self.shared.registered_paths()
    }
}

/// Checks that `space`'s folder is a folder, following a symlink. A space whose folder is missing
/// is refused rather than taken as one with no `.workspace/`, so the refusal is reported.
fn project_folder(space: &SpaceId) -> notify::Result<()> {
    let folder = Path::new(&space.0);
    let error = match std::fs::metadata(folder) {
        Ok(found) if found.is_dir() => return Ok(()),
        Ok(_) => notify::Error::io(std::io::ErrorKind::NotADirectory.into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            notify::Error::path_not_found()
        }
        Err(error) => notify::Error::io(error),
    };
    Err(error.add_path(folder.to_path_buf()))
}

/// Settles the spaces the handler asked about, and reports those that changed (see
/// [`settle_and_report`]). Every `arm_retry` it also settles every space whose watch doesn't match
/// the disk ([`check`]), and every `files` when it is given checks the spaces' files ([`poll`]),
/// each on a deadline that requests don't move. Ends when the watcher that owns the handler's
/// sender is dropped.
fn rearm_loop(
    shared: &Shared,
    cell: &Weak<WatcherCell>,
    requests: &mpsc::Receiver<SpaceId>,
    arm_retry: Duration,
    files: Option<Duration>,
) {
    let mut next_check = Instant::now() + arm_retry;
    let mut next_poll = files.map(|every| Instant::now() + every);
    let mut seen = BTreeMap::new();
    loop {
        let until = next_poll.map_or(next_check, |at| at.min(next_check));
        let requested = match requests.recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            Ok(space) => Some(space),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let Some(cell) = cell.upgrade() else {
            return;
        };
        if let Some(space) = requested {
            settle_and_report(shared, &cell, &space, &mut seen);
        }
        if Instant::now() >= next_check {
            next_check = Instant::now() + arm_retry;
            check(shared, &cell, &mut seen);
        }
        if let (Some(at), Some(every)) = (next_poll, files) {
            if Instant::now() >= at {
                next_poll = Some(Instant::now() + every);
                poll(shared, &cell, &mut seen);
            }
        }
    }
}

/// Settles every space whose watch doesn't match the disk. A `.workspace/` armed here that no
/// event reported, and that was never refused, is logged: its creation event was lost.
fn check(shared: &Shared, cell: &WatcherCell, seen: &mut BTreeMap<SpaceId, Seen>) {
    let mut settled = Vec::new();
    for (space, missed) in shared.unsettled() {
        if settle_and_report(shared, cell, &space, seen).armed && missed {
            eprintln!(
                "combined: watching {}/{WORKSPACE}, whose creation was not reported",
                space.0
            );
        }
        settled.push(space);
    }
    // A `.workspace/` that kept the armed folder's identity but whose watch ended with the
    // folder it was added on ([`still_watched`]): no identity on disk shows it.
    let Some(watched) = watched_paths(cell) else {
        return;
    };
    for (space, workspace) in shared.armed() {
        if !settled.contains(&space) && !watched.contains(&workspace) {
            settle_and_report(shared, cell, &space, seen);
        }
    }
}

/// [`settle`]s `space`, and logs a refusal that is new or whose text changed. When that armed or
/// disarmed it, reports `layout.json`, `panels`, `settings.json` and `plugins.lock.json`: the
/// files may have been written before the watch began, and those of a `.workspace/` that is gone
/// must not stay served. A `.workspace/` made and removed between two checks shows in neither,
/// so the report can't be left to them. What is on disk goes into `seen` just before the
/// report, so the next check reports only what changed since.
fn settle_and_report(
    shared: &Shared,
    cell: &WatcherCell,
    space: &SpaceId,
    seen: &mut BTreeMap<SpaceId, Seen>,
) -> Settled {
    let before = shared.arm_error(space);
    let settled = settle(shared, cell, space);
    if let Some(error) = &settled.refused {
        if before.as_deref() != Some(error.to_string().as_str()) {
            eprintln!("combined: cannot watch {}/{WORKSPACE}: {error}", space.0);
        }
    }
    if settled.changed() {
        let now = look(space, seen.get(space), &shared.served.of(space));
        seen.insert(space.clone(), now);
        // Older than what was just seen.
        shared.roots().baselines.remove(space);
        send_space_changes(shared, space);
    }
    settled
}

/// Reports everything of `space`. What the daemon used of it before is then of no account.
fn send_space_changes(shared: &Shared, space: &SpaceId) {
    shared.used.lock().remove(space);
    for change in space_changes(space) {
        let _ = shared.changes.send(change);
    }
}

/// Sends the event's changes, and asks the re-arm thread to settle (see [`settle`]) each space
/// whose `.workspace/` the event names, whatever its kind: the disk decides, since a folder
/// replaced under load can arrive as a creation alone, without its removal. A rescan or a
/// watcher error, after which any `.workspace/` may have come, gone or been replaced
/// unreported, asks about every space.
fn handle(shared: &Shared, rearm: &mpsc::Sender<SpaceId>, result: notify::Result<Event>) {
    let (changes, wanted) = {
        let roots = shared.roots();
        match &result {
            Ok(event) if !event.need_rescan() => {
                let wanted: Vec<SpaceId> = roots
                    .spaces
                    .iter()
                    .filter(|watched| event.paths.iter().any(|path| watched.names_workspace(path)))
                    .map(|watched| watched.space.clone())
                    .collect();
                (classify(event, &roots), wanted)
            }
            _ => {
                let wanted = roots
                    .spaces
                    .iter()
                    .map(|watched| watched.space.clone())
                    .collect();
                (all_changes(&roots), wanted)
            }
        }
    };
    for change in changes {
        let _ = shared.changes.send(change);
    }
    for space in wanted {
        let _ = rearm.send(space);
    }
}

#[cfg(test)]
mod tests {
    //! The re-arm decisions, driven without waiting on FSEvents: the events are built here, and
    //! the notify watcher's own events are ignored, so a `.workspace/` created on disk is one
    //! whose creation was lost.

    use super::*;
    use notify::event::{CreateKind, Flag, ModifyKind, RemoveKind};
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

    /// A new directory `<parent>/<prefix>-<8 random hex digits>`, mode 0700. As with `mkdtemp`, a
    /// name that exists (a killed run's leftover: pids are reused) is retried, never reused.
    /// A copy of `crate::testing::fresh_dir`, which unit tests without `test-support` lack.
    fn fresh_dir(parent: &Path, prefix: &str) -> PathBuf {
        use std::hash::{BuildHasher, Hasher};
        use std::os::unix::fs::DirBuilderExt;
        for _ in 0..16 {
            let suffix = std::collections::hash_map::RandomState::new()
                .build_hasher()
                .finish() as u32;
            let path = parent.join(format!("{prefix}-{suffix:08x}"));
            match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                created => {
                    created.unwrap_or_else(|error| panic!("creating {}: {error}", path.display()));
                    return path;
                }
            }
        }
        panic!("no free {prefix}-* name under {}", parent.display());
    }

    /// A new folder under the temp dir, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Scratch {
            Scratch(fresh_dir(&std::env::temp_dir(), "combined-watcher"))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Rig {
        shared: Shared,
        cell: WatcherCell,
        changes: UnboundedReceiver<FileChange>,
        space: SpaceId,
        workspace: PathBuf,
        _scratch: Scratch,
    }

    /// One unarmed space with no `.workspace/`, and a notify watcher whose events go nowhere.
    fn rig() -> Rig {
        rig_with(Box::new(folder_id))
    }

    /// [`rig`] with `identify` standing in for [`folder_id`].
    fn rig_with(identify: Identify) -> Rig {
        let scratch = Scratch::new();
        let space = SpaceId(scratch.0.to_str().unwrap().to_string());
        let (tx, changes) = unbounded_channel();
        let shared = Shared {
            roots: Mutex::new(WatchRoots::new()),
            identify,
            served: ServedPanels::default(),
            used: FoldersUsed::default(),
            changes: tx,
            arms: AtomicU64::new(0),
            registered: Mutex::new(Vec::new()),
            on_register: None,
            on_refusal: None,
        };
        assert!(shared.roots().add(&space));
        let watcher = notify::recommended_watcher(|_: notify::Result<Event>| {}).unwrap();
        let cell = Mutex::new(Some(watcher));
        let workspace = scratch.0.join(WORKSPACE);
        Rig {
            shared,
            cell,
            changes,
            space,
            workspace,
            _scratch: scratch,
        }
    }

    fn armed(rig: &Rig) -> bool {
        rig.shared
            .roots()
            .spaces
            .iter()
            .any(|watched| watched.space == rig.space && watched.armed.is_some())
    }

    fn sent(changes: &mut UnboundedReceiver<FileChange>) -> Vec<String> {
        let mut paths = Vec::new();
        while let Ok(change) = changes.try_recv() {
            paths.push(change.path);
        }
        paths
    }

    fn requested(requests: &mpsc::Receiver<SpaceId>) -> Vec<SpaceId> {
        requests.try_iter().collect()
    }

    #[test]
    fn the_check_arms_a_workspace_whose_creation_was_lost() {
        let mut rig = rig();
        assert!(!arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        std::fs::create_dir(&rig.workspace).unwrap();
        assert!(!armed(&rig));
        assert_eq!(rig.shared.unsettled(), [(rig.space.clone(), true)]);

        check(&rig.shared, &rig.cell, &mut BTreeMap::new());
        assert!(armed(&rig));
        assert_eq!(rig.shared.arms.load(Ordering::SeqCst), 1);
        assert_eq!(
            sent(&mut rig.changes),
            [
                "layout.json",
                "panels",
                "settings.json",
                "plugins.lock.json"
            ]
        );
        assert!(rig.shared.unsettled().is_empty());

        check(&rig.shared, &rig.cell, &mut BTreeMap::new());
        assert_eq!(rig.shared.arms.load(Ordering::SeqCst), 1, "armed twice");
        assert!(sent(&mut rig.changes).is_empty());
    }

    #[test]
    fn the_check_marks_a_gone_workspace_as_not_armed() {
        let mut rig = rig();
        std::fs::create_dir(&rig.workspace).unwrap();
        assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        std::fs::remove_dir(&rig.workspace).unwrap();
        assert_eq!(rig.shared.unsettled(), [(rig.space.clone(), false)]);
        check(&rig.shared, &rig.cell, &mut BTreeMap::new());
        assert!(!armed(&rig));
        assert!(rig.shared.unsettled().is_empty());
        assert_eq!(sent(&mut rig.changes), EVERYTHING);
        assert_eq!(registrations(&rig), (0, 0));
    }

    #[test]
    fn a_replaced_workspace_reported_only_as_created_is_armed_again() {
        let mut rig = rig();
        std::fs::create_dir(&rig.workspace).unwrap();
        assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        assert!(sent(&mut rig.changes).is_empty());
        // Replace the folder. The new one exists beside the old first, so its inode differs.
        let next = rig.workspace.with_file_name(".workspace-next");
        std::fs::create_dir(&next).unwrap();
        std::fs::remove_dir(&rig.workspace).unwrap();
        std::fs::rename(&next, &rig.workspace).unwrap();
        assert!(armed(&rig), "nothing has told the watcher yet");
        assert_eq!(rig.shared.unsettled(), [(rig.space.clone(), true)]);

        // Under load FSEvents reported this as a creation alone, with no removal (#81).
        let (tx, requests) = mpsc::channel();
        let created =
            Event::new(EventKind::Create(CreateKind::Folder)).add_path(rig.workspace.clone());
        handle(&rig.shared, &tx, Ok(created));
        assert_eq!(requested(&requests), std::slice::from_ref(&rig.space));
        assert!(settled(&rig, &mut BTreeMap::new()));
        assert_eq!(rig.shared.arms.load(Ordering::SeqCst), 2);
        assert_eq!(
            sent(&mut rig.changes),
            [
                "layout.json",
                "panels",
                "settings.json",
                "plugins.lock.json"
            ]
        );
        assert!(rig.shared.unsettled().is_empty());
        assert_eq!(rig.shared.registered_paths().len(), 1, "registered twice");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_workspace_made_again_with_the_same_inode_is_armed_again() {
        // ext4 gives the inode number of a removed folder to the next one made, so the folder
        // made again looks like the one that was armed.
        let mut rig = rig_with(Box::new(|path| path.is_dir().then_some((1, 1))));
        std::fs::create_dir(&rig.workspace).unwrap();
        assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        std::fs::remove_dir(&rig.workspace).unwrap();
        std::fs::create_dir(&rig.workspace).unwrap();
        // inotify's watch ended with the removed folder, and notify dropped it.
        let watched = |rig: &Rig| {
            let cell = rig.cell.lock().unwrap();
            let paths = cell.as_ref().unwrap().watched_paths().unwrap();
            paths.iter().any(|watched| watched.path == rig.workspace)
        };
        let _ = rig
            .cell
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .unwatch(&rig.workspace);
        assert!(!watched(&rig));
        assert!(rig.shared.unsettled().is_empty(), "the disk shows nothing");

        // The periodic check finds it with no event.
        check(&rig.shared, &rig.cell, &mut BTreeMap::new());
        assert!(watched(&rig));
        assert_eq!(rig.shared.arms.load(Ordering::SeqCst), 2);
        assert_eq!(
            sent(&mut rig.changes),
            [
                "layout.json",
                "panels",
                "settings.json",
                "plugins.lock.json"
            ]
        );

        // So does a settle an event asks for.
        let _ = rig
            .cell
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .unwatch(&rig.workspace);
        assert!(!watched(&rig));
        assert!(settled(&rig, &mut BTreeMap::new()));
        assert!(watched(&rig));
        assert_eq!(rig.shared.arms.load(Ordering::SeqCst), 3);
        assert_eq!(
            sent(&mut rig.changes),
            [
                "layout.json",
                "panels",
                "settings.json",
                "plugins.lock.json"
            ]
        );
        assert_eq!(rig.shared.registered_paths().len(), 1, "registered twice");
        assert!(!settled(&rig, &mut BTreeMap::new()));
        assert_eq!(rig.shared.arms.load(Ordering::SeqCst), 3, "armed again");
        check(&rig.shared, &rig.cell, &mut BTreeMap::new());
        assert_eq!(
            rig.shared.arms.load(Ordering::SeqCst),
            3,
            "a live watch armed again"
        );
    }

    #[test]
    fn every_event_naming_the_workspace_asks_but_an_unchanged_one_is_left_alone() {
        let mut rig = rig();
        std::fs::create_dir(&rig.workspace).unwrap();
        let (tx, requests) = mpsc::channel();
        let event = |kind| Event::new(kind).add_path(rig.workspace.clone());
        handle(
            &rig.shared,
            &tx,
            Ok(event(EventKind::Create(CreateKind::Folder))),
        );
        assert_eq!(requested(&requests), std::slice::from_ref(&rig.space));
        assert!(settled(&rig, &mut BTreeMap::new()));
        assert_eq!(
            sent(&mut rig.changes),
            [
                "layout.json",
                "panels",
                "settings.json",
                "plugins.lock.json"
            ]
        );

        for kind in [
            EventKind::Create(CreateKind::Folder),
            EventKind::Modify(ModifyKind::Any),
            EventKind::Remove(RemoveKind::Folder),
        ] {
            handle(&rig.shared, &tx, Ok(event(kind)));
            assert_eq!(requested(&requests), std::slice::from_ref(&rig.space));
            assert!(!settled(&rig, &mut BTreeMap::new()));
            assert!(armed(&rig), "{kind:?}: the folder is still there");
        }
        assert_eq!(rig.shared.arms.load(Ordering::SeqCst), 1);
        assert!(sent(&mut rig.changes).is_empty());

        let inside = Event::new(EventKind::Create(CreateKind::File))
            .add_path(rig.workspace.join("layout.json"));
        handle(&rig.shared, &tx, Ok(inside));
        assert!(requested(&requests).is_empty());
    }

    #[test]
    fn a_rescan_or_an_error_asks_about_every_space() {
        let mut rig = rig();
        let (tx, requests) = mpsc::channel();
        let rescan = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        handle(&rig.shared, &tx, Ok(rescan));
        assert_eq!(requested(&requests), std::slice::from_ref(&rig.space));
        assert_eq!(
            sent(&mut rig.changes),
            [
                "layout.json",
                "panels",
                "settings.json",
                "plugins.lock.json"
            ]
        );
        handle(&rig.shared, &tx, Err(notify::Error::generic("lost")));
        assert_eq!(requested(&requests), std::slice::from_ref(&rig.space));
        assert_eq!(
            sent(&mut rig.changes),
            [
                "layout.json",
                "panels",
                "settings.json",
                "plugins.lock.json"
            ]
        );

        // The rescan found the folder that no event reported.
        std::fs::create_dir(&rig.workspace).unwrap();
        settled(&rig, &mut BTreeMap::new());
        assert!(armed(&rig));
    }

    /// Two checks find the same, and the daemon read another `.workspace/` between them: one that
    /// came and went, one that took the place of the one watched for a moment, or none while
    /// that one was away. Each is reported once.
    #[test]
    fn a_read_of_another_workspace_than_the_checks_found_is_reported_once() {
        let mut rig = rig();
        let mut seen = BTreeMap::new();
        assert!(polled(&mut rig, &mut seen).is_empty());
        make(&rig);
        drop(rig.shared.used.start(&rig.space));
        std::fs::remove_dir_all(&rig.workspace).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), EVERYTHING, "came and went");
        assert!(polled(&mut rig, &mut seen).is_empty(), "came and went");

        for replaced in [true, false] {
            let (mut rig, mut seen) = checked_rig();
            let aside = rig.workspace.with_file_name("aside");
            std::fs::rename(&rig.workspace, &aside).unwrap();
            if replaced {
                make(&rig);
            }
            drop(rig.shared.used.start(&rig.space));
            if replaced {
                std::fs::remove_dir_all(&rig.workspace).unwrap();
            }
            std::fs::rename(&aside, &rig.workspace).unwrap();
            assert_eq!(polled(&mut rig, &mut seen), EVERYTHING, "{replaced}");
            assert!(polled(&mut rig, &mut seen).is_empty(), "{replaced}");
        }
    }

    /// The call may have used the `.workspace/` it checked, or the one there as it ended.
    #[test]
    fn a_workspace_that_goes_or_comes_during_a_read_is_reported() {
        for goes in [true, false] {
            let mut rig = rig();
            let mut seen = BTreeMap::new();
            assert!(polled(&mut rig, &mut seen).is_empty());
            if goes {
                make(&rig);
            }
            let mut read = rig.shared.used.start(&rig.space);
            read.checked(&std::fs::symlink_metadata(&rig.workspace));
            if goes {
                std::fs::remove_dir_all(&rig.workspace).unwrap();
                drop(read);
            } else {
                make(&rig);
                drop(read);
                std::fs::remove_dir_all(&rig.workspace).unwrap();
            }
            assert_eq!(polled(&mut rig, &mut seen), EVERYTHING, "{goes}");
            assert!(polled(&mut rig, &mut seen).is_empty(), "{goes}");
        }
    }

    /// The daemon reads again whatever it read before a report of everything, so that read
    /// causes no second report. Neither does a read of the `.workspace/` that is there.
    #[test]
    fn a_read_that_was_reported_or_is_right_reports_nothing() {
        let (mut rig, mut seen) = checked_rig();
        drop(rig.shared.used.start(&rig.space));
        assert!(polled(&mut rig, &mut seen).is_empty());

        drop(rig.shared.used.start(&rig.space));
        std::fs::remove_dir_all(&rig.workspace).unwrap();
        assert_eq!(evented(&mut rig, &mut seen), EVERYTHING);
        drop(rig.shared.used.start(&rig.space));
        assert!(polled(&mut rig, &mut seen).is_empty());
    }

    /// Settles the space as an event naming its `.workspace/` asks. True when that armed or
    /// disarmed it.
    fn settled(rig: &Rig, seen: &mut BTreeMap<SpaceId, Seen>) -> bool {
        settle_and_report(&rig.shared, &rig.cell, &rig.space, seen).changed()
    }

    /// [`settled`], and what it sent.
    fn evented(rig: &mut Rig, seen: &mut BTreeMap<SpaceId, Seen>) -> Vec<String> {
        settled(rig, seen);
        sent(&mut rig.changes)
    }

    /// How many paths the daemon thinks are registered, and how many notify really watches.
    fn registrations(rig: &Rig) -> (usize, usize) {
        let cell = rig.cell.lock().unwrap();
        // inotify's watcher drops a removed folder on its own thread, FSEvents' never does.
        let watched = cell.as_ref().unwrap().watched_paths().unwrap();
        (rig.shared.registered_paths().len(), watched.len())
    }

    /// Runs one check of the files and returns what it sent.
    fn polled(rig: &mut Rig, seen: &mut BTreeMap<SpaceId, Seen>) -> Vec<String> {
        poll(&rig.shared, &rig.cell, seen);
        sent(&mut rig.changes)
    }

    /// A space whose watched `.workspace/` holds `layout.json` and the panel `p`, checked once.
    fn checked_rig() -> (Rig, BTreeMap<SpaceId, Seen>) {
        let mut rig = rig();
        let folder = rig.workspace.join("panels/p");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(rig.workspace.join("layout.json"), "{}").unwrap();
        std::fs::write(folder.join("panel.json"), "{}").unwrap();
        std::fs::write(folder.join("content.md"), "one").unwrap();
        assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        let mut seen = BTreeMap::new();
        assert!(
            polled(&mut rig, &mut seen).is_empty(),
            "a first check sends nothing"
        );
        (rig, seen)
    }

    #[test]
    fn the_check_reports_each_changed_file_with_no_event() {
        let (mut rig, mut seen) = checked_rig();
        assert!(polled(&mut rig, &mut seen).is_empty(), "nothing changed");

        let content = rig.workspace.join("panels/p/content.md");
        // Same size, in place: only the times tell it apart.
        std::fs::write(&content, "two").unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["panels/p/content.md"]);

        let next = rig.workspace.join(".layout.json.tmp");
        std::fs::write(&next, "{ }").unwrap();
        std::fs::rename(&next, rig.workspace.join("layout.json")).unwrap();
        std::fs::write(rig.workspace.join("plugins.lock.json"), "{}").unwrap();
        assert_eq!(
            polled(&mut rig, &mut seen),
            ["layout.json", "plugins.lock.json"]
        );

        std::fs::remove_file(rig.workspace.join("panels/p/panel.json")).unwrap();
        std::fs::write(rig.workspace.join("panels/p/diagram.mmd"), "graph").unwrap();
        assert_eq!(
            polled(&mut rig, &mut seen),
            ["panels/p/panel.json", "panels/p/diagram.mmd"]
        );
        // A file the watch doesn't report, and a temp file, change nothing reported.
        std::fs::write(rig.workspace.join("panels/p/other.txt"), "x").unwrap();
        std::fs::write(rig.workspace.join("panels/p/.panel.json.tmp"), "x").unwrap();
        assert!(polled(&mut rig, &mut seen).is_empty());
    }

    #[test]
    fn the_check_reports_a_change_anywhere_in_a_page_with_no_event() {
        let (mut rig, mut seen) = checked_rig();
        let page = rig.workspace.join("panels/p/page");
        let mut told = |what: &str, change: &dyn Fn()| {
            change();
            assert_eq!(polled(&mut rig, &mut seen), ["panels/p/page"], "{what}");
            assert!(polled(&mut rig, &mut seen).is_empty(), "{what}, once");
        };
        let deep = page.join("js/lib/app.js");
        told("a new page", &|| {
            std::fs::create_dir_all(deep.parent().unwrap()).unwrap();
            std::fs::write(page.join("index.html"), "one").unwrap();
        });
        told("a new file", &|| std::fs::write(&deep, "one").unwrap());
        told("another size", &|| std::fs::write(&deep, "three").unwrap());
        told("a rename", &|| {
            std::fs::rename(&deep, page.join("js/app.js")).unwrap()
        });
        told("a link in a file's place", &|| {
            std::fs::remove_file(page.join("js/app.js")).unwrap();
            std::os::unix::fs::symlink("/etc/hosts", page.join("js/app.js")).unwrap();
        });
        told("no page", &|| std::fs::remove_dir_all(&page).unwrap());
        std::fs::create_dir_all(&page).unwrap();
        polled(&mut rig, &mut seen);
        std::fs::write(page.join(".index.html.swp"), "x").unwrap();
        assert!(polled(&mut rig, &mut seen).is_empty(), "a dot name");
    }

    #[test]
    fn a_page_past_what_a_check_looks_at_keeps_what_was_known() {
        let (mut rig, mut seen) = checked_rig();
        let page = rig.workspace.join("panels/p/page");
        std::fs::create_dir_all(&page).unwrap();
        std::fs::write(page.join("index.html"), "one").unwrap();
        polled(&mut rig, &mut seen);
        let known = seen[&rig.space].folders[0].page;
        assert!(known.is_some());
        for n in 0..PAGE_ENTRIES_MAX {
            std::fs::write(page.join(format!("f{n}")), "").unwrap();
        }
        assert!(polled(&mut rig, &mut seen).is_empty());
        assert_eq!(seen[&rig.space].folders[0].page, known);
    }

    #[test]
    fn the_check_reports_a_panel_folder_replaced_by_rename_as_panels() {
        let (mut rig, mut seen) = checked_rig();
        let panels = rig.workspace.join("panels");
        let fresh = panels.join(".new");
        // Wait out Linux's coarse clock, so `panels/`'s times change.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::create_dir(&fresh).unwrap();
        std::fs::write(fresh.join("panel.json"), "{}").unwrap();
        std::fs::write(fresh.join("content.md"), "new").unwrap();
        assert_eq!(
            polled(&mut rig, &mut seen),
            ["panels/"],
            "a dot folder is not a panel"
        );
        std::fs::rename(panels.join("p"), panels.join(".old")).unwrap();
        std::fs::rename(&fresh, panels.join("p")).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["panels"]);
        assert!(polled(&mut rig, &mut seen).is_empty());

        std::fs::create_dir(panels.join("q")).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["panels"]);
        std::fs::write(panels.join("q/panel.json"), "{}").unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["panels/q/panel.json"]);
        std::fs::remove_dir_all(panels.join("q")).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["panels"]);
    }

    #[test]
    fn the_check_reports_everything_for_another_workspace() {
        let (mut rig, mut seen) = checked_rig();
        let next = rig.workspace.with_file_name(".workspace-next");
        std::fs::create_dir(&next).unwrap();
        std::fs::remove_dir_all(&rig.workspace).unwrap();
        std::fs::rename(&next, &rig.workspace).unwrap();
        let everything = [
            "layout.json",
            "panels",
            "settings.json",
            "plugins.lock.json",
        ];
        assert_eq!(polled(&mut rig, &mut seen), everything);
        std::fs::remove_dir(&rig.workspace).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), everything);
        assert!(polled(&mut rig, &mut seen).is_empty());
    }

    const EVERYTHING: [&str; 4] = [
        "layout.json",
        "panels",
        "settings.json",
        "plugins.lock.json",
    ];

    #[test]
    fn the_check_arms_a_new_workspace_and_reports_it_once_it_is_watched() {
        let mut rig = rig();
        let mut seen = BTreeMap::new();
        assert!(polled(&mut rig, &mut seen).is_empty());
        assert!(!armed(&rig));
        // Writes a file, and marks the moment, just after the watch is set up.
        rig.shared.on_register = Some({
            let (space, changes) = (rig.space.clone(), rig.shared.changes.clone());
            Box::new(move |workspace| {
                std::fs::write(workspace.join("settings.json"), "{}").unwrap();
                let path = "watched".to_string();
                let space = space.clone();
                changes.send(FileChange { space, path }).unwrap();
            })
        });

        std::fs::create_dir(&rig.workspace).unwrap();
        std::fs::write(rig.workspace.join("layout.json"), "{}").unwrap();
        let sent = polled(&mut rig, &mut seen);
        assert!(armed(&rig));
        assert_eq!(
            sent[0], "watched",
            "a read before the watch could miss a change"
        );
        assert_eq!(sent[1..], EVERYTHING);
        // The report covers the file written before it.
        assert!(polled(&mut rig, &mut seen).is_empty());
        std::fs::remove_file(rig.workspace.join("settings.json")).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["settings.json"]);
        assert_eq!(rig.shared.arms.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_check_follows_a_replaced_or_removed_workspace_at_once() {
        let (mut rig, mut seen) = checked_rig();
        let next = rig.workspace.with_file_name(".workspace-next");
        std::fs::create_dir(&next).unwrap();
        std::fs::rename(&rig.workspace, rig.workspace.with_file_name("old")).unwrap();
        std::fs::rename(&next, &rig.workspace).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), EVERYTHING);
        assert_eq!(armed_as(&rig), folder_id(&rig.workspace));
        assert_eq!(rig.shared.arms.load(Ordering::SeqCst), 2);

        std::fs::remove_dir(&rig.workspace).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), EVERYTHING);
        assert!(!armed(&rig));
        assert!(polled(&mut rig, &mut seen).is_empty());
        assert_eq!(registrations(&rig), (0, 0));
    }

    /// Makes `.workspace/` with a `layout.json`.
    fn make(rig: &Rig) {
        std::fs::create_dir(&rig.workspace).unwrap();
        std::fs::write(rig.workspace.join(LAYOUT_FILE), "{}").unwrap();
    }

    /// Made and removed between two checks, so both find nothing. Whichever side notices the
    /// removal reports it, and the other doesn't again.
    #[test]
    fn a_workspace_made_and_removed_between_two_checks_is_reported_once_each_way() {
        for check_first in [false, true] {
            let mut rig = rig();
            let mut seen = BTreeMap::new();
            assert!(polled(&mut rig, &mut seen).is_empty());
            make(&rig);
            assert_eq!(evented(&mut rig, &mut seen), EVERYTHING, "made");
            std::fs::remove_dir_all(&rig.workspace).unwrap();
            let first = if check_first { polled } else { evented };
            let second = if check_first { evented } else { polled };
            assert_eq!(first(&mut rig, &mut seen), EVERYTHING, "{check_first}");
            assert!(!armed(&rig));
            assert_eq!(registrations(&rig), (0, 0), "{check_first}");
            assert!(second(&mut rig, &mut seen).is_empty(), "{check_first}");
            assert!(polled(&mut rig, &mut seen).is_empty(), "{check_first}");
        }
    }

    /// A removal, or a replacement, that an event settled is not reported again by the check
    /// that finds the disk changed since the last one, nor is one before the first check.
    #[test]
    fn a_change_an_event_settled_is_not_reported_again_by_the_check() {
        let (mut rig, mut seen) = checked_rig();
        let next = rig.workspace.with_file_name(".workspace-next");
        std::fs::create_dir(&next).unwrap();
        std::fs::remove_dir_all(&rig.workspace).unwrap();
        std::fs::rename(&next, &rig.workspace).unwrap();
        assert_eq!(evented(&mut rig, &mut seen), EVERYTHING);
        assert!(polled(&mut rig, &mut seen).is_empty(), "replaced");
        // What came after the report is.
        std::fs::write(rig.workspace.join(LAYOUT_FILE), "{}").unwrap();
        assert_eq!(polled(&mut rig, &mut seen), [LAYOUT_FILE]);
        std::fs::remove_dir_all(&rig.workspace).unwrap();
        assert_eq!(evented(&mut rig, &mut seen), EVERYTHING);
        assert!(polled(&mut rig, &mut seen).is_empty(), "removed");

        make(&rig);
        let baseline = look(&rig.space, None, &[]);
        roots_within(&rig.shared)
            .baselines
            .insert(rig.space.clone(), baseline);
        assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        std::fs::remove_dir_all(&rig.workspace).unwrap();
        let mut seen = BTreeMap::new();
        assert_eq!(evented(&mut rig, &mut seen), EVERYTHING);
        assert!(polled(&mut rig, &mut seen).is_empty(), "first check");
    }

    /// Whatever mix of events and checks sees them, many quick cycles leave the watch as the
    /// disk is, with nothing registered twice or left behind, here or in notify.
    #[test]
    fn many_quick_cycles_leave_the_watch_as_the_disk_is() {
        let mut rig = rig();
        let mut seen = BTreeMap::new();
        polled(&mut rig, &mut seen);
        for cycle in 0..24 {
            let look_after = |rig: &mut Rig, seen: &mut _, bits: usize| {
                let mut reported = Vec::new();
                if bits & 1 != 0 {
                    reported.extend(evented(rig, seen));
                }
                if bits & 2 != 0 {
                    reported.extend(polled(rig, seen));
                }
                reported
            };
            make(&rig);
            look_after(&mut rig, &mut seen, cycle);
            let was_armed = armed(&rig);
            std::fs::remove_dir_all(&rig.workspace).unwrap();
            let bits = (cycle >> 2) % 3 + 1;
            let reported = look_after(&mut rig, &mut seen, bits);
            assert!(!armed(&rig), "cycle {cycle}");
            assert_eq!(registrations(&rig), (0, 0), "cycle {cycle}");
            let expected: &[&str] = if was_armed { &EVERYTHING } else { &[] };
            assert_eq!(reported, expected, "cycle {cycle}");
        }
        make(&rig);
        assert_eq!(polled(&mut rig, &mut seen), EVERYTHING);
        assert_eq!(armed_as(&rig), folder_id(&rig.workspace));
        assert_eq!(registrations(&rig).0, 1);
        #[cfg(target_os = "macos")]
        assert_eq!(registrations(&rig).1, 1);
    }

    #[test]
    fn a_disarm_on_a_stale_lookup_leaves_a_newer_watch_alone() {
        let rig = rig();
        make(&rig);
        assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        assert!(!disarm(&rig.shared, &rig.cell, &rig.space, ELSEWHERE));
        assert!(armed(&rig));
        assert_eq!(rig.shared.registered_paths().len(), 1);
        let found = folder_id(&rig.workspace).unwrap();
        assert!(disarm(&rig.shared, &rig.cell, &rig.space, found));
        // The path is still there, and the watch gone all the same.
        assert_eq!(registrations(&rig), (0, 0));
    }

    /// FSEvents watches where a link leads, so each target must be unwatched when the link
    /// leaves it (#467), unless another space leads to it too.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_symlinked_workspace_leaves_no_old_target_watched() {
        let mut rig = rig();
        let mut seen = BTreeMap::new();
        polled(&mut rig, &mut seen);
        for n in 0..5 {
            let target = rig.workspace.with_file_name(format!("target{n}"));
            std::fs::create_dir(&target).unwrap();
            let _ = std::fs::remove_file(&rig.workspace);
            std::os::unix::fs::symlink(&target, &rig.workspace).unwrap();
            assert_eq!(polled(&mut rig, &mut seen), EVERYTHING);
            assert_eq!(armed_as(&rig), folder_id(&target));
            assert_eq!(registrations(&rig), (1, 1), "target {n}");
        }

        let folder = rig.workspace.with_file_name("other");
        std::fs::create_dir(&folder).unwrap();
        let target = rig.workspace.with_file_name("target4");
        std::os::unix::fs::symlink(&target, folder.join(WORKSPACE)).unwrap();
        let other = SpaceId(folder.to_str().unwrap().to_string());
        assert!(roots_within(&rig.shared).add(&other));
        assert!(arm(&rig.shared, &rig.cell, &other).unwrap());
        assert_eq!(registrations(&rig), (2, 1));
        std::fs::remove_file(&rig.workspace).unwrap();
        polled(&mut rig, &mut seen);
        assert_eq!(registrations(&rig), (1, 1), "the other space's");
        std::fs::remove_file(folder.join(WORKSPACE)).unwrap();
        check(&rig.shared, &rig.cell, &mut seen);
        assert_eq!(registrations(&rig), (0, 0));
    }

    #[test]
    fn a_workspace_moved_away_and_back_between_two_checks_is_armed_at_the_next() {
        let (mut rig, mut seen) = checked_rig();
        let found = folder_id(&rig.workspace);
        let away = rig.workspace.with_file_name("away");
        std::fs::rename(&rig.workspace, &away).unwrap();
        // The settle an event asked for finds it gone.
        assert_eq!(evented(&mut rig, &mut seen), EVERYTHING);
        assert!(!armed(&rig));
        std::fs::rename(&away, &rig.workspace).unwrap();
        assert_eq!(folder_id(&rig.workspace), found);

        assert_eq!(polled(&mut rig, &mut seen), EVERYTHING);
        assert!(armed(&rig));
        assert!(polled(&mut rig, &mut seen).is_empty());
        assert_eq!(rig.shared.arms.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_failed_arm_is_not_tried_again_at_every_check() {
        let mut rig = rig();
        let mut seen = BTreeMap::new();
        polled(&mut rig, &mut seen);
        let lookups = Arc::new(AtomicU64::new(0));
        rig.shared.identify = {
            let lookups = Arc::clone(&lookups);
            Box::new(move |path| {
                lookups.fetch_add(1, Ordering::SeqCst);
                folder_id(path)
            })
        };
        // A link to nothing can't be watched.
        let target = rig.workspace.with_file_name("target");
        std::os::unix::fs::symlink(target, &rig.workspace).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), EVERYTHING);
        assert!(rig.shared.arm_error(&rig.space).is_some());
        let tried = lookups.load(Ordering::SeqCst);
        assert!(tried > 0);
        for _ in 0..3 {
            assert!(polled(&mut rig, &mut seen).is_empty());
        }
        assert_eq!(lookups.load(Ordering::SeqCst), tried, "tried again");
    }

    #[test]
    fn a_workspace_that_cannot_be_armed_is_still_checked() {
        let mut rig = rig();
        let mut seen = BTreeMap::new();
        polled(&mut rig, &mut seen);
        // A link to nothing can't be watched.
        let target = rig.workspace.with_file_name("target");
        std::os::unix::fs::symlink(&target, &rig.workspace).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), EVERYTHING);
        assert!(!armed(&rig));
        assert!(rig.shared.arm_error(&rig.space).is_some());

        // Nothing is left to watch with: the files are checked all the same.
        let watcher = rig.cell.lock().unwrap().take();
        std::fs::remove_file(&rig.workspace).unwrap();
        std::fs::create_dir(&rig.workspace).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), EVERYTHING);
        std::fs::write(rig.workspace.join("layout.json"), "{}").unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["layout.json"]);

        // The 30 s check settles it once it can be watched.
        *rig.cell.lock().unwrap() = watcher;
        check(&rig.shared, &rig.cell, &mut BTreeMap::new());
        assert!(armed(&rig));
        assert_eq!(sent(&mut rig.changes), EVERYTHING);
    }

    /// Real events: the notify watcher hands the watcher's handler nothing for a change in the
    /// project outside `.workspace/`, however shallow or deep, and does for one inside. Only
    /// `.workspace/` is registered, so the platform isn't asked for the rest either. The check
    /// never runs on its own here: the watch alone reports the last edit.
    #[test]
    fn a_change_elsewhere_in_the_project_reaches_the_watcher_no_more() {
        let scratch = Scratch::new();
        let project = scratch.0.canonicalize().unwrap();
        let deep = project.join("src/a/b");
        std::fs::create_dir_all(&deep).unwrap();
        let (raw_tx, raw) = mpsc::channel();
        let mut rig = rig_with(Box::new(folder_id));
        *rig.cell.lock().unwrap() = Some(
            notify::recommended_watcher(move |event: notify::Result<Event>| {
                let _ = raw_tx.send(event);
            })
            .unwrap(),
        );
        let space = SpaceId(project.to_str().unwrap().to_string());
        roots_within(&rig.shared).remove(&rig.space);
        assert!(roots_within(&rig.shared).add(&space));
        rig.space = space;
        rig.workspace = project.join(WORKSPACE);
        let mut seen = BTreeMap::new();
        polled(&mut rig, &mut seen);
        std::fs::create_dir(&rig.workspace).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), EVERYTHING);
        assert_eq!(rig.shared.registered_paths(), [rig.workspace.clone()]);

        for n in 0..200 {
            std::fs::write(deep.join(format!("{n}.o")), "x").unwrap();
            std::fs::write(project.join(format!("{n}.txt")), "x").unwrap();
        }
        // Under load FSEvents can drop events and ask for a rescan instead, naming any folder
        // above the watch. That says nothing of what changed, so it proves nothing either way.
        let workspace = rig.workspace.clone();
        let inside = |event: &Event| {
            event.need_rescan() || event.paths.iter().all(|path| path.starts_with(&workspace))
        };
        // Later than all of those, and repeated since FSEvents can be slow.
        let (tx, _requests) = mpsc::channel();
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut round = 0;
        loop {
            assert!(Instant::now() < deadline, "the watch reported nothing");
            round += 1;
            std::fs::write(rig.workspace.join(LAYOUT_FILE), format!("{round}")).unwrap();
            if let Ok(event) = raw.recv_timeout(Duration::from_millis(200)) {
                let event = event.unwrap();
                assert!(inside(&event), "{event:?}");
                if event.need_rescan() {
                    continue;
                }
                handle(&rig.shared, &tx, Ok(event));
                if sent(&mut rig.changes).contains(&LAYOUT_FILE.to_string()) {
                    break;
                }
            }
        }
        for event in raw.try_iter() {
            let event = event.unwrap();
            assert!(inside(&event), "{event:?}");
        }
    }

    #[test]
    fn a_space_compares_its_first_check_with_what_was_found_when_it_was_added() {
        let mut rig = rig();
        std::fs::create_dir(&rig.workspace).unwrap();
        let baseline = look(&rig.space, None, &[]);
        roots_within(&rig.shared).remove(&rig.space);
        assert!(roots_within(&rig.shared).add_spelled(
            &rig.space,
            vec![rig.workspace.clone()],
            Some(baseline)
        ));
        assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        // Written after the space was added and before its first check.
        std::fs::write(rig.workspace.join("layout.json"), "{}").unwrap();
        let mut seen = BTreeMap::new();
        assert_eq!(polled(&mut rig, &mut seen), ["layout.json"]);

        // A space no longer watched isn't checked.
        roots_within(&rig.shared).remove(&rig.space);
        std::fs::write(rig.workspace.join("layout.json"), "{ }").unwrap();
        assert!(polled(&mut rig, &mut seen).is_empty());
    }

    #[test]
    fn the_check_never_looks_through_a_symlink() {
        let (mut rig, mut seen) = checked_rig();
        let panels = rig.workspace.join("panels");
        let outside = rig.workspace.with_file_name("outside");
        std::fs::create_dir_all(outside.join("a")).unwrap();
        std::fs::write(outside.join("content.md"), "one").unwrap();
        std::fs::write(outside.join("a/content.md"), "one").unwrap();

        // A symlinked panel folder is listed, as the daemon lists it as skipped...
        std::os::unix::fs::symlink(&outside, panels.join("link")).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["panels"]);
        // ...but a write behind it is no panel edit.
        std::fs::write(outside.join("content.md"), "two").unwrap();
        assert!(polled(&mut rig, &mut seen).is_empty());
        // Replacing the symlink with a folder is seen. It leaves `panels/`'s inode and size as
        // they were, so only its times tell; Linux takes those from a coarse clock, and a change
        // within the tick of the last one keeps them too. Wait out the tick.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::remove_file(panels.join("link")).unwrap();
        std::fs::create_dir(panels.join("link")).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["panels"]);

        // A symlink in place of `panels/` is looked at, never into.
        std::fs::rename(&panels, rig.workspace.join("panels-old")).unwrap();
        std::os::unix::fs::symlink(&outside, &panels).unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["panels"]);
        std::fs::write(outside.join("a/content.md"), "two").unwrap();
        assert!(polled(&mut rig, &mut seen).is_empty());

        // Nor into a symlink in place of `.workspace/`.
        let workspace = rig.workspace.with_file_name("workspace-real");
        std::fs::rename(&rig.workspace, &workspace).unwrap();
        std::os::unix::fs::symlink(&workspace, &rig.workspace).unwrap();
        assert_eq!(
            polled(&mut rig, &mut seen),
            [
                "layout.json",
                "panels",
                "settings.json",
                "plugins.lock.json"
            ]
        );
        std::fs::write(workspace.join("layout.json"), "{ }").unwrap();
        assert!(polled(&mut rig, &mut seen).is_empty());
    }

    #[test]
    fn a_panel_stays_checked_when_folders_that_sort_before_it_are_added() {
        let mut rig = rig();
        let panels = rig.workspace.join("panels");
        std::fs::create_dir_all(panels.join("z")).unwrap();
        std::fs::write(panels.join("z/content.md"), "one").unwrap();
        assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        let mut seen = BTreeMap::new();
        assert!(polled(&mut rig, &mut seen).is_empty());

        for n in 0..MAX_PANELS {
            std::fs::create_dir(panels.join(format!("a{n:03}"))).unwrap();
        }
        assert_eq!(polled(&mut rig, &mut seen), ["panels"]);
        std::fs::write(panels.join("z/content.md"), "two").unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["panels/z/content.md"]);
        let last = format!("a{:03}", MAX_PANELS - 1);
        std::fs::write(panels.join(&last).join("content.md"), "x").unwrap();
        assert_eq!(
            polled(&mut rig, &mut seen),
            [format!("panels/{last}/content.md")]
        );
    }

    /// The other order: the folders checked before are empty, which the daemon doesn't count
    /// against its panel limit, and a panel is then created past them.
    #[test]
    fn a_panel_created_past_a_hundred_empty_folders_is_checked() {
        let mut rig = rig();
        let panels = rig.workspace.join("panels");
        for n in 0..MAX_PANELS - 1 {
            std::fs::create_dir_all(panels.join(format!("e{n:03}"))).unwrap();
        }
        std::fs::create_dir(panels.join("a000")).unwrap();
        std::fs::write(panels.join("a000/content.md"), "one").unwrap();
        assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        let mut seen = BTreeMap::new();
        assert!(polled(&mut rig, &mut seen).is_empty());
        std::fs::write(panels.join("a000/content.md"), "two").unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["panels/a000/content.md"]);

        std::fs::create_dir(panels.join("z")).unwrap();
        std::fs::write(panels.join("z/content.md"), "one").unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["panels"]);
        std::fs::write(panels.join("z/content.md"), "two").unwrap();
        std::fs::write(panels.join("a000/content.md"), "six").unwrap();
        assert_eq!(
            polled(&mut rig, &mut seen),
            ["panels/a000/content.md", "panels/z/content.md"]
        );
    }

    /// A panel the daemon serves is checked whatever the listing leaves out, as a listing that
    /// stopped at its first entries can leave out any folder.
    #[test]
    fn a_served_panel_the_listing_left_out_is_checked() {
        let mut rig = rig();
        let panels = rig.workspace.join("panels");
        for name in ["a", "z"] {
            std::fs::create_dir_all(panels.join(name)).unwrap();
            std::fs::write(panels.join(name).join("content.md"), "one").unwrap();
        }
        let only_a = |_: &Path| -> Result<Listing, StoreError> {
            Ok(Listing {
                folders: vec!["a".to_string()],
                links: Vec::new(),
                truncated: true,
            })
        };
        let served = ["z".to_string()];
        let paths = |before: &Seen, now: &Seen| -> Vec<String> {
            differences(&rig.space, before, now)
                .into_iter()
                .map(|change| change.path)
                .collect()
        };
        let first = look_with(&rig.space, None, &served, &only_a);
        let names: Vec<&str> = first.folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["a", "z"]);

        std::fs::write(panels.join("z/content.md"), "two").unwrap();
        let edited = look_with(&rig.space, Some(&first), &served, &only_a);
        assert_eq!(paths(&first, &edited), ["panels/z/content.md"]);

        // A served folder that goes is reported, though the listing never showed it.
        std::fs::remove_dir_all(panels.join("z")).unwrap();
        let gone = look_with(&rig.space, Some(&edited), &served, &only_a);
        assert_eq!(paths(&edited, &gone), ["panels"]);

        // Told it through the store, the check covers it too.
        std::fs::create_dir(panels.join("z")).unwrap();
        rig.shared.served.set(&rig.space, &served);
        assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        let mut seen = BTreeMap::new();
        assert!(polled(&mut rig, &mut seen).is_empty());
        std::fs::write(panels.join("z/content.md"), "six").unwrap();
        assert_eq!(polled(&mut rig, &mut seen), ["panels/z/content.md"]);
    }

    /// A folder the daemon starts serving that no listing shows is read again once: its first
    /// stamp would hide an edit made after the daemon read it.
    #[test]
    fn a_folder_first_checked_because_it_is_served_is_read_again_once() {
        let rig = rig();
        let panels = rig.workspace.join("panels");
        for name in ["a", "z"] {
            std::fs::create_dir_all(panels.join(name)).unwrap();
            std::fs::write(panels.join(name).join("content.md"), "one").unwrap();
        }
        let only_a = |_: &Path| -> Result<Listing, StoreError> {
            Ok(Listing {
                folders: vec!["a".to_string()],
                links: Vec::new(),
                truncated: true,
            })
        };
        let paths = |before: &Seen, now: &Seen| -> Vec<String> {
            differences(&rig.space, before, now)
                .into_iter()
                .map(|change| change.path)
                .collect()
        };
        let unserved = look_with(&rig.space, None, &[], &only_a);
        // Edited after the daemon read it and before a check covered it.
        std::fs::write(panels.join("z/content.md"), "two").unwrap();
        let served = ["z".to_string()];
        let covered = look_with(&rig.space, Some(&unserved), &served, &only_a);
        assert_eq!(paths(&unserved, &covered), ["panels/z/panel.json"]);
        let again = look_with(&rig.space, Some(&covered), &served, &only_a);
        assert!(paths(&covered, &again).is_empty(), "only once");
    }

    /// The daemon refuses new panels while `panels/` holds more entries than its listing reads,
    /// so a listing that reads them all again is reported, though it finds the same folders.
    #[test]
    fn a_listing_that_reads_everything_again_is_reported() {
        let rig = rig();
        std::fs::create_dir_all(rig.workspace.join("panels/a")).unwrap();
        let listing = |truncated: bool| {
            move |_: &Path| -> Result<Listing, StoreError> {
                Ok(Listing {
                    folders: vec!["a".to_string()],
                    links: Vec::new(),
                    truncated,
                })
            }
        };
        let paths = |before: &Seen, now: &Seen| -> Vec<String> {
            differences(&rig.space, before, now)
                .into_iter()
                .map(|change| change.path)
                .collect()
        };
        let cut = look_with(&rig.space, None, &[], &listing(true));
        let whole = look_with(&rig.space, None, &[], &listing(false));
        assert_eq!(paths(&cut, &whole), ["panels"]);
        assert_eq!(paths(&whole, &cut), ["panels"]);
        let same = look_with(&rig.space, None, &[], &listing(false));
        assert!(paths(&whole, &same).is_empty());
    }

    /// The daemon lists `panels/` for its own reasons, so it can find it cut short between two
    /// checks that both find it whole (or the other way): the check must still have it listed
    /// again.
    #[test]
    fn a_folder_cut_short_and_whole_again_between_two_checks_is_reported() {
        let (mut rig, mut seen) = checked_rig();
        let panels = rig.workspace.join("panels");
        // With `p`, one entry short of a cut listing.
        for n in 0..PANEL_LIST_MAX - 1 {
            std::fs::write(panels.join(format!("f{n:03}")), "").unwrap();
        }
        polled(&mut rig, &mut seen);

        // Linux takes a folder's times from a coarse clock, and a change within the tick of the
        // last one keeps them. Wait out the tick.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(panels.join("last"), "").unwrap();
        assert!(
            list_panels(&panels).unwrap().truncated,
            "as the daemon reads it"
        );
        std::fs::remove_file(panels.join("last")).unwrap();

        assert_eq!(polled(&mut rig, &mut seen), ["panels/"]);
        assert!(polled(&mut rig, &mut seen).is_empty(), "only once");
    }

    #[test]
    fn a_listing_that_failed_is_tried_again_at_the_next_check() {
        let (rig, _) = checked_rig();
        let failing = |_: &Path| -> Result<Listing, StoreError> {
            Err(StoreError::Unavailable("injected".to_string()))
        };
        let paths = |before: &Seen, now: &Seen| -> Vec<String> {
            differences(&rig.space, before, now)
                .into_iter()
                .map(|change| change.path)
                .collect()
        };
        let content = rig.workspace.join("panels/p/content.md");

        // A first listing that fails is tried again, with `panels/` unchanged since.
        let failed = look_with(&rig.space, None, &[], &failing);
        assert!(!failed.listed);
        let listed = look(&rig.space, Some(&failed), &[]);
        assert_eq!(paths(&failed, &listed), ["panels"]);
        std::fs::write(&content, "two").unwrap();
        let edited = look(&rig.space, Some(&listed), &[]);
        assert_eq!(paths(&listed, &edited), ["panels/p/content.md"]);

        // A listing that fails after one that succeeded keeps what that one found, reports
        // no `panels` for it, and is tried again.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::create_dir(rig.workspace.join("panels/q")).unwrap();
        let failed = look_with(&rig.space, Some(&edited), &[], &failing);
        assert_eq!(paths(&edited, &failed), ["panels/"]);
        std::fs::write(&content, "six").unwrap();
        let listed = look(&rig.space, Some(&failed), &[]);
        assert_eq!(paths(&failed, &listed), ["panels"]);
        std::fs::write(&content, "ten").unwrap();
        let edited = look(&rig.space, Some(&listed), &[]);
        assert_eq!(paths(&listed, &edited), ["panels/p/content.md"]);
    }

    /// A stand-in for [`folder_id`] that, while closed, blocks every lookup until opened, and
    /// can be told what to answer.
    #[derive(Clone, Default)]
    struct Gate(Arc<(Mutex<GateState>, std::sync::Condvar)>);

    #[derive(Default)]
    struct GateState {
        closed: bool,
        /// Lookups that found the gate closed.
        entered: usize,
        /// The answer to give instead of [`folder_id`]'s.
        answer: Option<Option<FolderId>>,
    }

    impl Gate {
        fn state(&self) -> MutexGuard<'_, GateState> {
            self.0 .0.lock().unwrap()
        }

        fn identify(&self) -> Identify {
            let gate = self.clone();
            Box::new(move |path| {
                let (lock, wake) = &*gate.0;
                let mut state = lock.lock().unwrap();
                if state.closed {
                    state.entered += 1;
                    wake.notify_all();
                    while state.closed {
                        state = wake.wait(state).unwrap();
                    }
                }
                match state.answer {
                    Some(answer) => answer,
                    None => {
                        drop(state);
                        folder_id(path)
                    }
                }
            })
        }

        fn close(&self) {
            self.state().closed = true;
        }

        fn answer(&self, answer: Option<FolderId>) {
            self.state().answer = Some(answer);
        }

        fn open(&self) {
            self.state().closed = false;
            self.0 .1.notify_all();
        }

        /// Waits until a lookup is blocked on the closed gate.
        fn wait_entered(&self) {
            let (lock, wake) = &*self.0;
            let (state, timeout) = wake
                .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(10), |state| {
                    state.entered == 0
                })
                .unwrap();
            assert!(
                !timeout.timed_out() && state.entered > 0,
                "no lookup started"
            );
        }
    }

    /// Opens the gate when dropped, so a failing test never leaves a lookup blocked.
    struct OpenOnDrop<'a>(&'a Gate);

    impl Drop for OpenOnDrop<'_> {
        fn drop(&mut self) {
            self.0.open();
        }
    }

    /// The roots' lock, or a failure if it stays held: a lookup must never run under it.
    fn roots_within(shared: &Shared) -> MutexGuard<'_, WatchRoots> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(roots) = shared.roots.try_lock() {
                return roots;
            }
            assert!(
                Instant::now() < deadline,
                "the roots were held during a lookup"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A folder identity no real folder has.
    const ELSEWHERE: FolderId = (u64::MAX, u64::MAX);

    fn set_armed(rig: &Rig, armed: Option<FolderId>) {
        let mut roots = roots_within(&rig.shared);
        let watched = roots
            .spaces
            .iter_mut()
            .find(|watched| watched.space == rig.space)
            .unwrap();
        watched.armed = armed;
    }

    fn armed_as(rig: &Rig) -> Option<FolderId> {
        rig.shared
            .armed_state(&rig.space)
            .and_then(|(_, armed)| armed)
    }

    #[test]
    fn a_blocked_folder_lookup_never_holds_up_the_handler() {
        let gate = Gate::default();
        let mut rig = rig_with(gate.identify());
        std::fs::create_dir(&rig.workspace).unwrap();
        assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        let (tx, requests) = mpsc::channel();
        gate.close();
        std::thread::scope(|scope| {
            let _open = OpenOnDrop(&gate);
            let settling = scope.spawn(|| settle(&rig.shared, &rig.cell, &rig.space));
            gate.wait_entered();
            // The lookup is stuck; events must still be handled.
            let (done, handled) = mpsc::channel();
            let (shared, tx) = (&rig.shared, &tx);
            let event = Event::new(EventKind::Modify(ModifyKind::Any))
                .add_path(rig.workspace.join(LAYOUT_FILE));
            scope.spawn(move || {
                handle(shared, tx, Ok(event));
                done.send(()).unwrap();
            });
            let progressed = handled.recv_timeout(Duration::from_secs(10)).is_ok();
            gate.open();
            assert!(progressed, "the handler waited on a folder lookup");
            assert!(!settling.join().unwrap().changed());
        });
        assert_eq!(sent(&mut rig.changes), ["layout.json"]);
        assert!(requested(&requests).is_empty());
        assert!(armed(&rig));
    }

    #[test]
    fn a_space_rearmed_during_the_lookup_is_read_again() {
        let gate = Gate::default();
        let mut rig = rig_with(gate.identify());
        std::fs::create_dir(&rig.workspace).unwrap();
        assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        // The lookup will report another folder, and while it runs the space is armed on that
        // folder. The stale answer must not disarm and arm it again.
        gate.answer(Some(ELSEWHERE));
        gate.close();
        std::thread::scope(|scope| {
            let _open = OpenOnDrop(&gate);
            let settling = scope.spawn(|| settle(&rig.shared, &rig.cell, &rig.space));
            gate.wait_entered();
            set_armed(&rig, Some(ELSEWHERE));
            gate.open();
            assert!(
                !settling.join().unwrap().changed(),
                "armed again on a stale lookup"
            );
        });
        assert_eq!(armed_as(&rig), Some(ELSEWHERE));
        assert_eq!(rig.shared.arms.load(Ordering::SeqCst), 1);
        assert!(sent(&mut rig.changes).is_empty());
        assert_eq!(rig.shared.registered_paths().len(), 1);
    }

    #[test]
    fn a_space_disarmed_or_dropped_during_the_lookup_is_left_as_it_became() {
        let gate = Gate::default();
        let mut rig = rig_with(gate.identify());
        std::fs::create_dir(&rig.workspace).unwrap();
        assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
        let armed = armed_as(&rig);

        // Disarmed meanwhile, and the folder now gone: read again, nothing to arm.
        gate.answer(Some(ELSEWHERE));
        gate.close();
        std::thread::scope(|scope| {
            let _open = OpenOnDrop(&gate);
            let settling = scope.spawn(|| settle(&rig.shared, &rig.cell, &rig.space));
            gate.wait_entered();
            set_armed(&rig, None);
            gate.answer(None);
            gate.open();
            assert!(!settling.join().unwrap().changed());
        });
        assert_eq!(armed_as(&rig), None);
        assert_eq!(rig.shared.arms.load(Ordering::SeqCst), 1);

        // No longer watched meanwhile: the lookup's answer is dropped.
        set_armed(&rig, armed);
        gate.state().entered = 0;
        gate.answer(Some(ELSEWHERE));
        gate.close();
        std::thread::scope(|scope| {
            let _open = OpenOnDrop(&gate);
            let settling = scope.spawn(|| settle(&rig.shared, &rig.cell, &rig.space));
            gate.wait_entered();
            roots_within(&rig.shared).remove(&rig.space);
            gate.open();
            assert!(!settling.join().unwrap().changed());
        });
        assert!(rig.shared.armed_state(&rig.space).is_none());
        assert_eq!(rig.shared.arms.load(Ordering::SeqCst), 1);
        assert!(sent(&mut rig.changes).is_empty());
    }

    /// A [`SpaceWatcher`] with no re-arm thread, so a test runs each check itself, and a
    /// `.workspace/` that holds `layout.json` and the panel `p`, not watched yet.
    struct Idle {
        watcher: SpaceWatcher,
        changes: UnboundedReceiver<FileChange>,
        seen: BTreeMap<SpaceId, Seen>,
        space: SpaceId,
        workspace: PathBuf,
        _scratch: Scratch,
    }

    /// `on_event` is run on notify's own thread for each event, with the watcher's roots.
    fn idle(identify: Identify, on_event: impl Fn(&Shared) + Send + 'static) -> Idle {
        let scratch = Scratch::new();
        let space = SpaceId(scratch.0.to_str().unwrap().to_string());
        let workspace = scratch.0.join(WORKSPACE);
        std::fs::create_dir_all(workspace.join("panels/p")).unwrap();
        std::fs::write(workspace.join("panels/p/panel.json"), "{}").unwrap();
        std::fs::write(workspace.join(LAYOUT_FILE), "0").unwrap();
        let (tx, changes) = unbounded_channel();
        let shared = Arc::new(Shared {
            roots: Mutex::new(WatchRoots::new()),
            identify,
            served: ServedPanels::default(),
            used: FoldersUsed::default(),
            changes: tx,
            arms: AtomicU64::new(0),
            registered: Mutex::new(Vec::new()),
            on_register: None,
            on_refusal: None,
        });
        let handler = Arc::clone(&shared);
        let notify = notify::recommended_watcher(move |_: notify::Result<Event>| {
            on_event(&handler);
        })
        .unwrap();
        Idle {
            watcher: SpaceWatcher {
                shared,
                watcher: Arc::new(Mutex::new(Some(notify))),
                check: true,
            },
            changes,
            seen: BTreeMap::new(),
            space,
            workspace,
            _scratch: scratch,
        }
    }

    impl Idle {
        fn polled(&mut self) -> Vec<String> {
            poll(&self.watcher.shared, &self.watcher.watcher, &mut self.seen);
            sent(&mut self.changes)
        }

        /// What the daemon thinks is registered, and what notify really watches.
        fn registrations(&self) -> (usize, usize) {
            let cell = self.watcher.watcher.lock().unwrap();
            let watched = cell.as_ref().unwrap().watched_paths().unwrap();
            (self.watcher.watched_paths().len(), watched.len())
        }
    }

    /// The caller reads the space once it is watched again, so what changed before that is not
    /// reported, and anything after it is, though the disk is then as it was at the last check
    /// before the stop.
    #[test]
    fn a_space_watched_again_reports_what_changes_from_then_on() {
        // Stopped after its first check, and before it.
        for checked in [true, false] {
            let mut idle = idle(Box::new(folder_id), |_| {});
            let space = idle.space.clone();
            let panels = idle.workspace.join("panels");
            std::fs::remove_dir_all(&panels).unwrap();
            idle.watcher.watch(&space).unwrap();
            if checked {
                assert!(idle.polled().is_empty());
            }
            idle.watcher.unwatch(&space);
            assert!(!idle.watcher.is_armed(&space));
            assert_eq!(idle.registrations(), (0, 0));
            std::fs::create_dir_all(panels.join("new")).unwrap();
            std::fs::write(idle.workspace.join(LAYOUT_FILE), "one").unwrap();
            assert!(idle.polled().is_empty(), "checked while unwatched");

            idle.watcher.watch(&space).unwrap();
            assert!(idle.watcher.is_armed(&space));
            std::fs::remove_dir_all(&panels).unwrap();
            assert_eq!(idle.polled(), ["panels"], "checked: {checked}");
            assert!(idle.polled().is_empty(), "reported twice");

            idle.watcher.unwatch(&space);
            std::fs::remove_dir_all(&idle.workspace).unwrap();
            idle.watcher.watch(&space).unwrap();
            assert!(!idle.watcher.is_armed(&space));
            assert!(idle.polled().is_empty(), "gone before it was watched");
        }
    }

    /// Each check drops the notes of every space, watched or not: a `.workspace/` read while its
    /// space wasn't watched and gone since causes no report when the space is watched again, as
    /// its caller reads it then.
    #[test]
    fn a_check_drops_the_notes_of_a_space_that_is_not_watched() {
        let mut idle = idle(Box::new(folder_id), |_| {});
        let space = idle.space.clone();
        idle.watcher.watch(&space).unwrap();
        assert!(idle.polled().is_empty());
        idle.watcher.unwatch(&space);
        drop(idle.watcher.shared.used.start(&space));
        std::fs::remove_dir_all(&idle.workspace).unwrap();
        assert!(idle.polled().is_empty(), "checked while unwatched");
        assert!(idle.watcher.shared.used.lock().is_empty());

        idle.watcher.watch(&space).unwrap();
        assert!(idle.polled().is_empty(), "reported on the return");
    }

    /// notify refuses a missing folder, and the folder appears before the refusal is looked
    /// into: it is there to be watched, so that is no failure.
    #[test]
    fn a_workspace_that_appears_while_it_is_refused_is_watched() {
        // notify names it missing in two ways: the second when it goes between two lookups.
        let gone_midway = || notify::Error::io(std::io::Error::from(std::io::ErrorKind::NotFound));
        for midway in [false, true] {
            let mut rig = rig();
            rig.shared.on_refusal = Some(Box::new(move |workspace, error| {
                let _ = std::fs::create_dir(workspace);
                if midway {
                    gone_midway()
                } else {
                    error
                }
            }));
            assert!(arm(&rig.shared, &rig.cell, &rig.space).unwrap());
            assert!(armed(&rig));
            assert_eq!(registrations(&rig), (1, 1));
        }

        // A link that leads nowhere is there too, but notify can't watch it.
        let mut rig = rig_with(Box::new(folder_id));
        rig.shared.on_refusal = Some(Box::new(|link, error| {
            let _ = std::os::unix::fs::symlink("nowhere", link);
            error
        }));
        assert!(
            arm(&rig.shared, &rig.cell, &rig.space).is_err(),
            "the dead link was taken as watched"
        );
        assert!(rig.shared.arm_error(&rig.space).is_some());
    }

    #[test]
    fn an_unwatch_during_an_arm_leaves_nothing_registered() {
        let gate = Gate::default();
        let mut idle = idle(gate.identify(), |_| {});
        let space = idle.space.clone();
        gate.close();
        std::thread::scope(|scope| {
            let _open = OpenOnDrop(&gate);
            let watcher = &idle.watcher;
            let arming = scope.spawn(|| watcher.watch(&space));
            gate.wait_entered();
            let (done, unwatched) = mpsc::channel();
            let unwatching = &space;
            scope.spawn(move || {
                watcher.unwatch(unwatching);
                done.send(()).unwrap();
            });
            assert!(
                unwatched.recv_timeout(Duration::from_millis(100)).is_err(),
                "the unwatch overtook the arm"
            );
            gate.open();
            arming.join().unwrap().unwrap();
            unwatched.recv_timeout(Duration::from_secs(10)).unwrap();
        });
        assert_eq!(idle.watcher.arms(), 1);
        assert!(!idle.watcher.is_armed(&space));
        assert_eq!(idle.registrations(), (0, 0));
        assert!(idle.polled().is_empty());
    }

    /// The re-arm thread looks a folder up with nothing held, so a space can go meanwhile.
    #[test]
    fn a_settle_of_a_space_unwatched_meanwhile_arms_nothing() {
        let gate = Gate::default();
        let idle = idle(gate.identify(), |_| {});
        let space = idle.space.clone();
        idle.watcher.watch(&space).unwrap();
        gate.answer(Some(ELSEWHERE));
        gate.close();
        std::thread::scope(|scope| {
            let _open = OpenOnDrop(&gate);
            let watcher = &idle.watcher;
            let settling = scope.spawn(|| settle(&watcher.shared, &watcher.watcher, &space));
            gate.wait_entered();
            watcher.unwatch(&space);
            gate.open();
            assert!(!settling.join().unwrap().changed());
        });
        assert_eq!(idle.watcher.arms(), 1);
        assert_eq!(idle.registrations(), (0, 0));
    }

    /// On macOS notify's `unwatch` waits for the thread that runs the event handler, and the
    /// handler takes the roots: an unwatch that held them would never return. The threads here
    /// are left behind when it doesn't, so the test fails instead of hanging.
    #[test]
    fn an_unwatch_lets_a_running_event_handler_finish() {
        let (entered_tx, entered) = mpsc::channel();
        let (go, release) = mpsc::channel::<()>();
        let (handled_tx, handled) = mpsc::channel();
        let idle = idle(Box::new(folder_id), move |shared| {
            let _ = entered_tx.send(());
            // Later events, once the test let go of the first, find the sender gone.
            let _ = release.recv();
            drop(shared.roots());
            let _ = handled_tx.send(());
        });
        idle.watcher.watch(&idle.space).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut round = 0;
        while entered.recv_timeout(Duration::from_millis(200)).is_err() {
            assert!(Instant::now() < deadline, "no event arrived");
            round += 1;
            std::fs::write(idle.workspace.join(LAYOUT_FILE), format!("{round}")).unwrap();
        }
        // The handler is in the middle of an event.
        let idle = Arc::new(idle);
        let (done, unwatched) = mpsc::channel();
        let unwatching = Arc::clone(&idle);
        std::thread::spawn(move || {
            unwatching.watcher.unwatch(&unwatching.space);
            let _ = done.send(());
        });
        while idle.watcher.watcher.try_lock().is_ok() && unwatched.try_recv().is_err() {
            assert!(Instant::now() < deadline, "the unwatch never began");
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(100));
        drop(go);
        let finished = handled.recv_timeout(Duration::from_secs(10)).is_ok();
        if !finished {
            // Its watcher can't be dropped either: that waits for the same thread.
            std::mem::forget(idle);
            panic!("the event handler waited on the unwatch");
        }
        while idle.watcher.watcher.try_lock().is_err() {
            assert!(Instant::now() < deadline, "the unwatch never returned");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(idle.registrations(), (0, 0));
    }

    #[test]
    fn the_identity_recorded_is_the_folder_notify_watched() {
        // The folder is absent when first looked up, appears (A) before the watch is set up,
        // and is replaced (by B) before it is looked up again: notify watches A. Recording B
        // would leave A's watch in place for good, since B is what's on disk.
        let lookups = Arc::new(Mutex::new(0));
        let identify: Identify = {
            let lookups = Arc::clone(&lookups);
            Box::new(move |path| {
                let mut lookups = lookups.lock().unwrap();
                *lookups += 1;
                match *lookups {
                    1 => {
                        std::fs::create_dir(path).unwrap();
                        None
                    }
                    2 => {
                        let next = path.with_file_name(".workspace-next");
                        std::fs::create_dir(&next).unwrap();
                        std::fs::remove_dir(path).unwrap();
                        std::fs::rename(&next, path).unwrap();
                        folder_id(path)
                    }
                    _ => folder_id(path),
                }
            })
        };
        let watched = Arc::new(Mutex::new(Vec::new()));
        let mut rig = rig_with(identify);
        rig.shared.on_register = Some({
            let watched = Arc::clone(&watched);
            Box::new(move |path| watched.lock().unwrap().push(folder_id(path).unwrap()))
        });

        let armed = arm(&rig.shared, &rig.cell, &rig.space).unwrap();
        let watched = watched.lock().unwrap().clone();
        let a = watched[0];
        let b = folder_id(&rig.workspace).unwrap();
        assert_ne!(a, b, "the folder was not replaced");
        // The watch was set up again on B, and B is what is recorded.
        assert!(armed);
        assert_eq!(watched, [a, b]);
        assert_eq!(armed_as(&rig), Some(b));
        assert_eq!(rig.shared.registered_paths().len(), 1, "registered twice");
        assert_eq!(sent(&mut rig.changes), Vec::<String>::new());
    }
}
