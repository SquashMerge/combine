#![cfg(feature = "test-support")]
//! `.workspace/` in a repository's local exclude file, through repositories laid out by hand.

mod daemon_support;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Barrier;
use std::thread;

use combined::adapters::fs::file_store::FsFileStore;
use combined::adapters::fs::git_exclude::exclude_workspace;
use combined::model::SpaceId;
use combined::ports::FileStore;
use daemon_support::ShortTempDir;
use futures::executor::block_on;

fn put(path: PathBuf, bytes: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// A repository at `root` as `git init` leaves it, with `exclude` as its exclude file.
fn repository(root: &Path, exclude: Option<&str>) -> PathBuf {
    put(root.join(".git/HEAD"), "ref: refs/heads/main\n");
    let file = root.join(".git/info/exclude");
    if let Some(exclude) = exclude {
        put(file.clone(), exclude);
    }
    file
}

/// Writes a space's first file, as the daemon does when it creates `.workspace/`.
fn create(folder: &Path) {
    let space = SpaceId(folder.to_str().unwrap().to_string());
    block_on(FsFileStore::new().write(&space, "layout.json", b"{}".to_vec())).unwrap();
    assert!(folder.join(".workspace/layout.json").is_file());
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn a_new_workspace_is_excluded() {
    let scratch = ShortTempDir::new();
    let exclude = repository(scratch.path(), Some("# local\n*.log\n"));
    create(scratch.path());
    assert_eq!(read(&exclude), "# local\n*.log\n.workspace/\n");
    assert!(!scratch.path().join(".gitignore").exists());
}

#[test]
fn a_subfolder_space_uses_the_repository_above_it() {
    let scratch = ShortTempDir::new();
    let exclude = repository(scratch.path(), Some("/.workspace/\n"));
    let folder = scratch.path().join("crates/app");
    fs::create_dir_all(&folder).unwrap();
    create(&folder);
    // The anchored line covers only the root's folder.
    assert_eq!(read(&exclude), "/.workspace/\n.workspace/\n");
}

#[test]
fn a_linked_worktree_uses_the_common_exclude_file() {
    let scratch = ShortTempDir::new();
    let exclude = repository(&scratch.path().join("main"), Some(""));
    let git_dir = scratch.path().join("main/.git/worktrees/side");
    put(git_dir.join("HEAD"), "ref: refs/heads/side\n");
    put(git_dir.join("commondir"), "../..\n");
    let side = scratch.path().join("side");
    put(
        side.join(".git"),
        &format!("gitdir: {}\n", git_dir.display()),
    );
    create(&side);
    assert_eq!(read(&exclude), ".workspace/\n");
    assert!(!git_dir.join("info").exists());
}

#[test]
fn a_submodule_uses_the_git_folder_its_file_names() {
    let scratch = ShortTempDir::new();
    let outer = repository(scratch.path(), Some(""));
    let git_dir = scratch.path().join(".git/modules/sub");
    put(git_dir.join("HEAD"), "ref: refs/heads/main\n");
    let folder = scratch.path().join("sub");
    put(folder.join(".git"), "gitdir: ../.git/modules/sub\n");
    create(&folder);
    assert_eq!(read(&git_dir.join("info/exclude")), ".workspace/\n");
    assert_eq!(read(&outer), "");
}

#[test]
fn an_equivalent_line_is_left_as_it_is() {
    for line in [
        ".workspace/",
        ".workspace",
        "/.workspace/",
        "/.workspace",
        ".workspace/  \r",
    ] {
        let scratch = ShortTempDir::new();
        let before = format!("*.log\n{line}\n*.tmp");
        let exclude = repository(scratch.path(), Some(&before));
        create(scratch.path());
        assert_eq!(read(&exclude), before, "{line:?}");
        assert!(exclude_workspace(scratch.path()).contains("already excludes"));
    }
}

#[test]
fn a_last_line_without_a_newline_is_ended_first() {
    let scratch = ShortTempDir::new();
    let exclude = repository(scratch.path(), Some("*.log"));
    create(scratch.path());
    assert_eq!(read(&exclude), "*.log\n.workspace/\n");
}

#[test]
fn crlf_endings_are_kept() {
    for before in ["a\r\nb\r\n", "a\r\nb"] {
        let scratch = ShortTempDir::new();
        let exclude = repository(scratch.path(), Some(before));
        create(scratch.path());
        assert_eq!(read(&exclude), "a\r\nb\r\n.workspace/\r\n");
    }
}

#[test]
fn a_missing_info_folder_and_file_are_created() {
    let scratch = ShortTempDir::new();
    let exclude = repository(scratch.path(), None);
    create(scratch.path());
    assert_eq!(read(&exclude), ".workspace/\n");
}

#[test]
fn the_files_mode_is_kept() {
    let scratch = ShortTempDir::new();
    let exclude = repository(scratch.path(), Some(""));
    fs::set_permissions(&exclude, fs::Permissions::from_mode(0o660)).unwrap();
    create(scratch.path());
    assert_eq!(read(&exclude), ".workspace/\n");
    let mode = fs::metadata(&exclude).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o660);
}

#[test]
fn a_folder_in_no_repository_is_left_alone() {
    let scratch = ShortTempDir::new();
    create(scratch.path());
    assert!(!scratch.path().join(".git").exists());
    assert!(exclude_workspace(scratch.path()).contains("isn't in a git working tree"));
}

#[test]
fn a_read_only_exclude_file_is_not_replaced() {
    let scratch = ShortTempDir::new();
    let exclude = repository(scratch.path(), Some("*.log\n"));
    fs::set_permissions(&exclude, fs::Permissions::from_mode(0o444)).unwrap();
    create(scratch.path());
    assert_eq!(read(&exclude), "*.log\n");
    let line = exclude_workspace(scratch.path());
    assert!(line.starts_with("didn't add .workspace/"), "{line}");
    assert!(line.contains("info/exclude: Permission denied"), "{line}");
}

#[test]
fn an_existing_workspace_adds_nothing() {
    let scratch = ShortTempDir::new();
    let exclude = repository(scratch.path(), Some("*.log\n"));
    fs::create_dir(scratch.path().join(".workspace")).unwrap();
    create(scratch.path());
    assert_eq!(read(&exclude), "*.log\n");
}

#[test]
fn a_git_entry_that_makes_no_sense_is_not_touched() {
    let scratch = ShortTempDir::new();
    let outer = repository(scratch.path(), Some(""));
    let elsewhere = scratch.path().join("elsewhere");
    repository(&elsewhere, Some(""));

    let no_head = scratch.path().join("no-head");
    fs::create_dir_all(no_head.join(".git")).unwrap();
    let words = scratch.path().join("words");
    put(words.join(".git"), "not a pointer\n");
    let linked = scratch.path().join("linked");
    fs::create_dir(&linked).unwrap();
    symlink(elsewhere.join(".git"), linked.join(".git")).unwrap();

    for folder in [&no_head, &words, &linked] {
        create(folder);
        let line = exclude_workspace(folder);
        assert!(line.starts_with("didn't add .workspace/"), "{line}");
    }
    assert!(!no_head.join(".git/info").exists());
    assert_eq!(read(&outer), "");
    assert_eq!(read(&elsewhere.join(".git/info/exclude")), "");
}

#[test]
fn an_empty_path_in_a_git_file_is_refused() {
    let scratch = ShortTempDir::new();
    let folder = scratch.path();
    put(folder.join(".git"), "gitdir: \n");
    // Without the refusal the folder itself would pass for the git folder.
    put(folder.join("HEAD"), "ref: refs/heads/main\n");
    let line = exclude_workspace(folder);
    assert!(line.contains(".git names no folder"), "{line}");
    assert!(!folder.join("info").exists());
}

#[test]
fn an_empty_commondir_is_refused() {
    for empty in ["", "\n"] {
        let scratch = ShortTempDir::new();
        let git_dir = scratch.path().join("git-dir");
        put(git_dir.join("HEAD"), "ref: refs/heads/side\n");
        put(git_dir.join("commondir"), empty);
        let side = scratch.path().join("side");
        put(side.join(".git"), "gitdir: ../git-dir\n");
        let line = exclude_workspace(&side);
        assert!(line.contains("commondir names no folder"), "{line}");
        assert!(!git_dir.join("info").exists());
    }
}

#[test]
fn a_line_git_reads_otherwise_is_not_taken_as_a_match() {
    for (line, newline) in [
        (".workspace/\t", "\n"),
        (".workspace/\r ", "\n"),
        (".workspace/\r\r", "\r\n"),
    ] {
        let scratch = ShortTempDir::new();
        let before = format!("{line}\n");
        let exclude = repository(scratch.path(), Some(&before));
        create(scratch.path());
        let after = format!("{before}.workspace/{newline}");
        assert_eq!(read(&exclude), after, "{line:?}");
    }
}

#[test]
fn a_symlinked_exclude_file_is_not_followed() {
    let scratch = ShortTempDir::new();
    let exclude = repository(scratch.path(), None);
    let target = scratch.path().join("shared-ignores");
    put(target.clone(), "*.log\n");
    fs::create_dir(exclude.parent().unwrap()).unwrap();
    symlink(&target, &exclude).unwrap();
    create(scratch.path());
    assert_eq!(read(&target), "*.log\n");
    assert!(fs::symlink_metadata(&exclude).unwrap().is_symlink());
}

#[test]
fn two_spaces_of_one_repository_add_one_line() {
    for _ in 0..50 {
        let scratch = ShortTempDir::new();
        let exclude = repository(scratch.path(), Some("*.log\n"));
        let folders = ["a", "b"].map(|name| scratch.path().join(name));
        let barrier = Barrier::new(folders.len());
        let lines: Vec<String> = thread::scope(|scope| {
            let threads = folders.each_ref().map(|folder| {
                fs::create_dir(folder).unwrap();
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    exclude_workspace(folder)
                })
            });
            threads.map(|thread| thread.join().unwrap()).into()
        });
        assert_eq!(read(&exclude), "*.log\n.workspace/\n");
        let added = lines.iter().filter(|line| line.starts_with("added "));
        assert_eq!(added.count(), 1, "{lines:?}");
    }
}
