//! The worktrees of a repository, as git lists them now, and the way into one of them. A folder
//! counts as one only while its own `.git` leads back to the repository that lists it.

use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use super::parse::{is_id, lossy, Diff};
use super::process::{End, Limit};
use super::program::{os, Private};
use super::{failed, halted, index, GitLocalChanges, Repository};
use crate::model::{
    BaseName, ChangesCount, ChangesError, ChangesTarget, LetIn, Worktree, Worktrees,
    WORKTREE_PATH_MAX_BYTES,
};

/// The most of a worktree's `.git` that is read: one line naming a folder.
const DOT_GIT_MAX: u64 = 8 * 1024;

/// One entry of `worktree list --porcelain -z`.
#[derive(Debug, Default, PartialEq, Eq)]
struct Listed {
    path: Vec<u8>,
    commit: Option<String>,
    branch: Option<String>,
    locked: bool,
    /// It has no files, or its folder is gone.
    unusable: bool,
}

/// Reads the entries: fields ended by a NUL, and an empty one after each entry. A field this
/// doesn't know is left alone, as git's manual asks.
fn listed(output: &[u8]) -> Result<Vec<Listed>, ()> {
    let mut entries: Vec<Listed> = Vec::new();
    let mut open = false;
    if !output.is_empty() && !output.ends_with(b"\0\0") {
        return Err(());
    }
    for field in output.split(|byte| *byte == 0) {
        if field.is_empty() {
            open = false;
            continue;
        }
        let space = field.iter().position(|byte| *byte == b' ');
        let (name, value) = match space {
            Some(at) => (&field[..at], &field[at + 1..]),
            None => (field, &b""[..]),
        };
        if name == b"worktree" {
            entries.push(Listed {
                path: value.to_vec(),
                ..Listed::default()
            });
            open = true;
            continue;
        }
        let entry = entries.last_mut().filter(|_| open).ok_or(())?;
        match name {
            // Zeros before the first commit.
            b"HEAD" if is_id(value) => {
                entry.commit = value.iter().any(|byte| *byte != b'0').then(|| lossy(value));
            }
            b"branch" => {
                entry.branch = Some(lossy(value.strip_prefix(b"refs/heads/").unwrap_or(value)));
            }
            b"locked" => entry.locked = true,
            b"bare" | b"prunable" => entry.unusable = true,
            _ => {}
        }
    }
    Ok(entries)
}

/// The private folder of the worktree at `path`, when its `.git` leads into the repository whose
/// common folder is `common`. Nothing at `path` is followed when it is a link.
fn git_folder(path: &Path, common: &Path) -> Option<PathBuf> {
    let dot_git = path.join(".git");
    let about = fs::symlink_metadata(&dot_git).ok()?;
    if about.is_dir() {
        return fs::canonicalize(&dot_git).ok().filter(|at| at == common);
    }
    if !about.is_file() {
        return None;
    }
    let mut text = Vec::new();
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&dot_git)
        .ok()?
        .take(DOT_GIT_MAX)
        .read_to_end(&mut text)
        .ok()?;
    let named = text.strip_prefix(b"gitdir: ")?;
    let named = named.strip_suffix(b"\n").unwrap_or(named);
    let folder = fs::canonicalize(path.join(os(named))).ok()?;
    // The main worktree may keep its repository elsewhere, and then names it whole.
    (folder == common || folder.starts_with(common.join("worktrees"))).then_some(folder)
}

/// When git last wrote the index or the `HEAD` of a worktree, in Unix milliseconds.
fn written(git_folder: &Path) -> Option<u64> {
    ["index", "HEAD"]
        .iter()
        .filter_map(|name| fs::symlink_metadata(git_folder.join(name)).ok())
        .filter_map(|about| millis(&about))
        .max()
}

fn millis(about: &fs::Metadata) -> Option<u64> {
    let seconds = u64::try_from(about.mtime()).ok()?;
    let rest = u64::try_from(about.mtime_nsec()).ok()? / 1_000_000;
    seconds.checked_mul(1_000)?.checked_add(rest)
}

/// Another worktree as it was let in: its folder, its `.git`, the folder that leads to and the
/// space's folder in it, each by device and inode. Git finds them again by their paths at every
/// command.
pub(super) struct Admitted(pub(super) Vec<(PathBuf, (u64, u64))>);

/// A repository, whether it is a partial clone, and the other worktree that was
/// entered, by git's path.
type Entered = (Repository, bool, Option<(String, Admitted)>);

fn identity(path: &Path) -> Option<(u64, u64)> {
    let about = fs::symlink_metadata(path).ok()?;
    Some((about.dev(), about.ino()))
}

impl Admitted {
    fn note(paths: [&Path; 4]) -> Option<Admitted> {
        let noted = paths.map(|path| Some((path.to_path_buf(), identity(path)?)));
        Some(Admitted(noted.into_iter().collect::<Option<_>>()?))
    }

    /// For commands that run there later; the last of them is the space's folder.
    pub(super) fn let_in(&self) -> Option<LetIn> {
        let (folder, _) = self.0.last()?;
        Some(LetIn {
            path: folder.to_str()?.to_owned(),
            seen: self.0.clone(),
        })
    }

    /// Whether the paths still lead where they did, asked once git has ended: what it wrote is
    /// of these folders then.
    pub(super) fn still_there(&self) -> Result<(), ChangesError> {
        let same = |(path, seen): &(PathBuf, _)| identity(path).as_ref() == Some(seen);
        match self.0.iter().all(same) {
            true => Ok(()),
            false => Err(ChangesError::WorktreeReplaced),
        }
    }
}

fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|about| about.is_dir())
}

fn same_folder(one: &Path, other: &Path) -> bool {
    match (fs::canonicalize(one), fs::canonicalize(other)) {
        (Ok(one), Ok(other)) => one == other,
        _ => false,
    }
}

impl GitLocalChanges {
    fn list(
        &self,
        repository: &Repository,
        limit: &Limit<'_>,
    ) -> Result<Vec<Listed>, ChangesError> {
        let mut command = self.command(repository, Private::default());
        command.args(["worktree", "list", "--porcelain", "-z"]);
        match self.capture("worktree", command, None, limit)? {
            (Some(0), output) => listed(&output).map_err(|()| failed("worktree", None)),
            (status, _) => Err(failed("worktree", status)),
        }
    }

    /// The worktrees of the repository `folder` is in, that one first and always there: git names
    /// the git folder in place of the main worktree of a submodule, or where the two are apart.
    pub(super) fn worktrees_within(
        &self,
        folder: &str,
        limit: &Limit<'_>,
    ) -> Result<Worktrees, ChangesError> {
        let (repository, _) = self.open(Path::new(folder), limit)?;
        let mut entries = self.list(&repository, limit)?;
        let own_git = repository.index.parent().unwrap_or(&repository.common);
        let own = entries
            .iter()
            .position(|entry| same_folder(Path::new(os(&entry.path)), &repository.top))
            // The main one comes first in git's list.
            .or_else(|| (own_git == repository.common && !entries.is_empty()).then_some(0))
            .map(|at| entries.remove(at))
            .unwrap_or_default();
        let top = repository.top.as_os_str().as_bytes();
        let mut worktrees = vec![Worktree {
            own: true,
            path: sendable(top).unwrap_or_else(|| lossy(top).replace(char::is_control, "?")),
            branch: own.branch,
            commit: own.commit,
            changed_ms: written(own_git),
            locked: own.locked,
        }];
        let mut left_out = 0;
        for entry in entries.into_iter().filter(|entry| !entry.unusable) {
            limit.check().map_err(|halt| halted("worktree", halt))?;
            let at = Path::new(os(&entry.path));
            let Some(git_folder) = git_folder(at, &repository.common).filter(|_| is_folder(at))
            else {
                continue;
            };
            let Some(path) = sendable(&entry.path) else {
                left_out += 1;
                continue;
            };
            worktrees.push(Worktree {
                own: false,
                path,
                branch: entry.branch,
                commit: entry.commit,
                changed_ms: written(&git_folder),
                locked: entry.locked,
            });
        }
        Ok(Worktrees {
            worktrees,
            left_out,
        })
    }

    /// The repository as `target` has it: from `folder`, or from the same folder of the worktree
    /// it names, which git must list now. Also that worktree's path as git lists it, and how it
    /// was let in, unless it is the one `folder` is in.
    pub(super) fn enter_worktree(
        &self,
        folder: &str,
        worktree: Option<&str>,
        limit: &Limit<'_>,
    ) -> Result<Entered, ChangesError> {
        let (own, partial) = self.open(Path::new(folder), limit)?;
        let Some(wanted) = worktree.map(Path::new) else {
            return Ok((own, partial, None));
        };
        if same_folder(wanted, &own.top) {
            return Ok((own, partial, None));
        }
        let entries = self.list(&own, limit)?;
        let named = |entry: &&Listed| Path::new(os(&entry.path)) == wanted;
        let same = |entry: &&Listed| same_folder(Path::new(os(&entry.path)), wanted);
        let entry = entries
            .iter()
            .find(named)
            .or_else(|| entries.iter().find(same))
            .filter(|entry| !entry.unusable)
            .ok_or(ChangesError::WorktreeGone)?;
        let at = Path::new(os(&entry.path));
        if fs::symlink_metadata(at).is_err() {
            return Err(ChangesError::WorktreeGone);
        }
        let top = fs::canonicalize(at).map_err(|_| ChangesError::WorktreeGone)?;
        // The space's own folder in it, through no link.
        let mut inside = top.clone();
        for part in own.prefix.split(|byte| *byte == b'/') {
            if !part.is_empty() {
                inside.push(os(part));
            }
        }
        // Noted before anything about them is looked at.
        let git_folder_of = || git_folder(at, &own.common).filter(|_| is_folder(at));
        let Some(git_folder) = git_folder_of() else {
            return Err(ChangesError::WorktreeElsewhere);
        };
        let admitted = Admitted::note([at, &at.join(".git"), &git_folder, &inside]);
        if git_folder_of().as_ref() != Some(&git_folder) {
            return Err(ChangesError::WorktreeElsewhere);
        }
        let mut part = inside.as_path();
        while part != top {
            if !is_folder(part) {
                return Err(ChangesError::NoFolderInWorktree(lossy(
                    own.prefix.strip_suffix(b"/").unwrap_or(&own.prefix),
                )));
            }
            part = part.parent().unwrap_or(&top);
        }
        let admitted = admitted.ok_or(ChangesError::WorktreeReplaced)?;
        let path = sendable(&entry.path).ok_or(ChangesError::WorktreeGone)?;
        let (repository, partial) = self.open(&inside, limit)?;
        if repository.common != own.common || repository.top != top {
            return Err(ChangesError::WorktreeElsewhere);
        }
        Ok((repository, partial, Some((path, admitted))))
    }

    /// When the worktree last changed and, if they are asked for, how many files a read would
    /// find, without their text.
    pub(super) fn count_within(
        &self,
        folder: &str,
        target: &ChangesTarget,
        files: bool,
        limit: &Limit<'_>,
    ) -> Result<ChangesCount, ChangesError> {
        // The time needs no base, and `HEAD` takes no command.
        let head = ChangesTarget {
            worktree: target.worktree.clone(),
            base: BaseName::parse("HEAD").ok().flatten(),
        };
        let look = self.look(folder, if files { target } else { &head }, limit)?;
        let git_folder = look.repository.index.parent();
        let mut changed_ms = git_folder.and_then(written);
        for path in look.status.changed.iter().chain(&look.status.new) {
            limit.check().map_err(|halt| halted("status", halt))?;
            let about = index::metadata(&look.repository.top, path).ok();
            changed_ms = changed_ms.max(about.as_ref().and_then(millis));
        }
        if !files {
            return Ok(ChangesCount {
                files: None,
                changed_ms,
            });
        }
        let mut diff = Diff::default();
        let mut malformed = false;
        let (_, end) = self.diff(look, &["--raw"], limit, |chunk| {
            malformed = diff.push(chunk).is_err();
            !malformed
        })?;
        match end {
            End::Exited(Some(0)) if !malformed => {}
            End::Exited(status) => return Err(failed("diff", status)),
            End::Enough => return Err(failed("diff", None)),
        }
        let files = Some(diff.count().map_err(|_| failed("diff", None))?);
        Ok(ChangesCount { files, changed_ms })
    }
}

/// `path` as text the app can show and send back.
fn sendable(path: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(path).ok()?;
    (path.len() <= WORKTREE_PATH_MAX_BYTES && !text.contains(char::is_control))
        .then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_read_as_git_writes_it() {
        let id = "1".repeat(40);
        let output = format!(
            "worktree /w/app\0HEAD {id}\0branch refs/heads/feat/a b\0\0\
             worktree /w/x\ny\0HEAD {id}\0detached\0locked\0\0\
             worktree /w/old\0HEAD {id}\0branch refs/heads/b\0locked a reason\0prunable gone\0\0\
             worktree /w/bare\0bare\0\0\
             worktree /w/new\0HEAD {}\0branch refs/heads/c\0sparkling very\0\0",
            "0".repeat(40)
        );
        let entries = listed(output.as_bytes()).unwrap();
        let short: Vec<_> = entries
            .iter()
            .map(|entry| {
                (
                    lossy(&entry.path),
                    entry.branch.as_deref(),
                    entry.commit.is_some(),
                    entry.locked,
                    entry.unusable,
                )
            })
            .collect();
        assert_eq!(
            short,
            [
                ("/w/app".to_owned(), Some("feat/a b"), true, false, false),
                ("/w/x\ny".to_owned(), None, true, true, false),
                ("/w/old".to_owned(), Some("b"), true, true, true),
                ("/w/bare".to_owned(), None, false, false, true),
                ("/w/new".to_owned(), Some("c"), false, false, false),
            ]
        );
    }

    #[test]
    fn a_list_cut_short_is_refused() {
        assert_eq!(listed(b""), Ok(Vec::new()));
        for output in [&b"worktree /w\0HEAD 1\0"[..], b"HEAD 1\0\0", b"worktree /w"] {
            assert_eq!(listed(output), Err(()), "{output:?}");
        }
    }
}
