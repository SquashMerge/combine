//! One file as a commit has it, the base's or a named one, read from the repository's objects
//! alone: neither the index nor a file of the working tree is opened, so no filter or hook has a
//! part in it.

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use super::parse::{is_id, lossy};
use super::process::{self, Limit};
use super::program::Private;
use super::{failed, halted, GitLocalChanges, Repository};
use crate::model::{names_git, BaseName, ChangesError, FollowedPath};
use crate::ports::{BaseProblem, BaseVersion, CommitFile, FileBase, FileProblem};

/// What a tree has at a path.
struct Entry {
    mode: String,
    kind: String,
    id: String,
    /// `None` when git has no such object here.
    size: Option<usize>,
}

/// Where `path` leads with links followed, when that is a file inside `folder` and in no `.git`.
/// The file adapter has code of its own for this, since adapters don't call each other.
fn resolve(folder: &Path, path: &FollowedPath) -> Result<PathBuf, FileProblem> {
    let problem = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => FileProblem::Missing,
        _ => FileProblem::Unreadable(error.to_string()),
    };
    let root = fs::canonicalize(folder).map_err(problem)?;
    let target = fs::canonicalize(root.join(path.as_str())).map_err(problem)?;
    let inside = target
        .strip_prefix(&root)
        .map_err(|_| FileProblem::Outside)?;
    let in_git = inside.components().any(|part| match part {
        Component::Normal(name) => names_git(name.as_bytes()),
        _ => false,
    });
    if in_git {
        return Err(FileProblem::InsideGit);
    }
    if !fs::symlink_metadata(&target).map_err(problem)?.is_file() {
        return Err(FileProblem::NotRegular);
    }
    Ok(target)
}

/// The one entry of an `ls-tree -z -l`: `<mode> <type> <id> <size>\t<path>\0`. `Ok(None)` for no
/// entry.
fn entry(output: &[u8]) -> Result<Option<Entry>, ()> {
    if output.is_empty() {
        return Ok(None);
    }
    let line = output.strip_suffix(b"\0").ok_or(())?;
    let about = line.split(|byte| *byte == b'\t').next().ok_or(())?;
    let about = std::str::from_utf8(about).map_err(|_| ())?;
    let mut fields = about.split_ascii_whitespace();
    let (Some(mode), Some(kind), Some(id), Some(size)) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return Err(());
    };
    if !is_id(id.as_bytes()) || line.contains(&0) {
        return Err(());
    }
    Ok(Some(Entry {
        mode: mode.to_owned(),
        kind: kind.to_owned(),
        id: id.to_owned(),
        size: size.parse().ok(),
    }))
}

impl GitLocalChanges {
    pub(super) fn file_base_within(
        &self,
        folder: &str,
        path: &FollowedPath,
        base: Option<&BaseName>,
        known: Option<&str>,
        max_bytes: usize,
        limit: &Limit<'_>,
    ) -> Result<FileBase, ChangesError> {
        let (repository, partial) = self.open(Path::new(folder), limit)?;
        let (base_name, other) = self.base(&repository, base, limit)?;
        let head = self.commit(&repository, "HEAD", limit)?;
        let base_commit = self.base_commit(
            &repository,
            &base_name,
            head.as_deref(),
            other.as_deref(),
            limit,
        )?;
        let version = match (resolve(&repository.folder, path), &base_commit) {
            (Err(problem), _) => BaseVersion::Refused(BaseProblem::Now(problem)),
            (Ok(_), None) => BaseVersion::Absent,
            (Ok(target), Some(commit)) => {
                match self.version(&repository, commit, &target, known, max_bytes, limit) {
                    Err(ChangesError::Failed { .. }) if partial => {
                        return Err(ChangesError::NotDownloaded(base_name));
                    }
                    version => version?,
                }
            }
        };
        Ok(FileBase {
            base_name,
            base_commit,
            version,
        })
    }

    /// What `commit` has where the file `target` is now.
    fn version(
        &self,
        repository: &Repository,
        commit: &str,
        target: &Path,
        known: Option<&str>,
        max_bytes: usize,
        limit: &Limit<'_>,
    ) -> Result<BaseVersion, ChangesError> {
        let path = target
            .strip_prefix(&repository.top)
            .map_err(|_| failed("ls-tree", None))?;
        let entry = self.entry_at(repository, commit, path, limit)?;
        let Some(entry) = entry else {
            return Ok(BaseVersion::Absent);
        };
        match (entry.mode.as_str(), entry.kind.as_str()) {
            ("100644" | "100755", "blob") => {}
            ("120000", "blob") => return Ok(BaseVersion::Refused(BaseProblem::Link)),
            // A folder or a submodule.
            ("040000", "tree") | ("160000", "commit") => return Ok(BaseVersion::Absent),
            _ => return Err(failed("ls-tree", None)),
        }
        let size = entry.size.ok_or(failed("ls-tree", None))?;
        if size > max_bytes {
            return Ok(BaseVersion::Refused(BaseProblem::TooLarge { max_bytes }));
        }
        if known == Some(entry.id.as_str()) {
            return Ok(BaseVersion::Same);
        }
        let bytes = self.blob(repository, &entry.id, size, limit)?;
        Ok(match String::from_utf8(bytes) {
            Ok(text) => BaseVersion::Text {
                blob: entry.id,
                text,
            },
            Err(_) => BaseVersion::Refused(BaseProblem::InvalidUtf8),
        })
    }

    /// What `commit` has at `path` of the repository.
    fn entry_at(
        &self,
        repository: &Repository,
        commit: &str,
        path: &Path,
        limit: &Limit<'_>,
    ) -> Result<Option<Entry>, ChangesError> {
        let mut command = self.command(repository, Private::default());
        command
            // The path is a name, also one that reads as a pattern.
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["ls-tree", "-z", "-l", "--full-tree", commit, "--"])
            .arg(path);
        match self.capture("ls-tree", command, None, limit)? {
            (Some(0), output) => entry(&output).map_err(|()| failed("ls-tree", None)),
            (status, _) => Err(failed("ls-tree", status)),
        }
    }

    /// The bytes of the blob `id`, which git says are `size`.
    fn blob(
        &self,
        repository: &Repository,
        id: &str,
        size: usize,
        limit: &Limit<'_>,
    ) -> Result<Vec<u8>, ChangesError> {
        let mut command = self.command(repository, Private::default());
        command.args(["cat-file", "blob", id]);
        let limit = limit.within(self.config.command_limit);
        match process::capture(command, None, &limit, size) {
            Ok((Some(0), bytes)) if bytes.len() == size => Ok(bytes),
            Ok((status, _)) => Err(failed("cat-file", status)),
            Err(halt) => Err(halted("cat-file", halt)),
        }
    }

    pub(super) fn commit_file_within(
        &self,
        folder: &str,
        commit: &str,
        path: &str,
        max_bytes: usize,
        limit: &Limit<'_>,
    ) -> Result<CommitFile, ChangesError> {
        let (repository, partial) = self.open(Path::new(folder), limit)?;
        // Only the object of that ID: not one a short ID or a ref of that name leads to.
        if self.commit(&repository, commit, limit)?.as_deref() != Some(commit) {
            return Ok(CommitFile::NoCommit);
        }
        // The prefix is the folder from the top, ending in `/`.
        if !path.as_bytes().starts_with(&repository.prefix) {
            return Ok(CommitFile::Outside);
        }
        match self.file_of(&repository, commit, path, max_bytes, limit) {
            // What a partial clone lacks isn't fetched.
            Err(ChangesError::Failed { .. }) if partial => Ok(CommitFile::NoCommit),
            found => found,
        }
    }

    fn file_of(
        &self,
        repository: &Repository,
        commit: &str,
        path: &str,
        max_bytes: usize,
        limit: &Limit<'_>,
    ) -> Result<CommitFile, ChangesError> {
        let Some(entry) = self.entry_at(repository, commit, Path::new(path), limit)? else {
            return Ok(CommitFile::NoFile);
        };
        if !matches!(
            (entry.mode.as_str(), entry.kind.as_str()),
            ("100644" | "100755", "blob")
        ) {
            return Ok(CommitFile::NotText);
        }
        let size = entry.size.ok_or(failed("ls-tree", None))?;
        if size > max_bytes {
            return Ok(CommitFile::TooLarge);
        }
        let bytes = self.blob(repository, &entry.id, size, limit)?;
        Ok(match String::from_utf8(bytes) {
            Ok(text) if !text.contains('\0') => CommitFile::Text(text),
            _ => CommitFile::NotText,
        })
    }

    /// The commit `name` stands for, if there is one.
    pub(super) fn commit(
        &self,
        repository: &Repository,
        name: &str,
        limit: &Limit<'_>,
    ) -> Result<Option<String>, ChangesError> {
        let mut command = self.command(repository, Private::default());
        command
            .args(["rev-parse", "--verify", "-q", "--end-of-options"])
            .arg(format!("{name}^{{commit}}"));
        let (status, output) = self.capture("rev-parse", command, None, limit)?;
        let id = output.strip_suffix(b"\n").unwrap_or(&output);
        Ok((status == Some(0) && is_id(id)).then(|| lossy(id)))
    }
}
