//! Keeps a space's `.workspace/` out of `git status`, by a line in the repository's local exclude
//! file, `info/exclude` in its common git directory, which is never committed or shared.
//!
//! The repository is found from the files git itself reads, without running `git`. Every read is
//! bounded, and a symlink at `.git`, `info` or `exclude` is left alone.

use std::ffi::OsStr;
use std::fs::{self, OpenOptions, Permissions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use super::file_store::{read_bounded, Bounded};
use super::safe_write::stage;

const PATTERN: &str = ".workspace/";
/// The most read of a `.git` or `commondir` file, each of which holds one path.
const MAX_POINTER_BYTES: usize = 4 * 1024;
const MAX_EXCLUDE_BYTES: usize = 1024 * 1024;

/// Spaces of one repository share its exclude file.
static EDITING: Mutex<()> = Mutex::new(());

struct Repository {
    /// The folder that holds `.git`.
    root: PathBuf,
    common_dir: PathBuf,
}

enum Outcome {
    Added(PathBuf),
    Present(PathBuf),
    NoRepository,
}

/// Has the git repository around `folder`, if there is one, ignore `.workspace/`. It never fails:
/// the returned log line says what was done, or why nothing was.
pub fn exclude_workspace(folder: &Path) -> String {
    let shown = folder.display();
    match add_pattern(folder) {
        Ok(Outcome::Added(file)) => format!("added {PATTERN} to {}", file.display()),
        Ok(Outcome::Present(file)) => format!("{} already excludes {PATTERN}", file.display()),
        Ok(Outcome::NoRepository) => {
            format!("{shown} isn't in a git working tree, so there is no exclude file to add {PATTERN} to")
        }
        Err(why) => format!("didn't add {PATTERN} to git's exclude file for {shown}: {why}"),
    }
}

fn add_pattern(folder: &Path) -> Result<Outcome, String> {
    let folder = fs::canonicalize(folder).map_err(|error| failed(folder, &error))?;
    let Some(repository) = find_repository(&folder)? else {
        return Ok(Outcome::NoRepository);
    };
    let info = repository.common_dir.join("info");
    let file = info.join("exclude");

    let _editing = EDITING.lock().unwrap_or_else(PoisonError::into_inner);
    let existing = read_exclude(&info, &file)?;
    let mut bytes = Vec::new();
    let mut permissions: Option<Permissions> = None;
    if let Some((found, mode)) = existing {
        if excludes_workspace(&found, repository.root == folder) {
            return Ok(Outcome::Present(file));
        }
        // The rename below would replace a file this user may not write.
        OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(&file)
            .map_err(|error| failed(&file, &error))?;
        bytes = found;
        permissions = Some(mode);
    }

    let newline = if bytes.windows(2).any(|pair| pair == b"\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    if bytes.last().is_some_and(|last| *last != b'\n') {
        bytes.extend_from_slice(newline.as_bytes());
    }
    bytes.extend_from_slice(PATTERN.as_bytes());
    bytes.extend_from_slice(newline.as_bytes());

    let staged = stage(&file, &bytes, 0o644).map_err(|error| failed(&file, &error))?;
    if let Some(permissions) = permissions {
        staged
            .set_permissions(permissions)
            .map_err(|error| failed(&file, &error))?;
    }
    staged.commit().map_err(|error| failed(&file, &error))?;
    Ok(Outcome::Added(file))
}

/// The exclude file's bytes and mode, or `None` when there is no file yet, after creating
/// `info` if that is missing too.
fn read_exclude(info: &Path, file: &Path) -> Result<Option<(Vec<u8>, Permissions)>, String> {
    match fs::symlink_metadata(info) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(format!("{} is not a folder", info.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(info).map_err(|error| failed(info, &error))?;
        }
        Err(error) => return Err(failed(info, &error)),
    }
    let meta = match fs::symlink_metadata(file) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(file, &error)),
    };
    let bytes = read_small(file, MAX_EXCLUDE_BYTES)?;
    let permissions = Permissions::from_mode(meta.permissions().mode() & 0o7777);
    Ok(Some((bytes, permissions)))
}

fn excludes_workspace(bytes: &[u8], at_root: bool) -> bool {
    bytes.split(|byte| *byte == b'\n').any(|line| {
        let line = line.trim_ascii_end();
        let line = match line.strip_prefix(b"/") {
            Some(anchored) if at_root => anchored,
            _ => line,
        };
        line == b".workspace/" || line == b".workspace"
    })
}

/// The repository of the nearest folder, from `folder` up, that has a `.git`.
fn find_repository(folder: &Path) -> Result<Option<Repository>, String> {
    for root in folder.ancestors() {
        let dot_git = root.join(".git");
        let meta = match fs::symlink_metadata(&dot_git) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(failed(&dot_git, &error)),
        };
        let git_dir = if meta.is_dir() {
            dot_git
        } else if meta.is_file() {
            // A linked worktree or a submodule.
            let pointer = read_small(&dot_git, MAX_POINTER_BYTES)?;
            let Some(target) = pointer.strip_prefix(b"gitdir: ") else {
                return Err(format!("{} doesn't name a git folder", dot_git.display()));
            };
            resolve(root, target)?
        } else {
            return Err(format!(
                "{} is neither a folder nor a file",
                dot_git.display()
            ));
        };
        require_head(&git_dir)?;

        let pointer = git_dir.join("commondir");
        let common_dir = match fs::symlink_metadata(&pointer) {
            Ok(_) => {
                let common_dir = resolve(&git_dir, &read_small(&pointer, MAX_POINTER_BYTES)?)?;
                require_head(&common_dir)?;
                common_dir
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => git_dir,
            Err(error) => return Err(failed(&pointer, &error)),
        };
        return Ok(Some(Repository {
            root: root.to_path_buf(),
            common_dir,
        }));
    }
    Ok(None)
}

fn require_head(git_dir: &Path) -> Result<(), String> {
    let head = git_dir.join("HEAD");
    fs::symlink_metadata(&head)
        .map(drop)
        .map_err(|error| failed(&head, &error))
}

/// The folder that the one-line path in a `.git` or `commondir` file names, from `base`.
fn resolve(base: &Path, line: &[u8]) -> Result<PathBuf, String> {
    let end = line
        .iter()
        .rposition(|byte| !matches!(byte, b'\n' | b'\r'))
        .map_or(0, |last| last + 1);
    let path = base.join(OsStr::from_bytes(&line[..end]));
    fs::canonicalize(&path).map_err(|error| failed(&path, &error))
}

fn read_small(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    match read_bounded(path, max_bytes).map_err(|error| failed(path, &error))? {
        Bounded::Bytes(bytes) => Ok(bytes),
        Bounded::TooLarge(size) => Err(format!("{} is too large: {size} bytes", path.display())),
        Bounded::NotRegular => Err(format!("{} is not a regular file", path.display())),
    }
}

fn failed(path: &Path, error: &io::Error) -> String {
    format!("{}: {error}", path.display())
}
