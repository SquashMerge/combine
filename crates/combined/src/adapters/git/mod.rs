//! `LocalChanges` with the host's `git`, in commands that write nothing in the repository: the
//! index a read changes and any object git makes are private copies. A repository can name
//! programs for git to start; each is turned off before git reads a file (SPEC.md, Security
//! model).

mod file;
mod index;
mod parse;
mod process;
mod program;
mod worktrees;

use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::model::{
    BaseName, Changes, ChangesCount, ChangesError, ChangesHead, ChangesTarget, Checkout,
    ContentHash, Fingerprint, FollowedPath, Operation, Worktrees,
};
use crate::ports::{Cancel, CommitFile, FileBase, LocalChanges};

use index::{Found, PrivateFolder};
use parse::{is_id, lossy, Diff, Status};
use process::{End, Halt, Limit};
use program::{os, Environment, Overrides, Private, Program};
use worktrees::Admitted;

pub use program::default_programs;

const COMMAND_LIMIT: Duration = Duration::from_secs(10);
const READ_LIMIT: Duration = Duration::from_secs(30);
/// A worktree whose files take longer to count is shown without a number.
const COUNT_LIMIT: Duration = Duration::from_secs(5);
/// The most a command that answers in lines may write.
const ANSWER_MAX: usize = 1024 * 1024;
/// The most bytes of new files one read takes: git hashes each one whole, also one it shows as
/// binary, and must do so within its limit.
const NEW_BYTES_MAX: u64 = 256 * 1024 * 1024;
/// The automatic base is the first of these there is.
const AUTOMATIC: [&str; 5] = [
    "refs/remotes/origin/HEAD",
    "refs/remotes/origin/main",
    "refs/remotes/origin/master",
    "refs/heads/main",
    "refs/heads/master",
];
/// What `git` keeps while an operation is under way. A rebase comes first: it may leave the
/// marks of the others.
const UNDER_WAY: [(&str, Operation); 5] = [
    ("rebase-merge", Operation::Rebase),
    ("rebase-apply", Operation::Rebase),
    ("MERGE_HEAD", Operation::Merge),
    ("CHERRY_PICK_HEAD", Operation::CherryPick),
    ("REVERT_HEAD", Operation::Revert),
];
/// The empty tree and the empty blob of a repository of each hash.
const EMPTY: [(&str, &str, &str); 2] = [
    (
        "sha1",
        "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
    ),
    (
        "sha256",
        "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321",
        "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813",
    ),
];

/// Where git and its private files are, and how long it may take.
pub struct GitConfig {
    /// The first of these there is runs: [`default_programs`].
    pub programs: Vec<PathBuf>,
    /// The daemon's data folder: the private indexes go under it, and a repository is its
    /// user's when its owner is the folder's.
    pub data: PathBuf,
    pub home: Option<OsString>,
    /// Added to git's otherwise cleared environment.
    pub environment: Vec<(OsString, OsString)>,
    /// Whether the daemon's user owns a path. `None` compares it with the data folder.
    pub owns: Option<fn(&Path) -> bool>,
    pub command_limit: Duration,
    pub read_limit: Duration,
    pub count_limit: Duration,
}

impl GitConfig {
    pub fn new(data: PathBuf, home: Option<OsString>) -> Self {
        GitConfig {
            programs: default_programs(),
            data,
            home,
            environment: Vec::new(),
            owns: None,
            command_limit: COMMAND_LIMIT,
            read_limit: READ_LIMIT,
            count_limit: COUNT_LIMIT,
        }
    }
}

pub struct GitLocalChanges {
    config: GitConfig,
    indexes: PathBuf,
    program: OnceLock<Program>,
    stopped: AtomicBool,
    running: Mutex<usize>,
    ended: Condvar,
}

/// One check or read, counted until it ends.
struct Running<'a>(&'a GitLocalChanges);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        *self.0.running() -= 1;
        self.0.ended.notify_all();
    }
}

/// What the check found, which a read goes on from.
struct Look {
    repository: Repository,
    /// How the worktree was let in, unless it is the space's own.
    admitted: Option<Admitted>,
    head: ChangesHead,
    /// The commit compared with `HEAD`; `None` when it is `HEAD`.
    other: Option<String>,
    status: Status,
    private: PrivateFolder,
    partial: bool,
    fingerprint: Fingerprint,
}

/// What a diff was made of.
struct Entered {
    head: ChangesHead,
    /// The new files left out of it.
    skipped: u64,
}

struct Repository {
    program: PathBuf,
    folder: PathBuf,
    top: PathBuf,
    /// The folder all worktrees of the repository share.
    common: PathBuf,
    /// The folder from the top, ending in `/`, or empty.
    prefix: Vec<u8>,
    index: PathBuf,
    /// Its objects, as an entry of the alternates.
    objects: OsString,
    /// Where each of [`UNDER_WAY`] is, when its operation is.
    states: [PathBuf; 5],
    empty_tree: &'static str,
    empty_blob: &'static str,
    overrides: Overrides,
}

impl GitLocalChanges {
    /// Removes what an earlier daemon left of its private indexes.
    pub fn new(config: GitConfig) -> io::Result<Self> {
        let indexes = config.data.join("changes");
        index::clear(&indexes)?;
        Ok(GitLocalChanges {
            config,
            indexes,
            program: OnceLock::new(),
            stopped: AtomicBool::new(false),
            running: Mutex::new(0),
            ended: Condvar::new(),
        })
    }

    fn running(&self) -> MutexGuard<'_, usize> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn enter(&self) -> Result<Running<'_>, ChangesError> {
        let mut running = self.running();
        if self.stopped.load(Ordering::SeqCst) {
            return Err(ChangesError::Cancelled);
        }
        *running += 1;
        Ok(Running(self))
    }

    fn limit<'a>(&'a self, cancel: &'a Cancel) -> Limit<'a> {
        Limit {
            deadline: Instant::now() + self.config.read_limit,
            cancel,
            stopped: &self.stopped,
        }
    }

    fn environment(&self) -> Environment<'_> {
        Environment {
            home: self.config.home.as_deref(),
            extra: &self.config.environment,
        }
    }

    /// Git in `repository` as it was found: told its git folder and top, it looks for no other,
    /// so a folder put in a linked worktree's place since brings no settings of its own. The main
    /// worktree holds its git folder; there the look after the last command drops the result.
    fn command(&self, repository: &Repository, private: Private<'_>) -> Command {
        let mut command = program::command(
            &repository.program,
            &repository.folder,
            &self.environment(),
            &repository.overrides,
            private,
        );
        if let Some(git_folder) = repository.index.parent() {
            command
                .env("GIT_DIR", git_folder)
                .env("GIT_WORK_TREE", &repository.top);
        }
        command
    }

    /// The git there is, its version read once.
    fn program(&self, limit: &Limit<'_>) -> Result<Program, ChangesError> {
        if let Some(program) = self.program.get() {
            return Ok(program.clone());
        }
        let path = self
            .config
            .programs
            .iter()
            .find(|path| path.is_file())
            .ok_or(ChangesError::NoGit)?;
        let mut command = Command::new(path);
        command.arg("--version").env_clear().current_dir("/");
        let (status, output) = self.capture("version", command, None, limit)?;
        let version = program::parse_version(&output)
            .filter(|_| status == Some(0))
            .ok_or(failed("version", status))?;
        let program = Program {
            path: path.clone(),
            version,
        };
        Ok(self.program.get_or_init(|| program).clone())
    }

    fn capture(
        &self,
        name: &'static str,
        command: Command,
        input: Option<Vec<u8>>,
        limit: &Limit<'_>,
    ) -> Result<(Option<i32>, Vec<u8>), ChangesError> {
        let limit = limit.within(self.config.command_limit);
        process::capture(command, input, &limit, ANSWER_MAX).map_err(|halt| halted(name, halt))
    }

    /// Commands 1 and 2: what to turn off, and where the repository is.
    fn open(&self, folder: &Path, limit: &Limit<'_>) -> Result<(Repository, bool), ChangesError> {
        let program = self.program(limit)?;
        if program.version < program::OLDEST {
            return Err(old_git("2.38", program.version));
        }
        let folder = folder.to_path_buf();
        let mut command = program::command(
            &program.path,
            &folder,
            &self.environment(),
            &Overrides::new(&[], &[]),
            Private::default(),
        );
        command.args([
            "config",
            "--null",
            "--get-regexp",
            r"^(filter|hook|remote)\.|^extensions\.partialclone$",
        ]);
        let settings = match self.capture("config", command, None, limit)? {
            (Some(0 | 1), output) => {
                parse::settings(&output).map_err(|_| failed("config", None))?
            }
            (Some(128), _) => return Err(self.why_no_repository(&folder, "config")),
            (status, _) => return Err(failed("config", status)),
        };
        if settings.partial && program.version < program::OLDEST_FOR_PARTIAL {
            return Err(old_git("2.45", program.version));
        }
        if settings.filters.len() + settings.hooks.len() > program::NAMES_MAX {
            return Err(failed("config", None));
        }
        let overrides = Overrides::new(&settings.filters, &settings.hooks);
        let mut command = program::command(
            &program.path,
            &folder,
            &self.environment(),
            &overrides,
            Private::default(),
        );
        command.args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--show-object-format",
            "--show-prefix",
        ]);
        command.args(["--absolute-git-dir", "--git-common-dir"]);
        command.args(["--git-path", "objects"]);
        for (name, _) in UNDER_WAY {
            command.args(["--git-path", name]);
        }
        let output = match self.capture("rev-parse", command, None, limit)? {
            (Some(0), output) => output,
            (Some(128), _) => return Err(self.why_no_repository(&folder, "rev-parse")),
            (status, _) => return Err(failed("rev-parse", status)),
        };
        let lines: Vec<&[u8]> = output
            .strip_suffix(b"\n")
            .unwrap_or(&output)
            .split(|byte| *byte == b'\n')
            .collect();
        // A folder name may hold a newline: then the lines aren't the ones asked for.
        let [top, format, prefix, git_dir, common, objects, ref states @ ..] = lines[..] else {
            return Err(failed("rev-parse", None));
        };
        let empty = EMPTY.iter().find(|(name, ..)| name.as_bytes() == format);
        let states = <[&[u8]; 5]>::try_from(states).map(|states| states.map(|at| os(at).into()));
        let (Some(&(_, empty_tree, empty_blob)), Ok(states)) = (empty, states) else {
            return Err(failed("rev-parse", None));
        };
        // Without links, so that opening through one can be refused.
        let real = |path| fs::canonicalize(os(path)).map_err(|_| failed("rev-parse", None));
        let top = real(top)?;
        if !holds(&top, &folder) {
            return Err(ChangesError::NoRepository);
        }
        let repository = Repository {
            program: program.path,
            folder,
            top,
            common: real(common)?,
            prefix: prefix.to_vec(),
            index: real(git_dir)?.join("index"),
            objects: program::quoted(objects),
            states,
            empty_tree,
            empty_blob,
            overrides,
        };
        Ok((repository, settings.partial))
    }

    /// Why `command` exited with 128, which git also does for no repository and for another
    /// user's one.
    fn why_no_repository(&self, folder: &Path, command: &'static str) -> ChangesError {
        let owns = |path: &Path| match self.config.owns {
            Some(owns) => owns(path),
            None => match (fs::metadata(path), fs::metadata(&self.config.data)) {
                (Ok(path), Ok(data)) => path.uid() == data.uid(),
                _ => true,
            },
        };
        // A bare repository is none, also one inside another's folder.
        let holder = folder
            .ancestors()
            .take_while(|holder| !is_bare(holder))
            .find(|holder| holder.join(".git").symlink_metadata().is_ok());
        match holder {
            Some(holder) if !owns(holder) || !owns(&holder.join(".git")) => {
                ChangesError::OtherOwner
            }
            // A repository is there and git can't read it: a broken setting, or an extension
            // it doesn't know.
            Some(holder) if holds_repository(folder, &holder.join(".git")) => {
                failed(command, Some(128))
            }
            _ => ChangesError::NoRepository,
        }
    }

    /// Command 3: the base's name, and the commit of it unless it is `HEAD`.
    fn base(
        &self,
        repository: &Repository,
        base: Option<&BaseName>,
        limit: &Limit<'_>,
    ) -> Result<(String, Option<String>), ChangesError> {
        let Some(base) = base else {
            let mut command = self.command(repository, Private::default());
            command
                .args([
                    "for-each-ref",
                    "--format=%(refname)%00%(objectname)%00%(symref)",
                ])
                .args(AUTOMATIC);
            let output = match self.capture("for-each-ref", command, None, limit)? {
                (Some(0), output) => output,
                (status, _) => return Err(failed("for-each-ref", status)),
            };
            return Ok(automatic(&output).unwrap_or_else(|| ("HEAD".to_string(), None)));
        };
        let base = base.as_str();
        if base == "HEAD" {
            return Ok((base.to_string(), None));
        }
        match self.commit(repository, base, limit)? {
            Some(commit) => Ok((base.to_string(), Some(commit))),
            None => Err(ChangesError::UnknownBase(base.to_string())),
        }
    }

    fn look(
        &self,
        folder: &str,
        target: &ChangesTarget,
        limit: &Limit<'_>,
    ) -> Result<Look, ChangesError> {
        let (repository, partial, entered) =
            self.enter_worktree(folder, target.worktree.as_deref(), limit)?;
        let (worktree, admitted) = entered.unzip();
        // Git would follow a link there, or wait on a pipe.
        if fs::symlink_metadata(&repository.index).is_ok_and(|index| !index.is_file()) {
            return Err(failed("index", None));
        }
        let (base_name, other) = self.base(&repository, target.base.as_ref(), limit)?;
        let private = PrivateFolder::new(&self.indexes).map_err(|_| failed("status", None))?;
        let objects = private.objects();
        let mut command = self.command(
            &repository,
            Private {
                index: None,
                objects: Some((&objects, &repository.objects)),
            },
        );
        command.args([
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--no-ahead-behind",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=dirty",
            "--",
            ".",
        ]);
        let mut status = Status::default();
        let mut hash = Sha256::new();
        let mut malformed = false;
        let end = process::stream(
            command,
            None,
            &limit.within(self.config.command_limit),
            |chunk| {
                hash.update(chunk);
                malformed = status.push(chunk).is_err();
                !malformed
            },
        )
        .map_err(|halt| halted("status", halt))?;
        match end {
            End::Exited(Some(0)) if !malformed && status.finish().is_ok() => {}
            End::Exited(code) => return Err(failed("status", code)),
            End::Enough => return Err(failed("status", None)),
        }
        let doing = UNDER_WAY
            .iter()
            .zip(&repository.states)
            .find(|(_, at)| at.symlink_metadata().is_ok())
            .map(|((_, operation), _)| *operation);
        let folder = admitted.as_ref().map(Admitted::let_in);
        let git_folder = repository.index.parent().unwrap_or(&repository.common);
        let checkout = status.branch.clone().and_then(|branch| {
            Some(Arc::new(Checkout {
                branch,
                git_folder: git_folder.to_path_buf(),
                folder: match folder {
                    Some(folder) => Some(folder?),
                    None => None,
                },
            }))
        });
        let head = ChangesHead {
            branch: status.branch.clone(),
            commit: status.commit.clone(),
            base_name,
            base_commit: None,
            doing,
            conflicts: status.conflicts,
            prefix: lossy(&repository.prefix),
            worktree,
            checkout,
        };
        // Another worktree may be the same but for its path, when a link leads to it now.
        for part in [&head.branch, &head.commit, &other, &head.worktree] {
            hash.update(part.as_deref().unwrap_or_default());
            hash.update([0]);
        }
        // Or the same but for the folder itself, made anew.
        for (_, (device, inode)) in admitted.iter().flat_map(|admitted| &admitted.0) {
            hash.update(device.to_be_bytes());
            hash.update(inode.to_be_bytes());
        }
        hash.update(&head.base_name);
        hash.update([0, head.doing.map_or(0, |doing| doing as u8 + 1)]);
        for path in status
            .changed
            .iter()
            .chain(&status.new)
            .take(parse::FILES_MAX)
        {
            limit.check().map_err(|halt| halted("status", halt))?;
            hash_stat(&mut hash, index::metadata(&repository.top, path));
        }
        let fingerprint = Fingerprint(ContentHash(hash.finalize().into()).to_hex());
        still_there(admitted.as_ref())?;
        Ok(Look {
            repository,
            admitted,
            head,
            other,
            status,
            private,
            partial,
            fingerprint,
        })
    }

    /// Command 5: where the branch and the base parted. `None` for the empty tree.
    fn base_commit(
        &self,
        repository: &Repository,
        base_name: &str,
        head: Option<&str>,
        other: Option<&str>,
        limit: &Limit<'_>,
    ) -> Result<Option<String>, ChangesError> {
        let (Some(head), Some(other)) = (head, other) else {
            return Ok(head.map(str::to_owned));
        };
        let mut command = self.command(repository, Private::default());
        command.args(["merge-base", head, other]);
        let (status, output) = self.capture("merge-base", command, None, limit)?;
        let id = output.strip_suffix(b"\n").unwrap_or(&output);
        match status {
            Some(0) if is_id(id) => Ok(Some(lossy(id))),
            Some(1) => Err(ChangesError::NoCommonCommit(base_name.to_string())),
            _ => Err(failed("merge-base", status)),
        }
    }

    /// Command 6: enters the new files in the private index, and answers how many were left out
    /// as too big or not to be opened. A changed file that can't be ends the read, as it would end `git diff`.
    fn enter_new(
        &self,
        look: &Look,
        private: Private<'_>,
        limit: &Limit<'_>,
    ) -> Result<u64, ChangesError> {
        let repository = &look.repository;
        for path in &look.status.changed {
            limit.check().map_err(|halt| halted("diff", halt))?;
            if index::look(&repository.top, path) == Found::Unreadable {
                let path = path.strip_prefix(&repository.prefix[..]).unwrap_or(path);
                return Err(ChangesError::CantOpen(lossy(path)));
            }
        }
        let mut entries = Vec::new();
        let mut left_out = 0;
        let mut bytes = 0;
        for path in &look.status.new {
            limit.check().map_err(|halt| halted("update-index", halt))?;
            match index::look(&repository.top, path) {
                Found::Readable(_, size) if size > NEW_BYTES_MAX - bytes => left_out += 1,
                Found::Readable(mode, size) => {
                    bytes += size;
                    entries.extend_from_slice(
                        format!("{mode} {}\t", repository.empty_blob).as_bytes(),
                    );
                    entries.extend_from_slice(path);
                    entries.push(0);
                }
                Found::Unreadable => left_out += 1,
                Found::Folder | Found::Gone => {}
            }
        }
        if !entries.is_empty() {
            let mut command = self.command(repository, private);
            command.args(["update-index", "-z", "--index-info"]);
            let (status, _) = self.capture("update-index", command, Some(entries), limit)?;
            if status != Some(0) {
                return Err(failed("update-index", status));
            }
        }
        Ok(left_out)
    }

    fn read_within(
        &self,
        folder: &str,
        target: &ChangesTarget,
        limit: &Limit<'_>,
    ) -> Result<Changes, ChangesError> {
        let look = self.look(folder, target, limit)?;
        let partial = look.partial;
        let past_the_count = look.status.new_found - look.status.new.len() as u64;
        let fingerprint = look.fingerprint.clone();
        let mut diff = Diff::default();
        let mut malformed = false;
        let (Entered { head, skipped }, end) =
            self.diff(look, &["--raw", "-p", "-U3"], limit, |chunk| {
                let more = diff.push(chunk);
                malformed = more.is_err();
                more.unwrap_or(false)
            })?;
        match end {
            End::Exited(Some(0)) => {}
            End::Enough if !malformed => {}
            End::Exited(_) if partial => {
                return Err(ChangesError::NotDownloaded(head.base_name));
            }
            End::Exited(status) => return Err(failed("diff", status)),
            End::Enough => return Err(failed("diff", None)),
        }
        let (files, truncated) = diff.finish().map_err(|_| failed("diff", None))?;
        Ok(Changes {
            head,
            files,
            truncated,
            omitted_new: past_the_count + skipped,
            fingerprint,
        })
    }

    /// Commands 5 to 7: what differs from the base, new files with it, in the `form` asked for.
    /// `-U` belongs to a form: it asks for patches too.
    fn diff(
        &self,
        mut look: Look,
        form: &[&str],
        limit: &Limit<'_>,
        push: impl FnMut(&[u8]) -> bool,
    ) -> Result<(Entered, End), ChangesError> {
        look.head.base_commit = self.base_commit(
            &look.repository,
            &look.head.base_name,
            look.head.commit.as_deref(),
            look.other.as_deref(),
            limit,
        )?;
        look.private
            .copy_index(&look.repository.index, limit)
            .map_err(|halt| halted("index", halt))?;
        let (index, objects) = (look.private.index(), look.private.objects());
        let private = Private {
            index: Some(&index),
            objects: Some((&objects, &look.repository.objects)),
        };
        let skipped = self.enter_new(&look, private, limit)?;

        let against = look.head.base_commit.as_deref();
        let mut command = self.command(&look.repository, private);
        command
            .args([
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--submodule=short",
                "--ignore-submodules=dirty",
                "-M",
                "--inter-hunk-context=0",
                "--full-index",
                "--relative",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "-z",
            ])
            .args(form)
            .arg(against.unwrap_or(look.repository.empty_tree))
            .arg("--");
        let end = process::stream(
            command,
            None,
            &limit.within(self.config.command_limit),
            push,
        )
        .map_err(|halt| halted("diff", halt))?;
        still_there(look.admitted.as_ref())?;
        let head = look.head;
        Ok((Entered { head, skipped }, end))
    }
}

impl LocalChanges for GitLocalChanges {
    fn check(
        &self,
        folder: &str,
        target: &ChangesTarget,
        cancel: &Cancel,
    ) -> Result<Fingerprint, ChangesError> {
        let _running = self.enter()?;
        let look = self.look(folder, target, &self.limit(cancel))?;
        Ok(look.fingerprint)
    }

    fn read(
        &self,
        folder: &str,
        target: &ChangesTarget,
        cancel: &Cancel,
    ) -> Result<Changes, ChangesError> {
        let _running = self.enter()?;
        self.read_within(folder, target, &self.limit(cancel))
    }

    fn count(
        &self,
        folder: &str,
        target: &ChangesTarget,
        files: bool,
        cancel: &Cancel,
    ) -> Result<ChangesCount, ChangesError> {
        let _running = self.enter()?;
        let limit = self.limit(cancel);
        let limit = limit.within(self.config.count_limit);
        self.count_within(folder, target, files, &limit)
    }

    fn worktrees(&self, folder: &str, cancel: &Cancel) -> Result<Worktrees, ChangesError> {
        let _running = self.enter()?;
        self.worktrees_within(folder, &self.limit(cancel))
    }

    fn worktree(
        &self,
        folder: &str,
        path: &str,
        cancel: &Cancel,
    ) -> Result<Option<String>, ChangesError> {
        let _running = self.enter()?;
        let (.., worktree) = self.enter_worktree(folder, Some(path), &self.limit(cancel))?;
        Ok(worktree.map(|(path, _)| path))
    }

    fn file_base(
        &self,
        folder: &str,
        path: &FollowedPath,
        base: Option<&BaseName>,
        known: Option<&str>,
        max_bytes: usize,
        cancel: &Cancel,
    ) -> Result<FileBase, ChangesError> {
        let _running = self.enter()?;
        self.file_base_within(folder, path, base, known, max_bytes, &self.limit(cancel))
    }

    fn commit_file(
        &self,
        folder: &str,
        commit: &str,
        path: &str,
        max_bytes: usize,
        cancel: &Cancel,
    ) -> Result<CommitFile, ChangesError> {
        let _running = self.enter()?;
        self.commit_file_within(folder, commit, path, max_bytes, &self.limit(cancel))
    }

    fn shutdown(&self) {
        let running = self.running();
        self.stopped.store(true, Ordering::SeqCst);
        let _ = self
            .ended
            .wait_timeout_while(running, COMMAND_LIMIT, |running| *running > 0);
    }
}

fn still_there(admitted: Option<&Admitted>) -> Result<(), ChangesError> {
    admitted.map_or(Ok(()), Admitted::still_there)
}

fn failed(command: &'static str, status: Option<i32>) -> ChangesError {
    ChangesError::Failed { command, status }
}

fn halted(command: &'static str, halt: Halt) -> ChangesError {
    match halt {
        Halt::Time => ChangesError::TookTooLong,
        Halt::Cancelled => ChangesError::Cancelled,
        Halt::Broken => failed(command, None),
    }
}

fn old_git(needs: &'static str, (major, minor): (u32, u32)) -> ChangesError {
    ChangesError::OldGit {
        needs,
        found: format!("{major}.{minor}"),
    }
}

/// Whether `dot_git` is a repository's and `folder` is in its working tree rather than in it.
fn holds_repository(folder: &Path, dot_git: &Path) -> bool {
    !folder.starts_with(dot_git)
        && (dot_git.is_file() || dot_git.join("HEAD").symlink_metadata().is_ok())
}

/// Whether `folder` looks like a repository with no working tree of its own.
fn is_bare(folder: &Path) -> bool {
    folder.join("HEAD").is_file() && folder.join("objects").is_dir()
}

/// Whether `top` is `folder` or a folder that holds it, whatever path leads to either.
fn holds(top: &Path, folder: &Path) -> bool {
    let (Ok(top), Ok(folder)) = (fs::metadata(top), fs::canonicalize(folder)) else {
        return false;
    };
    folder.ancestors().any(|holder| {
        fs::metadata(holder).is_ok_and(|at| (at.dev(), at.ino()) == (top.dev(), top.ino()))
    })
}

/// The first of [`AUTOMATIC`] that `for-each-ref` listed, as its short name and its commit.
fn automatic(output: &[u8]) -> Option<(String, Option<String>)> {
    let lines = || {
        output.split(|byte| *byte == b'\n').filter_map(|line| {
            let mut fields = line.split(|byte| *byte == 0);
            Some((fields.next()?, fields.next()?, fields.next()?))
        })
    };
    AUTOMATIC.iter().find_map(|name| {
        // A pattern also matches the refs under it, so the name is compared whole.
        let (_, id, target) = lines().find(|(found, ..)| *found == name.as_bytes())?;
        let name = if target.is_empty() {
            name.as_bytes()
        } else {
            target
        };
        let short = name
            .strip_prefix(b"refs/remotes/")
            .or_else(|| name.strip_prefix(b"refs/heads/"))
            .unwrap_or(name);
        is_id(id).then(|| (lossy(short), Some(lossy(id))))
    })
}

fn hash_stat(hash: &mut Sha256, about: io::Result<Metadata>) {
    let Ok(about) = about else {
        hash.update([0]);
        return;
    };
    hash.update([1]);
    for part in [u64::from(about.mode()), about.size(), about.ino()] {
        hash.update(part.to_le_bytes());
    }
    for part in [
        about.mtime(),
        about.mtime_nsec(),
        about.ctime(),
        about.ctime_nsec(),
    ] {
        hash.update(part.to_le_bytes());
    }
}
