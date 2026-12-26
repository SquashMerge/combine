#![cfg(feature = "test-support")]
//! `GitLocalChanges` against the host's git, in scratch repositories with their own `HOME` and
//! git settings.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, FileTimes, OpenOptions};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use combined::adapters::git::{default_programs, GitConfig, GitLocalChanges};
use combined::model::{
    BaseName, ChangeStatus, ChangedFile, Changes, ChangesError, NotABase, Operation, BASE_MAX_BYTES,
};
use combined::ports::{Cancel, LocalChanges};
use combined::testing::{wait_until, write_executable, ShortTempDir};

const BOUND: Duration = Duration::from_secs(30);

/// A scratch folder with a repository, the home its git runs in and the daemon's data folder.
struct Scratch {
    temp: ShortTempDir,
    git: PathBuf,
    repo: PathBuf,
}

impl Scratch {
    /// A repository on `main` with no commit.
    fn empty() -> Scratch {
        let temp = ShortTempDir::new();
        let git = default_programs()
            .into_iter()
            .find(|path| path.is_file())
            .expect("these tests need git");
        for folder in ["home", "data", "repo"] {
            fs::create_dir(temp.path().join(folder)).unwrap();
        }
        let repo = temp.path().join("repo");
        let scratch = Scratch { temp, git, repo };
        scratch.git(&["init", "-q", "-b", "main"]);
        scratch
    }

    /// A repository with one commit of `f` and `g`.
    fn new() -> Scratch {
        let scratch = Scratch::empty();
        scratch.write("f", "one\ntwo\nthree\n");
        scratch.write("g", "four\nfive\nsix\n");
        scratch.commit("first");
        scratch
    }

    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    fn plain_git(&self, folder: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(&self.git);
        command
            .current_dir(folder)
            .args(args)
            .env_clear()
            .env("HOME", self.path("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid");
        command
    }

    fn git_in(&self, folder: &Path, args: &[&str]) -> String {
        let output = self.plain_git(folder, args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.repo, args)
    }

    fn write(&self, name: impl AsRef<Path>, content: impl AsRef<[u8]>) {
        let path = self.repo.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn append(&self, name: &str, content: &[u8]) {
        let path = self.path(name);
        let mut text = fs::read(&path).unwrap_or_default();
        text.extend_from_slice(content);
        fs::write(path, text).unwrap();
    }

    fn commit(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn config(&self) -> GitConfig {
        let mut config = GitConfig::new(self.path("data"), Some(self.path("home").into()));
        config.environment = vec![("GIT_CONFIG_NOSYSTEM".into(), "1".into())];
        config
    }

    fn adapter(&self) -> GitLocalChanges {
        GitLocalChanges::new(self.config()).unwrap()
    }

    /// The adapter with a script for git, which runs the real one as `$git`.
    fn with_script(&self, script: &str, change: impl FnOnce(&mut GitConfig)) -> GitLocalChanges {
        let path = self.path("git-script");
        let real = self.git.display();
        write_executable(&path, &format!("#!/bin/sh\ngit='{real}'\n{script}\n"));
        let mut config = self.config();
        config.programs = vec![path];
        change(&mut config);
        GitLocalChanges::new(config).unwrap()
    }

    fn read_folder(&self, folder: &Path, base: &str) -> Result<Changes, ChangesError> {
        let base = BaseName::parse(base).unwrap();
        self.adapter()
            .read(folder.to_str().unwrap(), base.as_ref(), &Cancel::default())
    }

    fn read_base(&self, base: &str) -> Result<Changes, ChangesError> {
        self.read_folder(&self.repo, base)
    }

    fn read(&self) -> Changes {
        self.read_base("").unwrap()
    }

    fn check(&self, folder: &Path, adapter: &GitLocalChanges) -> String {
        adapter
            .check(folder.to_str().unwrap(), None, &Cancel::default())
            .unwrap()
            .0
    }

    /// How many private indexes are left.
    fn private_folders(&self) -> usize {
        fs::read_dir(self.path("data/changes")).unwrap().count()
    }
}

fn paths(changes: &Changes) -> Vec<&str> {
    changes
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect()
}

fn summary(changes: &Changes) -> Vec<(&str, ChangeStatus, u64, u64)> {
    changes
        .files
        .iter()
        .map(|file| {
            (
                file.path.as_str(),
                file.status,
                file.additions,
                file.deletions,
            )
        })
        .collect()
}

fn file<'a>(changes: &'a Changes, path: &str) -> &'a ChangedFile {
    changes
        .files
        .iter()
        .find(|file| file.path == path)
        .unwrap_or_else(|| panic!("no {path:?} in {:?}", paths(changes)))
}

use ChangeStatus::{Added, Deleted, Modified, Renamed};

#[test]
fn everything_since_the_base_is_one_diff() {
    let scratch = Scratch::new();
    scratch.git(&["switch", "-q", "-c", "work"]);
    scratch.write("f", "one\n2\nthree\n");
    scratch.write("committed", "c\n");
    scratch.commit("second");
    scratch.write("f", "one\n2\nthree\nfour\n");
    scratch.write("staged", "s\n");
    scratch.git(&["add", "staged"]);
    scratch.write("g", "four\nsix\n");
    scratch.write("new/file", "n\n");

    let changes = scratch.read();
    assert_eq!(
        summary(&changes),
        [
            ("committed", Added, 1, 0),
            ("f", Modified, 2, 1),
            ("g", Modified, 0, 1),
            ("new/file", Added, 1, 0),
            ("staged", Added, 1, 0),
        ]
    );
    assert!(!changes.truncated);
    assert_eq!(changes.omitted_new, 0);
    assert_eq!(changes.head.branch.as_deref(), Some("work"));
    assert_eq!(changes.head.base_name, "main");
    assert_eq!(
        changes.head.base_commit,
        Some(scratch.git(&["rev-parse", "main"]))
    );
    let new = &file(&changes, "new/file").patch;
    assert!(
        new.starts_with("diff --git a/new/file b/new/file\n"),
        "{new}"
    );
    assert!(new.ends_with("@@ -0,0 +1 @@\n+n\n"), "{new}");
}

#[test]
fn a_change_undone_in_the_file_shows_nothing() {
    let scratch = Scratch::new();
    scratch.git(&["switch", "-q", "-c", "work"]);
    scratch.write("f", "changed\n");
    scratch.commit("second");
    scratch.write("g", "changed\n");
    scratch.git(&["add", "g"]);
    scratch.write("f", "one\ntwo\nthree\n");
    scratch.write("g", "four\nfive\nsix\n");
    assert_eq!(scratch.read().files, []);
}

#[test]
fn the_automatic_base_is_where_the_branch_began() {
    let scratch = Scratch::new();
    let began = scratch.git(&["rev-parse", "HEAD"]);
    scratch.git(&["switch", "-q", "-c", "work"]);
    scratch.write("mine", "m\n");
    scratch.commit("mine");
    // The default branch moves on, and its work is never shown.
    scratch.git(&["switch", "-q", "main"]);
    scratch.write("theirs", "t\n");
    let moved = scratch.commit("theirs");
    scratch.git(&["switch", "-q", "work"]);
    let compares = |name: &str, commit: &str, shown: &[&str]| {
        let changes = scratch.read();
        assert_eq!(changes.head.base_name, name);
        assert_eq!(changes.head.base_commit.as_deref(), Some(commit), "{name}");
        assert_eq!(paths(&changes), shown, "{name}");
    };

    compares("main", &began, &["mine"]);

    scratch.git(&["update-ref", "refs/remotes/origin/master", &moved]);
    compares("origin/master", &began, &["mine"]);

    scratch.git(&["update-ref", "refs/remotes/origin/trunk", &moved]);
    scratch.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/trunk",
    ]);
    compares("origin/trunk", &began, &["mine"]);

    scratch.git(&["symbolic-ref", "-d", "refs/remotes/origin/HEAD"]);
    scratch.git(&["update-ref", "-d", "refs/remotes/origin/master"]);
    scratch.git(&["branch", "-q", "-D", "main"]);
    // A branch under the name isn't the name.
    scratch.git(&["branch", "-q", "main/next"]);
    scratch.write("unsaved", "u\n");
    let changes = scratch.read();
    assert_eq!(changes.head.base_name, "HEAD");
    assert_eq!(changes.head.base_commit, changes.head.commit);
    assert_eq!(paths(&changes), ["unsaved"]);
}

#[test]
fn a_typed_base_is_resolved_or_named() {
    let scratch = Scratch::new();
    let first = scratch.git(&["rev-parse", "HEAD"]);
    scratch.git(&["tag", "-a", "-m", "v", "v1"]);
    scratch.write("second", "2\n");
    let second = scratch.commit("second");

    for base in ["v1", &first[..10], "HEAD~1"] {
        let changes = scratch.read_base(base).unwrap();
        assert_eq!(changes.head.base_name, base);
        assert_eq!(changes.head.base_commit.as_ref(), Some(&first), "{base}");
        assert_eq!(paths(&changes), ["second"], "{base}");
    }
    let uncommitted = scratch.read_base("HEAD").unwrap();
    assert_eq!(uncommitted.head.base_commit, Some(second));
    assert_eq!(uncommitted.files, []);

    for base in ["nothing", "^HEAD"] {
        assert_eq!(
            scratch.read_base(base),
            Err(ChangesError::UnknownBase(base.to_string()))
        );
    }
    scratch.git(&["switch", "-q", "--orphan", "apart"]);
    scratch.write("alone", "a\n");
    scratch.commit("apart");
    let error = scratch.read_base("v1").unwrap_err();
    assert_eq!(error, ChangesError::NoCommonCommit("v1".to_string()));
    assert_eq!(
        error.to_string(),
        "\"v1\" and this branch have no commit in common."
    );
}

#[test]
fn a_base_is_only_a_name() {
    let longest = "a".repeat(BASE_MAX_BYTES);
    let too_long = "a".repeat(BASE_MAX_BYTES + 1);
    for name in [
        "HEAD",
        "HEAD~2",
        "fix/#479",
        "feat/\u{f1}",
        "v1.0",
        "1a2b3c4",
        &longest,
    ] {
        let parsed = BaseName::parse(name).unwrap().unwrap();
        assert_eq!(parsed.as_str(), name);
    }
    assert_eq!(BaseName::parse(""), Ok(None));
    for name in [
        "--output=x",
        "-x",
        "HEAD:file",
        ":/x",
        "a..b",
        "x@{1}",
        "v1^{tree}",
        "a b",
        "a\tb",
        "a\nb",
        "a\u{7f}",
        "a\\b",
        &too_long,
    ] {
        assert_eq!(BaseName::parse(name), Err(NotABase), "{name:?}");
    }
}

#[test]
fn a_repository_without_commits_or_index_reads() {
    let scratch = Scratch::empty();
    // No commit, and no index.
    scratch.write("a", "a\n");
    let changes = scratch.read();
    assert_eq!(summary(&changes), [("a", Added, 1, 0)]);
    assert_eq!(changes.head.commit, None);
    assert_eq!(changes.head.base_commit, None);
    assert_eq!(changes.head.branch.as_deref(), Some("main"));
    assert_eq!(scratch.read_base("HEAD").unwrap().files, changes.files);

    scratch.commit("first");
    fs::remove_file(scratch.repo.join(".git/index")).unwrap();
    // Without an index every file is untracked, and the same as the commit's.
    scratch.write("b", "b\n");
    assert_eq!(paths(&scratch.read()), ["b"]);

    scratch.git(&["reset", "-q"]);
    scratch.git(&["switch", "-q", "--detach"]);
    assert_eq!(scratch.read().head.branch, None);
}

#[test]
fn a_repository_with_sha256_objects_reads() {
    let scratch = Scratch::empty();
    fs::remove_dir_all(scratch.repo.join(".git")).unwrap();
    scratch.git(&["init", "-q", "-b", "main", "--object-format=sha256"]);
    scratch.write("a", "a\n");
    assert_eq!(summary(&scratch.read()), [("a", Added, 1, 0)]);
    let commit = scratch.commit("first");
    assert_eq!(commit.len(), 64);
    scratch.write("empty", "");
    let changes = scratch.read();
    assert_eq!(summary(&changes), [("empty", Added, 0, 0)]);
    assert_eq!(changes.head.base_commit, Some(commit));
}

#[test]
fn renames_are_found_also_onto_new_files() {
    let scratch = Scratch::new();
    let body: String = (0..40).map(|line| format!("line {line}\n")).collect();
    scratch.write("staged-from", &body);
    scratch.write("moved-from", body.replace("line", "row"));
    scratch.commit("two more");
    scratch.git(&["mv", "staged-from", "staged-to"]);
    fs::rename(
        scratch.repo.join("moved-from"),
        scratch.repo.join("moved-to"),
    )
    .unwrap();
    scratch.write("moved-to", body.replace("line", "row") + "one more\n");

    let changes = scratch.read_base("HEAD").unwrap();
    assert_eq!(
        summary(&changes),
        [("moved-to", Renamed, 1, 0), ("staged-to", Renamed, 0, 0)]
    );
    assert_eq!(
        file(&changes, "moved-to").old_path.as_deref(),
        Some("moved-from")
    );
    assert_eq!(
        file(&changes, "staged-to").old_path.as_deref(),
        Some("staged-from")
    );
    assert!(!file(&changes, "staged-to").patch.contains("\nindex "));
}

#[test]
fn odd_names_keep_their_paths() {
    let scratch = Scratch::new();
    let mut names = [
        "with space",
        "with\ttab",
        "with\"quote",
        "accent-\u{e9}",
        "with\nnewline",
        "x b/y",
        "-leading",
        ":(top)magic",
    ];
    for name in names {
        scratch.write(name, "tracked\n");
    }
    scratch.commit("odd names");
    for name in names {
        scratch.write(name, "changed\n");
        scratch.write(format!("{name} new"), "new\n");
    }
    names.sort_unstable();
    let changes = scratch.read();
    let mut expected: Vec<String> = names
        .iter()
        .flat_map(|name| [name.to_string(), format!("{name} new")])
        .collect();
    expected.sort();
    assert_eq!(paths(&changes), expected);
    for changed in &changes.files {
        let line = if changed.path.ends_with(" new") {
            "\n+new\n"
        } else {
            "\n+changed\n"
        };
        assert!(changed.patch.contains(line), "{:?}", changed.path);
    }
}

#[test]
fn special_files_show_as_headers() {
    let scratch = Scratch::new();
    scratch.write("becomes-link", "was a file\n");
    scratch.write("mode", "#!/bin/sh\n");
    scratch.commit("more");
    scratch.write("binary", b"a\0b\n");
    scratch.write("huge", "line of text\n".repeat(2_500_000));
    symlink("/dev/zero", scratch.repo.join("link")).unwrap();
    assert!(Command::new("/usr/bin/mkfifo")
        .arg(scratch.repo.join("fifo"))
        .status()
        .unwrap()
        .success());
    fs::remove_file(scratch.repo.join("becomes-link")).unwrap();
    symlink("f", scratch.repo.join("becomes-link")).unwrap();
    fs::set_permissions(scratch.repo.join("mode"), fs::Permissions::from_mode(0o755)).unwrap();
    scratch.write("empty", "");

    let started = Instant::now();
    let changes = scratch.read();
    assert!(started.elapsed() < BOUND);
    assert_eq!(
        summary(&changes),
        [
            ("becomes-link", Modified, 1, 1),
            ("binary", Added, 0, 0),
            ("empty", Added, 0, 0),
            ("huge", Added, 0, 0),
            ("link", Added, 1, 0),
            ("mode", Modified, 0, 0),
        ]
    );
    for name in ["binary", "huge"] {
        let special = file(&changes, name);
        assert!(special.binary, "{name}");
        assert!(!special.patch.contains("@@"), "{name}");
    }
    assert!(file(&changes, "link").patch.contains("\n+/dev/zero\n"));
    let replaced = &file(&changes, "becomes-link").patch;
    assert_eq!(replaced.matches("diff --git ").count(), 2, "{replaced}");
    assert!(file(&changes, "mode").patch.contains("new mode 100755"));
}

#[test]
fn content_never_ends_a_file() {
    let scratch = Scratch::new();
    scratch.write("latin", b"caf\xe9\n");
    scratch.write("no-newline", "last");
    scratch.write("crlf", "a\r\nb\r\n");
    scratch.write("patch", "diff --git a/x b/x\n@@ -1 +1 @@\n-a\n+b\n");

    let changes = scratch.read();
    assert_eq!(
        summary(&changes),
        [
            ("crlf", Added, 2, 0),
            ("latin", Added, 1, 0),
            ("no-newline", Added, 1, 0),
            ("patch", Added, 4, 0),
        ]
    );
    assert!(file(&changes, "latin").patch.contains("+caf\u{fffd}\n"));
    assert!(file(&changes, "crlf").patch.contains("+a\r\n+b\r\n"));
    assert!(file(&changes, "no-newline")
        .patch
        .ends_with("+last\n\\ No newline at end of file\n"));
}

#[test]
fn submodules_are_one_line() {
    let scratch = Scratch::new();
    let inner = scratch.path("inner");
    scratch.git(&["init", "-q", "-b", "main", inner.to_str().unwrap()]);
    fs::write(inner.join("s"), "s\n").unwrap();
    scratch.git_in(&inner, &["add", "s"]);
    scratch.git_in(&inner, &["commit", "-q", "-m", "s"]);
    scratch.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        inner.to_str().unwrap(),
        "sub",
    ]);
    scratch.commit("submodule");
    let sub = scratch.repo.join("sub");
    fs::write(sub.join("s"), "moved\n").unwrap();
    scratch.git_in(&sub, &["commit", "-q", "-a", "-m", "moved"]);
    fs::write(sub.join("s"), "dirty\n").unwrap();
    let mark = scratch.path("mark");
    let script = scratch.path("mark.sh");
    write_executable(&script, &format!("#!/bin/sh\ntouch '{}'\n", mark.display()));
    scratch.git_in(
        &sub,
        &["config", "core.fsmonitor", script.to_str().unwrap()],
    );
    scratch.git(&["init", "-q", "nested"]);
    scratch.write("nested/inside", "n\n");

    let changes = scratch.read_base("HEAD").unwrap();
    assert_eq!(summary(&changes), [("sub", Modified, 1, 1)]);
    let patch = &file(&changes, "sub").patch;
    assert_eq!(patch.matches("Subproject commit").count(), 2, "{patch}");
    assert!(!mark.exists(), "git ran inside the submodule");
    scratch.git_in(&sub, &["status"]);
    assert!(mark.exists(), "the setting would have run");
}

#[test]
fn a_merge_under_way_is_named() {
    let scratch = Scratch::new();
    scratch.git(&["switch", "-q", "-c", "side"]);
    scratch.write("f", "side\n");
    scratch.write("g", "side\n");
    scratch.commit("side");
    scratch.git(&["switch", "-q", "main"]);
    scratch.write("f", "main\n");
    scratch.write("g", "main\n");
    scratch.commit("main");

    let under_way = |args: &[&str], operation| {
        let status = scratch.plain_git(&scratch.repo, args).output().unwrap();
        assert!(!status.status.success(), "{args:?} didn't conflict");
        fs::remove_file(scratch.repo.join("g")).unwrap();
        let changes = scratch.read_base("HEAD").unwrap();
        assert_eq!(changes.head.doing, Some(operation), "{args:?}");
        assert_eq!(changes.head.conflicts, 2, "{args:?}");
        assert_eq!(paths(&changes), ["f", "g"], "{args:?}");
        assert_eq!(file(&changes, "g").status, Deleted);
        assert!(file(&changes, "f").patch.contains("\n+<<<<<<< "));
    };
    under_way(&["merge", "side"], Operation::Merge);
    scratch.git(&["merge", "--abort"]);
    under_way(&["rebase", "side"], Operation::Rebase);
    scratch.git(&["rebase", "--abort"]);
    under_way(&["cherry-pick", "side"], Operation::CherryPick);
    scratch.git(&["cherry-pick", "--abort"]);
    assert_eq!(scratch.read().head.doing, None);
}

#[test]
fn large_changes_are_cut_and_counted() {
    let scratch = Scratch::new();
    for at in 0..1204 {
        scratch.write(format!("new/{at:04}"), "n\n");
    }
    let changes = scratch.read();
    assert_eq!(changes.files.len(), 1000);
    assert_eq!(changes.omitted_new, 204);
    assert!(!changes.truncated);

    let scratch = Scratch::new();
    for at in 0..2001 {
        scratch.write(format!("many/{at:04}"), "one\n");
    }
    scratch.commit("many");
    for at in 0..2001 {
        scratch.write(format!("many/{at:04}"), "two\n");
    }
    let changes = scratch.read_base("HEAD").unwrap();
    assert_eq!(changes.files.len(), 2000);
    assert!(changes.truncated);
    assert_eq!(changes.files[1999].path, "many/1999");

    let scratch = Scratch::new();
    scratch.write("long", "a line of some length\n".repeat(20_000));
    // Quotes and tabs take two and six bytes of JSON.
    scratch.write("quoted", "\"\t\"\t\"\t\"\t\"\t\"\t\n".repeat(10_000));
    scratch.write("short", "s\n");
    let changes = scratch.read();
    for (name, lines) in [("long", 20_000), ("quoted", 10_000)] {
        let cut = file(&changes, name);
        assert!(cut.truncated, "{name}");
        assert_eq!(cut.additions, lines, "{name}");
        assert!(
            serde_json::to_vec(cut).unwrap().len() <= 262_144,
            "{name}: {}",
            serde_json::to_vec(cut).unwrap().len()
        );
    }
    // 192 KiB of JSON, which counts a newline as six bytes, as `diff.js` does.
    assert!(file(&changes, "long").patch.len() > 150_000);
    assert!(!file(&changes, "short").truncated);
    assert!(!changes.truncated);

    let scratch = Scratch::new();
    for at in 0..80 {
        scratch.write(
            format!("big/{at:02}"),
            "a line of some length\n".repeat(9_000),
        );
    }
    let changes = scratch.read();
    let bytes: usize = changes
        .files
        .iter()
        .map(|file| serde_json::to_vec(file).unwrap().len())
        .sum();
    assert!(changes.truncated);
    assert!(changes.files.len() < 80);
    assert!(bytes <= 12 * 1024 * 1024 && bytes > 11 * 1024 * 1024);
}

#[test]
fn worktrees_and_subfolders_read_their_own() {
    let scratch = Scratch::new();
    scratch.write("a:b/inside", "i\n");
    scratch.commit("folder");
    let tree = scratch.path("tree");
    scratch.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "other",
        tree.to_str().unwrap(),
    ]);
    fs::write(tree.join("f"), "in the other tree\n").unwrap();
    scratch.write("g", "in the first tree\n");
    let changes = scratch.read_folder(&tree, "").unwrap();
    assert_eq!(paths(&changes), ["f"]);
    assert_eq!(changes.head.branch.as_deref(), Some("other"));
    assert_eq!(paths(&scratch.read()), ["g"]);
    assert_eq!(scratch.read().head.prefix, "");

    scratch.write("a:b/inside", "changed\n");
    scratch.write("a:b/new", "n\n");
    let linked = scratch.path("linked");
    symlink(&scratch.repo, &linked).unwrap();
    for folder in [scratch.repo.join("a:b"), linked.join("a:b")] {
        let changes = scratch.read_folder(&folder, "").unwrap();
        assert_eq!(paths(&changes), ["inside", "new"], "{}", folder.display());
        assert_eq!(changes.head.prefix, "a:b/", "{}", folder.display());
    }
    fs::set_permissions(
        scratch.repo.join("a:b/inside"),
        fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    assert_eq!(
        scratch.read_folder(&scratch.repo.join("a:b"), ""),
        Err(ChangesError::CantOpen("inside".to_string()))
    );
    fs::set_permissions(
        scratch.repo.join("a:b/inside"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();

    scratch.git(&["update-index", "--split-index"]);
    scratch.write(".git/index.lock", "");
    assert_eq!(paths(&scratch.read()), ["a:b/inside", "a:b/new", "g"]);
}

#[test]
fn what_cannot_be_read_is_said() {
    let scratch = Scratch::new();
    let plain = scratch.path("plain");
    let bare = scratch.path("bare");
    fs::create_dir(&plain).unwrap();
    scratch.git(&["init", "-q", "--bare", bare.to_str().unwrap()]);
    // A folder dressed as a bare repository, with a program in its settings.
    let dressed = scratch.path("dressed");
    fs::create_dir_all(dressed.join("objects")).unwrap();
    fs::create_dir(dressed.join("refs")).unwrap();
    fs::write(dressed.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(
        dressed.join("config"),
        "[core]\n\tbare = false\n\tworktree = .\n\tfsmonitor = /bin/false\n",
    )
    .unwrap();
    let inner = scratch.repo.join("inner.git");
    scratch.git(&["init", "-q", "--bare", inner.to_str().unwrap()]);
    for folder in [&plain, &bare, &dressed, &scratch.repo.join(".git"), &inner] {
        assert_eq!(
            scratch.read_folder(folder, ""),
            Err(ChangesError::NoRepository),
            "{}",
            folder.display()
        );
    }

    let read = |adapter: GitLocalChanges| {
        adapter.read(scratch.repo.to_str().unwrap(), None, &Cancel::default())
    };
    let mut config = scratch.config();
    config
        .environment
        .push(("GIT_TEST_ASSUME_DIFFERENT_OWNER".into(), "1".into()));
    config.owns = Some(|_| false);
    let error = read(GitLocalChanges::new(config).unwrap()).unwrap_err();
    assert_eq!(error, ChangesError::OtherOwner);
    assert_eq!(
        error.to_string(),
        "Git doesn't trust this repository, because another user owns it."
    );

    let mut config = scratch.config();
    config.programs = vec![scratch.path("no-git")];
    assert_eq!(
        read(GitLocalChanges::new(config).unwrap()),
        Err(ChangesError::NoGit)
    );

    let versioned = |version: &str| {
        let script = format!(
            "if [ \"$1\" = --version ]; then echo git version {version}; else exec \"$git\" \"$@\"; fi"
        );
        read(scratch.with_script(&script, |_| {}))
    };
    assert_eq!(
        versioned("2.30.1").unwrap_err().to_string(),
        "Combine needs git 2.38 or later; this host has 2.30."
    );
    assert!(versioned("2.44.0").is_ok());
    // Either of these alone makes git fetch what is missing.
    for (key, value) in [
        ("remote.origin.partialclonefilter", "blob:none"),
        ("remote.origin.promisor", "true"),
        ("extensions.partialclone", "origin"),
    ] {
        scratch.git(&["config", key, value]);
        assert_eq!(
            versioned("2.44.0").unwrap_err().to_string(),
            "Combine needs git 2.45 or later; this host has 2.44.",
            "{key}"
        );
        scratch.git(&["config", "--unset", key]);
    }
}

#[test]
fn a_partial_clone_without_the_bases_files_says_so() {
    let scratch = Scratch::new();
    scratch.write("f", "changed\n");
    scratch.commit("second");
    scratch.git(&["config", "uploadpack.allowFilter", "true"]);
    let clone = scratch.path("clone");
    let url = format!("file://{}", scratch.repo.display());
    scratch.git(&[
        "clone",
        "-q",
        "--filter=blob:none",
        &url,
        clone.to_str().unwrap(),
    ]);
    let error = scratch.read_folder(&clone, "HEAD~1").unwrap_err();
    assert_eq!(error, ChangesError::NotDownloaded("HEAD~1".to_string()));
    assert_eq!(scratch.read_folder(&clone, "HEAD").unwrap().files, []);
}

/// Sets when `path` was last written.
fn set_modified(path: &Path, when: SystemTime) {
    OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(when))
        .unwrap();
}

#[test]
fn a_save_as_old_as_the_index_is_seen() {
    let scratch = Scratch::new();
    scratch.git(&["config", "core.trustctime", "false"]);
    let then = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    scratch.write("f", "aaa\n");
    set_modified(&scratch.repo.join("f"), then);
    scratch.commit("aaa");
    set_modified(&scratch.repo.join(".git/index"), then);
    // The same size, in the same instant: only the index's own time makes git look.
    scratch.write("f", "bbb\n");
    set_modified(&scratch.repo.join("f"), then);

    let changes = scratch.read_base("HEAD").unwrap();
    assert_eq!(summary(&changes), [("f", Modified, 1, 1)]);
}

#[test]
fn one_bad_file_doesnt_hide_the_rest() {
    let scratch = Scratch::new();
    scratch.write("vanishes", "v\n");
    scratch.write("closed", "c\n");
    scratch.write("kept", "k\n");
    fs::set_permissions(
        scratch.repo.join("closed"),
        fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let vanishes = scratch.repo.join("vanishes");
    let script = format!(
        "\"$git\" \"$@\"\ncode=$?\ncase \" $* \" in *' status '*) rm -f '{}';; esac\nexit $code",
        vanishes.display()
    );
    let folder = scratch.repo.to_str().unwrap();
    let changes = scratch
        .with_script(&script, |_| {})
        .read(folder, None, &Cancel::default())
        .unwrap();
    assert_eq!(paths(&changes), ["kept"]);
    assert_eq!(changes.omitted_new, 1);
    fs::remove_file(scratch.repo.join("closed")).unwrap();

    scratch.write("f", "changed\n");
    fs::set_permissions(scratch.repo.join("f"), fs::Permissions::from_mode(0o000)).unwrap();
    let error = scratch.read_base("").unwrap_err();
    assert_eq!(error, ChangesError::CantOpen("f".to_string()));
    assert_eq!(error.to_string(), "Git can't open \"f\".");

    fs::remove_file(scratch.repo.join("f")).unwrap();
    let mkfifo = |path: PathBuf| {
        let made = Command::new("/usr/bin/mkfifo").arg(path).status().unwrap();
        assert!(made.success());
    };
    mkfifo(scratch.repo.join("f"));
    let started = Instant::now();
    assert_eq!(
        scratch.read_base(""),
        Err(ChangesError::CantOpen("f".to_string()))
    );
    assert!(started.elapsed() < BOUND);

    let index = scratch.repo.join(".git/index");
    let bounded = || {
        let mut config = scratch.config();
        config.command_limit = Duration::from_secs(2);
        let started = Instant::now();
        let read = GitLocalChanges::new(config)
            .unwrap()
            .read(folder, None, &Cancel::default());
        assert!(started.elapsed() < BOUND);
        assert_eq!(scratch.private_folders(), 0);
        read
    };
    fs::remove_file(&index).unwrap();
    mkfifo(index.clone());
    assert!(bounded().is_err());
    fs::remove_file(&index).unwrap();
    symlink("/dev/zero", &index).unwrap();
    assert!(bounded().is_err());
}

/// Every program a repository or a user can name, each leaving its own mark, as settings for a
/// configuration file.
fn programs(script: &Path) -> Vec<u8> {
    let script = script.display();
    let mut text = format!(
        "[core]\n\tfsmonitor = {script} fsmonitor\n\tpager = {script} pager\n\
         \teditor = {script} editor\n\
         [diff]\n\texternal = {script} external\n\
         [diff \"drv\"]\n\tcommand = {script} driver\n\ttextconv = {script} textconv\n"
    )
    .into_bytes();
    for (name, tag) in FILTERS {
        text.extend_from_slice(b"[filter \"");
        text.extend_from_slice(name);
        let variable = if tag == "process" { "process" } else { "clean" };
        text.extend_from_slice(
            format!(
                "\"]\n\t{variable} = {script} {tag}\n\tsmudge = {script} smudge\n\
                 \trequired = true\n"
            )
            .as_bytes(),
        );
    }
    for (at, (name, _)) in FILTERS.iter().enumerate() {
        text.extend_from_slice(b"[hook \"");
        text.extend_from_slice(name);
        text.extend_from_slice(
            format!("\"]\n\tcommand = {script} hook-{at}\n\tevent = post-index-change\n")
                .as_bytes(),
        );
    }
    text
}

/// Filter and hook names git allows, with the mark each leaves.
const FILTERS: [(&[u8], &str); 6] = [
    (b"a.b", "dotted"),
    (b"x=y", "equals"),
    (b"sp ace", "spaced"),
    (b"CAPS", "capitals"),
    (b"n\xffn", "bytes"),
    (b"proc", "process"),
];

/// Files each filter and diff driver applies to, changed and new.
fn filtered_files(scratch: &Scratch, attributes: &str) {
    let mut text = b"*.drv diff=drv\n".to_vec();
    for (name, tag) in FILTERS {
        // An attribute's value holds no space.
        if !name.contains(&b' ') {
            text.extend_from_slice(format!("*.{tag} filter=").as_bytes());
            text.extend_from_slice(name);
            text.push(b'\n');
        }
    }
    let names = FILTERS.map(|(_, tag)| tag).into_iter().chain(["drv"]);
    for tag in names.clone() {
        scratch.write(format!("tracked.{tag}"), "tracked\n");
    }
    scratch.commit("filtered");
    for tag in names {
        scratch.write(format!("tracked.{tag}"), "changed, and longer\n");
        scratch.write(format!("new.{tag}"), "new\n");
    }
    fs::write(scratch.repo.join(attributes), text).unwrap();
}

fn marking_script(scratch: &Scratch) -> (PathBuf, PathBuf) {
    let mark = scratch.path("mark");
    let script = scratch.path("mark.sh");
    write_executable(
        &script,
        &format!(
            "#!/bin/sh\necho \"$1\" >> '{}'\ncat 2>/dev/null\n",
            mark.display()
        ),
    );
    (script, mark)
}

fn marks(mark: &Path) -> Vec<String> {
    let mut marks: Vec<String> = fs::read_to_string(mark)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    marks.sort();
    marks.dedup();
    marks
}

/// Checks and reads, and finds that nothing ran; then finds that plain git runs the programs.
fn runs_nothing(scratch: &Scratch, mark: &Path, expected: &[&str]) -> Changes {
    let adapter = scratch.adapter();
    let folder = scratch.repo.to_str().unwrap();
    adapter.check(folder, None, &Cancel::default()).unwrap();
    let changes = adapter.read(folder, None, &Cancel::default()).unwrap();
    assert_eq!(marks(mark), Vec::<String>::new());

    for args in [
        &["status"][..],
        // One file each: a filter that only marks fails the whole of a wider diff.
        &["diff", "HEAD", "--", "tracked.dotted"],
        &["diff", "--no-ext-diff", "HEAD", "--", "tracked.drv"],
        &["add", "-A"],
    ] {
        let _ = scratch.plain_git(&scratch.repo, args).output().unwrap();
    }
    let ran = marks(mark);
    for tag in expected {
        assert!(ran.iter().any(|ran| ran == tag), "{tag} in {ran:?}");
    }
    changes
}

#[test]
fn nothing_a_repository_names_runs() {
    let scratch = Scratch::new();
    let (script, mark) = marking_script(&scratch);
    filtered_files(&scratch, ".gitattributes");
    fs::copy(
        scratch.repo.join(".gitattributes"),
        scratch.repo.join(".git/info/attributes"),
    )
    .unwrap();
    let hooks = scratch.path("repo/.git/hooks/post-index-change");
    write_executable(
        &hooks,
        &format!("#!/bin/sh\nexec '{}' hook-file\n", script.display()),
    );
    scratch.append("repo/.git/config", &programs(&script));

    let version = scratch.git(&["--version"]);
    let named_hooks = version
        .split(['.', ' '])
        .nth(3)
        .and_then(|minor| minor.parse::<u32>().ok())
        .is_some_and(|minor| minor >= 54);
    let mut expected = vec![
        "fsmonitor",
        "external",
        "textconv",
        "dotted",
        "equals",
        "capitals",
        "bytes",
        "process",
    ];
    // Git before 2.54 knows no hook named in the settings.
    expected.push(if named_hooks { "hook-0" } else { "hook-file" });
    let changes = runs_nothing(&scratch, &mark, &expected);
    assert_eq!(changes.files.len(), 2 * (FILTERS.len() + 1) + 1);
}

#[test]
fn the_users_filters_dont_run_either() {
    let scratch = Scratch::new();
    let (script, mark) = marking_script(&scratch);
    filtered_files(&scratch, ".gitattributes");
    let ignore = scratch.path("home/ignore");
    fs::write(&ignore, "ignored-by-the-user\n").unwrap();
    let mut settings = programs(&script);
    settings
        .extend_from_slice(format!("[core]\n\texcludesFile = {}\n", ignore.display()).as_bytes());
    fs::write(scratch.path("home/.gitconfig"), settings).unwrap();
    scratch.write("ignored-by-the-user", "i\n");

    let changes = runs_nothing(&scratch, &mark, &["dotted", "bytes", "external"]);
    assert!(!paths(&changes).contains(&"ignored-by-the-user"));
}

/// Every file and folder of the repository's `.git`, with its bytes and its modified time.
fn snapshot(folder: &Path) -> BTreeMap<OsString, (Vec<u8>, i64, i64)> {
    let mut found = BTreeMap::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let about = fs::symlink_metadata(&path).unwrap();
            let bytes = if about.is_dir() {
                folders.push(path.clone());
                Vec::new()
            } else {
                fs::read(&path).unwrap()
            };
            // Git refreshes a shared index file's time whenever it reads it.
            let shared = path
                .file_name()
                .is_some_and(|name| name.as_bytes().starts_with(b"sharedindex."));
            let time = if shared {
                (0, 0)
            } else {
                (about.mtime(), about.mtime_nsec())
            };
            found.insert(path.into_os_string(), (bytes, time.0, time.1));
        }
    }
    found
}

fn leaves_it_as_it_was(scratch: &Scratch, shown: &[&str]) {
    let git = scratch.repo.join(".git");
    let before = snapshot(&git);
    let adapter = scratch.adapter();
    scratch.check(&scratch.repo, &adapter);
    let changes = adapter
        .read(scratch.repo.to_str().unwrap(), None, &Cancel::default())
        .unwrap();
    assert_eq!(paths(&changes), shown);
    let after = snapshot(&git);
    let changed: Vec<&OsStr> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .map(OsString::as_os_str)
        .collect();
    assert_eq!(changed, Vec::<&OsStr>::new());
    assert_eq!(scratch.private_folders(), 0);
}

#[test]
fn the_repository_is_never_written() {
    let scratch = Scratch::new();
    scratch.git(&["config", "core.splitIndex", "true"]);
    scratch.git(&["update-index", "--split-index"]);
    scratch.write("f", "changed\n");
    scratch.write("g", "four\nfive\nsix\n");
    scratch.write("new", "n\n");
    leaves_it_as_it_was(&scratch, &["f", "new"]);

    // A sparse index with a path staged outside the cone, which git holds in trees it would
    // have to make; also with the setting that says the index isn't sparse, and in a folder
    // whose name an alternates list would cut.
    for sparse in ["true", "false"] {
        let mut scratch = Scratch::new();
        let moved = scratch.path("re:po\"");
        fs::rename(&scratch.repo, &moved).unwrap();
        scratch.repo = moved;
        scratch.write("in/kept", "k\n");
        scratch.write("out/deep/left", "l\n");
        scratch.commit("folders");
        scratch.git(&["sparse-checkout", "init", "--cone", "--sparse-index"]);
        scratch.git(&["sparse-checkout", "set", "in"]);
        // Staged with no file, so the index can keep the folder as one tree beside it.
        let staged = scratch.path("staged");
        fs::write(&staged, "s\n").unwrap();
        let blob = scratch.git(&["hash-object", "-w", staged.to_str().unwrap()]);
        let entry = format!("100644,{blob},out/deep/staged");
        scratch.git(&["update-index", "--add", "--cacheinfo", &entry]);
        // `sparse-checkout` keeps the setting in the worktree's own file.
        scratch.git(&["config", "--worktree", "index.sparse", sparse]);
        scratch.write("in/new", "n\n");

        let files = |folder: &Path| {
            let found = snapshot(folder);
            found.into_keys().collect::<Vec<_>>()
        };
        let objects = scratch.repo.join(".git/objects");
        if sparse == "true" {
            leaves_it_as_it_was(&scratch, &["in/new"]);
        } else {
            // Git expands the index, and touches the trees it already has.
            let before = files(&objects);
            assert_eq!(paths(&scratch.read()), ["in/new"]);
            assert_eq!(files(&objects), before);
        }
    }
}

#[test]
fn settings_dont_change_the_diff() {
    let scratch = Scratch::new();
    let body: String = (0..30).map(|line| format!("line {line}\n")).collect();
    for name in ["one", "two"] {
        scratch.write(name, body.replace("line", name));
    }
    scratch.write("touched", "t\n");
    scratch.commit("more");
    for name in ["one", "two"] {
        fs::remove_file(scratch.repo.join(name)).unwrap();
        scratch.write(format!("{name}-moved"), body.replace("line", name) + "x\n");
    }
    scratch.write("f", "one\n2\nthree\n");
    set_modified(&scratch.repo.join("touched"), SystemTime::UNIX_EPOCH);
    let plain = scratch.read();
    assert_eq!(paths(&plain), ["f", "one-moved", "two-moved"]);

    scratch.append(
        "repo/.git/config",
        b"[diff]\n\tnoprefix = true\n\tmnemonicPrefix = true\n\tcontext = 0\n\
          \tinterHunkContext = 9\n\trenames = false\n\trenameLimit = 1\n\
          \texternal = /usr/bin/false\n\torderFile = /nonexistent\n\
          \tautoRefreshIndex = false\n\tsuppressBlankEmpty = true\n\
          \tsubmodule = log\n\talgorithm = histogram\n\
          [color]\n\tui = always\n\tdiff = always\n\
          [status]\n\trelativePaths = true\n\tshowUntrackedFiles = no\n",
    );
    assert_eq!(scratch.read().files, plain.files);
}

/// Whether the process `pid` names is still there.
fn alive(pid: &str) -> bool {
    Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[test]
fn a_stopped_read_leaves_nothing() {
    let scratch = Scratch::new();
    scratch.write("new", "n\n");
    let pid_file = scratch.path("pid");
    // The diff starts a child of its own and never answers.
    let script = format!(
        "case \" $* \" in *' diff '*) sleep 60 & echo $! > '{}.part'; mv '{0}.part' '{0}'; wait;; \
         esac\nexec \"$git\" \"$@\"",
        pid_file.display()
    );
    let folder = scratch.repo.to_str().unwrap().to_string();
    for stop_the_daemon in [false, true] {
        let adapter = scratch.with_script(&script, |_| {});
        let cancel = Cancel::default();
        thread::scope(|scope| {
            let read = scope.spawn(|| adapter.read(&folder, None, &cancel));
            assert!(wait_until(BOUND, || pid_file.exists()));
            assert_eq!(scratch.private_folders(), 1);
            if stop_the_daemon {
                adapter.shutdown();
                assert_eq!(scratch.private_folders(), 0);
            } else {
                cancel.cancel();
            }
            assert_eq!(read.join().unwrap(), Err(ChangesError::Cancelled));
        });
        let pid = fs::read_to_string(&pid_file).unwrap();
        assert!(wait_until(BOUND, || !alive(&pid)), "the group lives on");
        assert_eq!(scratch.private_folders(), 0);
        if stop_the_daemon {
            assert_eq!(
                adapter.check(&folder, None, &Cancel::default()),
                Err(ChangesError::Cancelled)
            );
        }
        fs::remove_file(&pid_file).unwrap();
    }

    let slow = scratch.with_script(&script, |config| {
        config.command_limit = Duration::from_secs(2);
    });
    let error = slow.read(&folder, None, &Cancel::default()).unwrap_err();
    assert_eq!(error, ChangesError::TookTooLong);
    assert_eq!(error.to_string(), "Git took too long.");
    assert_eq!(scratch.private_folders(), 0);

    // What an earlier daemon left goes at start.
    fs::create_dir_all(scratch.path("data/changes/7")).unwrap();
    scratch.adapter();
    assert_eq!(scratch.private_folders(), 0);
}

#[test]
fn a_second_save_changes_the_fingerprint() {
    let scratch = Scratch::new();
    scratch.write("sub/f", "f\n");
    scratch.commit("sub");
    scratch.git(&["update-ref", "refs/remotes/origin/main", "HEAD~1"]);
    let adapter = scratch.adapter();
    for (folder, name) in [
        (scratch.repo.clone(), "f"),
        (scratch.repo.join("sub"), "sub/f"),
    ] {
        scratch.write(name, "first save\n");
        let first = scratch.check(&folder, &adapter);
        assert_eq!(scratch.check(&folder, &adapter), first);
        thread::sleep(Duration::from_millis(20));
        scratch.write(name, "other save\n");
        let second = scratch.check(&folder, &adapter);
        assert_ne!(second, first, "{name}");

        // A save that keeps the file's size and time.
        let path = scratch.repo.join(name);
        let written = fs::metadata(&path).unwrap().modified().unwrap();
        thread::sleep(Duration::from_millis(20));
        scratch.write(name, "third save\n");
        set_modified(&path, written);
        assert_ne!(scratch.check(&folder, &adapter), second, "{name}");
    }
    // A fetch that moves only the upstream branch.
    let before = scratch.check(&scratch.repo, &adapter);
    scratch.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let after = scratch.check(&scratch.repo, &adapter);
    assert_ne!(after, before);
    assert_eq!(scratch.check(&scratch.repo, &adapter), after);
}

#[test]
fn a_link_on_the_way_is_never_followed() {
    let scratch = Scratch::new();
    scratch.write("dir/file", "inside\n");
    scratch.commit("dir");
    let outside = scratch.path("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("file"), "outside\n").unwrap();
    fs::remove_dir_all(scratch.repo.join("dir")).unwrap();
    symlink(&outside, scratch.repo.join("dir")).unwrap();

    let adapter = scratch.adapter();
    let before = scratch.check(&scratch.repo, &adapter);
    fs::write(outside.join("file"), "changed outside\n").unwrap();
    assert_eq!(scratch.check(&scratch.repo, &adapter), before);

    // A file that couldn't be opened, were it looked for there.
    fs::set_permissions(outside.join("file"), fs::Permissions::from_mode(0o000)).unwrap();
    let changes = scratch.read();
    assert_eq!(
        summary(&changes),
        [("dir", Added, 1, 0), ("dir/file", Deleted, 0, 1)]
    );
}

#[test]
fn a_linked_index_is_not_read() {
    let scratch = Scratch::new();
    scratch.write("f", "changed\n");
    let index = scratch.repo.join(".git/index");
    let elsewhere = scratch.path("elsewhere");
    fs::rename(&index, &elsewhere).unwrap();
    symlink(&elsewhere, &index).unwrap();

    let refused = Err(ChangesError::Failed {
        command: "index",
        status: None,
    });
    assert_eq!(scratch.read_base("HEAD"), refused);
    let folder = scratch.repo.to_str().unwrap();
    assert!(scratch
        .adapter()
        .check(folder, None, &Cancel::default())
        .is_err());
    assert_eq!(scratch.private_folders(), 0);
}

#[test]
fn big_new_files_are_left_out_and_counted() {
    let scratch = Scratch::new();
    let sized = |name: &str, mebibytes: u64| {
        let file = fs::File::create(scratch.repo.join(name)).unwrap();
        file.set_len(mebibytes * 1024 * 1024).unwrap();
    };
    // Sparse, so they take no disk. Together the first two pass the limit on the sum.
    sized("a", 200);
    sized("b", 200);
    sized("huge", 2048);
    scratch.write("small", "s\n");

    let changes = scratch.read();
    assert_eq!(paths(&changes), ["a", "small"]);
    assert_eq!(changes.omitted_new, 2);
}

#[test]
fn names_that_differ_only_in_bytes_stay_apart() {
    let scratch = Scratch::new();
    let blob = scratch.git(&["rev-parse", "HEAD:f"]);
    // Committed and not on disk, which no file system has to agree to.
    for name in [&b"n\xfe"[..], b"n\xff"] {
        let mut entry = format!("100644,{blob},").into_bytes();
        entry.extend_from_slice(name);
        let added = scratch
            .plain_git(&scratch.repo, &["update-index", "--add", "--cacheinfo"])
            .arg(OsStr::from_bytes(&entry))
            .status()
            .unwrap();
        assert!(added.success());
    }
    scratch.git(&["commit", "-q", "-m", "bytes"]);

    let changes = scratch.read_base("HEAD").unwrap();
    assert_eq!(paths(&changes), ["n\u{fffd}", "n\u{fffd} (2)"]);
}

#[test]
fn a_repository_git_cannot_read_isnt_called_none() {
    let unread = |command| {
        Err(ChangesError::Failed {
            command,
            status: Some(128),
        })
    };
    let scratch = Scratch::new();
    scratch.append("repo/.git/config", b"[broken\n");
    assert_eq!(scratch.read_base(""), unread("config"));

    let scratch = Scratch::new();
    scratch.append(
        "repo/.git/config",
        b"[core]\n\trepositoryformatversion = 1\n[extensions]\n\tunheardof = true\n",
    );
    assert_eq!(scratch.read_base(""), unread("rev-parse"));
}
