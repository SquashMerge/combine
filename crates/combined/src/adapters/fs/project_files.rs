//! The project files that panels follow (#380): a read confined to the project, a check of every
//! followed file twice a second, and a listing of the project's Markdown files. Nothing here
//! writes, renames or removes a file.
//!
//! A read finds where the path leads, checks that, and opens exactly that place: a link put there
//! in between isn't followed. The git adapter opens the files git lists in the same way, with
//! code of its own, since adapters don't call each other.
//!
//! A change is found by a stat, not by FSEvents, which has reported minutes late (#320, #329).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use futures::stream::{self, BoxStream, StreamExt};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use super::file_store::{content_hash, read_opened, Bounded};
use super::file_watch::Stamp;
use crate::model::{json_len, names_git, FollowedPath, SpaceId, FOLLOWED_PATH_MAX_BYTES};
use crate::ports::{
    FileList, FileProblem, FollowedChange, FollowedText, ProjectFiles, FILE_LIST_ENTRIES_MAX,
    FILE_LIST_MAX, FILE_LIST_MAX_BYTES,
};

/// How often the followed files are checked.
const FOLLOW_CHECK: Duration = Duration::from_millis(500);

/// The folders a listing leaves out by name, besides those starting with `.`.
const UNLISTED_FOLDERS: [&str; 2] = ["node_modules", "target"];

#[derive(Default)]
struct Followed {
    paths: BTreeMap<SpaceId, BTreeSet<FollowedPath>>,
    /// The files followed since the last check that weren't before: the next check reports them,
    /// whatever it knows of them from an earlier follow.
    joined: BTreeSet<(SpaceId, FollowedPath)>,
    ended: bool,
}

/// The followed set, shared with the thread that checks it. The lock is never held during file
/// work.
#[derive(Default)]
struct Shared {
    followed: Mutex<Followed>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Followed> {
        self.followed.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Project files on the real file system.
pub struct FsProjectFiles {
    shared: Arc<Shared>,
    changes: Mutex<Option<UnboundedReceiver<FollowedChange>>>,
}

impl FsProjectFiles {
    /// Starts the thread that checks the followed files. It ends when this is dropped.
    pub fn start() -> io::Result<FsProjectFiles> {
        let shared = Arc::new(Shared::default());
        let (sender, receiver) = mpsc::unbounded_channel();
        let checked = Arc::clone(&shared);
        thread::Builder::new()
            .name("followed-files".to_owned())
            .spawn(move || check_loop(&checked, &sender))?;
        Ok(FsProjectFiles {
            shared,
            changes: Mutex::new(Some(receiver)),
        })
    }
}

impl Drop for FsProjectFiles {
    fn drop(&mut self) {
        self.shared.lock().ended = true;
        self.shared.changed.notify_all();
    }
}

/// Stats every followed file each [`FOLLOW_CHECK`] and reports those that differ from the check
/// before, and those that joined since. Sleeps while nothing is followed.
fn check_loop(shared: &Shared, changes: &UnboundedSender<FollowedChange>) {
    let mut seen: BTreeMap<(SpaceId, FollowedPath), Stamp> = BTreeMap::new();
    loop {
        let (followed, joined) = {
            let mut followed = shared
                .changed
                .wait_while(shared.lock(), |followed| {
                    !followed.ended && followed.paths.is_empty()
                })
                .unwrap_or_else(PoisonError::into_inner);
            if followed.ended {
                return;
            }
            (followed.paths.clone(), std::mem::take(&mut followed.joined))
        };
        let mut before = std::mem::take(&mut seen);
        before.retain(|key, _| !joined.contains(key));
        for (space, paths) in followed {
            for path in paths {
                let stamp = Stamp::follow(&Path::new(&space.0).join(path.as_str()));
                let key = (space.clone(), path);
                if before.remove(&key).as_ref() != Some(&stamp) {
                    let change = FollowedChange {
                        space: key.0.clone(),
                        path: key.1.clone(),
                    };
                    if changes.send(change).is_err() {
                        return;
                    }
                }
                seen.insert(key, stamp);
            }
        }
        let (followed, _) = shared
            .changed
            .wait_timeout_while(shared.lock(), FOLLOW_CHECK, |followed| !followed.ended)
            .unwrap_or_else(PoisonError::into_inner);
        if followed.ended {
            return;
        }
    }
}

/// The project's folder with links followed.
fn project_folder(space: &SpaceId) -> Result<PathBuf, String> {
    let folder = Path::new(&space.0);
    if !folder.is_absolute() {
        return Err("the project's folder isn't an absolute path".to_owned());
    }
    std::fs::canonicalize(folder).map_err(|error| format!("the project's folder: {error}"))
}

fn problem_of(error: &io::Error) -> FileProblem {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => FileProblem::Missing,
        _ => FileProblem::Unreadable(error.to_string()),
    }
}

/// Where `path` leads with links followed, when that is inside `root`, itself with links
/// followed, and not in a `.git` folder.
fn resolve(root: &Path, path: &FollowedPath) -> Result<PathBuf, FileProblem> {
    let target =
        std::fs::canonicalize(root.join(path.as_str())).map_err(|error| problem_of(&error))?;
    let inside = target
        .strip_prefix(root)
        .map_err(|_| FileProblem::Outside)?;
    let in_git = inside.components().any(|part| match part {
        Component::Normal(name) => names_git(name.as_encoded_bytes()),
        _ => false,
    });
    if in_git {
        return Err(FileProblem::InsideGit);
    }
    Ok(target)
}

/// Opens `target`, a path without links, and follows none that was put in any part of it since.
fn open_unlinked(target: &Path) -> io::Result<File> {
    #[cfg(target_os = "macos")]
    const UNLINKED: i32 = libc::O_NOFOLLOW_ANY;
    #[cfg(not(target_os = "macos"))]
    const UNLINKED: i32 = libc::O_NOFOLLOW;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | UNLINKED)
        .open(target)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        // The flag covers the last part only, so ask where the open file is. One that a save
        // has replaced since has a note after its path.
        let opened = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        let mut replaced = target.as_os_str().to_owned();
        replaced.push(" (deleted)");
        if opened != target && opened.as_os_str() != replaced {
            return Err(io::Error::other("a folder on the way was replaced"));
        }
    }
    Ok(file)
}

/// Reads `target`, a path without links, as [`read_opened`] does.
fn read_unlinked(target: &Path, max_bytes: usize) -> io::Result<Bounded> {
    if !std::fs::symlink_metadata(target)?.is_file() {
        return Ok(Bounded::NotRegular);
    }
    read_opened(open_unlinked(target)?, max_bytes)
}

impl ProjectFiles for FsProjectFiles {
    fn read(
        &self,
        space: &SpaceId,
        path: &FollowedPath,
        max_bytes: usize,
    ) -> Result<FollowedText, FileProblem> {
        let root = project_folder(space).map_err(FileProblem::Unreadable)?;
        let target = resolve(&root, path)?;
        match read_unlinked(&target, max_bytes).map_err(|error| problem_of(&error))? {
            Bounded::Bytes(bytes) => {
                let hash = content_hash(&bytes);
                let text = String::from_utf8(bytes).map_err(|_| FileProblem::InvalidUtf8)?;
                Ok(FollowedText { text, hash })
            }
            Bounded::TooLarge(_) => Err(FileProblem::TooLarge { max_bytes }),
            Bounded::NotRegular => Err(FileProblem::NotRegular),
        }
    }

    fn same_file(
        &self,
        space: &SpaceId,
        path: &FollowedPath,
        among: &[FollowedPath],
    ) -> Option<FollowedPath> {
        let root = project_folder(space).ok()?;
        let target = resolve(&root, path).ok()?;
        let same = |other: &&FollowedPath| resolve(&root, other).is_ok_and(|to| to == target);
        among.iter().find(same).cloned()
    }

    fn follow(&self, space: &SpaceId, paths: &[FollowedPath]) {
        let mut followed = self.shared.lock();
        let before = followed.paths.remove(space).unwrap_or_default();
        let paths: BTreeSet<FollowedPath> = paths.iter().cloned().collect();
        let joined = paths.difference(&before).cloned();
        followed
            .joined
            .extend(joined.map(|path| (space.clone(), path)));
        if !paths.is_empty() {
            followed.paths.insert(space.clone(), paths);
        }
        self.shared.changed.notify_all();
    }

    fn changes(&self) -> BoxStream<'static, FollowedChange> {
        let receiver = self
            .changes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match receiver {
            Some(receiver) => stream::unfold(receiver, |mut receiver| async move {
                receiver.recv().await.map(|change| (change, receiver))
            })
            .boxed(),
            None => stream::empty().boxed(),
        }
    }

    fn list_markdown(&self, space: &SpaceId) -> Result<FileList, String> {
        list_within(space, &LIST_BOUNDS)
    }
}

struct ListBounds {
    files: usize,
    entries: usize,
    bytes: usize,
}

const LIST_BOUNDS: ListBounds = ListBounds {
    files: FILE_LIST_MAX,
    entries: FILE_LIST_ENTRIES_MAX,
    bytes: FILE_LIST_MAX_BYTES,
};

/// Lists one level of folders after another, so the bounds leave out the deepest files.
fn list_within(space: &SpaceId, bounds: &ListBounds) -> Result<FileList, String> {
    let root = project_folder(space)?;
    let mut list = FileList {
        paths: Vec::new(),
        truncated: false,
    };
    let mut entries_left = bounds.entries;
    let mut bytes_left = bounds.bytes;
    // The folders of the level, as paths in the project: the project's own is the empty path.
    let mut level = vec![String::new()];
    while !level.is_empty() && !list.truncated {
        let mut files = Vec::new();
        let mut deeper = Vec::new();
        for folder in &level {
            let read = match std::fs::read_dir(root.join(folder)) {
                Ok(read) => read,
                Err(error) if folder.is_empty() => {
                    return Err(format!("the project's folder: {error}"));
                }
                Err(_) => continue,
            };
            for entry in read {
                if entries_left == 0 {
                    list.truncated = true;
                    break;
                }
                entries_left -= 1;
                let Ok(entry) = entry else { continue };
                let name = entry.file_name();
                let Some(name) = name.to_str().filter(|name| !name.starts_with('.')) else {
                    continue;
                };
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let path = match folder.as_str() {
                    "" => name.to_owned(),
                    folder => format!("{folder}/{name}"),
                };
                if kind.is_dir() {
                    let listed = !UNLISTED_FOLDERS.contains(&name);
                    // The shortest file in it adds `/a.md`.
                    let holds_paths = path.len() + 5 <= FOLLOWED_PATH_MAX_BYTES
                        && !name.chars().any(char::is_control);
                    if listed && holds_paths {
                        deeper.push(path);
                    }
                    continue;
                }
                let Ok(path) = FollowedPath::parse(&path) else {
                    continue;
                };
                // A link is listed when it can be opened: it leads to a file in the project.
                let opens = kind.is_file()
                    || (kind.is_symlink()
                        && resolve(&root, &path).is_ok_and(|target| target.is_file()));
                if opens {
                    files.push(path);
                }
            }
            if list.truncated {
                break;
            }
        }
        files.sort();
        for path in files {
            let bytes = json_len(path.as_str()) + 3;
            if list.paths.len() == bounds.files || bytes > bytes_left {
                list.truncated = true;
                break;
            }
            bytes_left -= bytes;
            list.paths.push(path);
        }
        deeper.sort();
        level = deeper;
    }
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: ListBounds = ListBounds {
        files: 100,
        entries: 100,
        bytes: 1_000,
    };

    #[test]
    fn a_link_put_on_the_checked_path_is_not_followed() {
        let base = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("combine-swap-{}", std::process::id()));
        for folder in ["docs", "outside"] {
            std::fs::create_dir_all(base.join(folder)).unwrap();
            std::fs::write(base.join(folder).join("a.md"), folder).unwrap();
        }
        let target = base.join("docs/a.md");
        let before = read_unlinked(&target, 100);
        std::fs::remove_dir_all(base.join("docs")).unwrap();
        std::os::unix::fs::symlink(base.join("outside"), base.join("docs")).unwrap();
        let after = read_unlinked(&target, 100);
        std::fs::remove_dir_all(&base).unwrap();
        assert!(matches!(before, Ok(Bounded::Bytes(bytes)) if bytes == b"docs"));
        assert!(after.is_err());
    }

    #[test]
    fn a_folder_no_listed_file_can_be_in_costs_no_entries() {
        let root = std::env::temp_dir().join(format!("combine-skip-{}", std::process::id()));
        std::fs::create_dir_all(root.join("tab\there")).unwrap();
        for at in 0..5 {
            std::fs::write(root.join(format!("tab\there/{at}.md")), "").unwrap();
        }
        let space = SpaceId(root.to_str().unwrap().to_owned());
        // The folder itself is the one entry looked at.
        let list = list_within(&space, &ListBounds { entries: 1, ..WIDE }).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!((list.paths.len(), list.truncated), (0, false));
    }

    #[test]
    fn each_bound_cuts_the_deepest_files() {
        let root = std::env::temp_dir().join(format!("combine-list-{}", std::process::id()));
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        for path in ["a.md", "b.md", "sub/c.md", "sub/deep/d.md"] {
            std::fs::write(root.join(path), "").unwrap();
        }
        let space = SpaceId(root.to_str().unwrap().to_owned());
        let listed = |bounds: ListBounds| {
            let list = list_within(&space, &bounds).unwrap();
            (list.paths.len(), list.truncated)
        };
        // Four files and two folders, whose paths take 7, 7, 11 and 16 bytes.
        let answers = [
            listed(ListBounds { files: 4, ..WIDE }),
            listed(ListBounds { files: 3, ..WIDE }),
            listed(ListBounds { entries: 6, ..WIDE }),
            listed(ListBounds { entries: 5, ..WIDE }),
            listed(ListBounds { bytes: 41, ..WIDE }),
            listed(ListBounds { bytes: 40, ..WIDE }),
        ];
        std::fs::remove_dir_all(&root).unwrap();
        let (whole, cut) = ((4, false), (3, true));
        assert_eq!(answers, [whole, cut, whole, cut, whole, cut]);
    }
}
