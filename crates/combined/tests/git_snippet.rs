#![cfg(feature = "test-support")]
//! A file of a named commit, read with the host's git in scratch repositories with their own
//! `HOME` and git settings.

mod git_support;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use combined::model::ChangesError;
use combined::ports::{Cancel, CommitFile, LocalChanges};
use git_support::Scratch;

const MAX: usize = 2_097_152;

impl Scratch {
    fn commit_file_in(
        &self,
        folder: &Path,
        commit: &str,
        path: &str,
    ) -> Result<CommitFile, ChangesError> {
        let folder = folder.to_str().unwrap();
        let cancel = Cancel::default();
        self.adapter()
            .commit_file(folder, commit, path, MAX, &cancel)
    }

    fn commit_file(&self, commit: &str, path: &str) -> CommitFile {
        self.commit_file_in(&self.repo, commit, path).unwrap()
    }
}

fn text(text: &str) -> CommitFile {
    CommitFile::Text(text.to_owned())
}

#[test]
fn the_commit_has_the_file_it_had() {
    let scratch = Scratch::empty();
    scratch.write("src/a b.rs", "one\r\ntwo\r\n");
    scratch.write(":(top)z.md", "literal\n");
    let first = scratch.commit("first");
    scratch.write("src/a b.rs", "later\n");
    let second = scratch.commit("second");
    fs::remove_file(scratch.repo.join("src/a b.rs")).unwrap();

    assert_eq!(
        scratch.commit_file(&first, "src/a b.rs"),
        text("one\r\ntwo\r\n")
    );
    assert_eq!(scratch.commit_file(&second, "src/a b.rs"), text("later\n"));
    assert_eq!(scratch.commit_file(&first, ":(top)z.md"), text("literal\n"));
    assert_eq!(scratch.commit_file(&first, "src/*.rs"), CommitFile::NoFile);
    assert_eq!(scratch.commit_file(&first, "src/c.rs"), CommitFile::NoFile);
}

#[test]
fn only_the_object_of_that_id_is_read() {
    let scratch = Scratch::new();
    let commit = scratch.git(&["rev-parse", "HEAD"]);
    let blob = scratch.git(&["rev-parse", "HEAD:f"]);
    let missing = "1".repeat(40);
    // A branch named like a commit that isn't here.
    scratch.git(&["branch", &missing]);
    for name in [&missing, &blob] {
        assert_eq!(
            scratch.commit_file(name, "f"),
            CommitFile::NoCommit,
            "{name}"
        );
    }
    // A tag's own ID names the commit only through the tag.
    scratch.git(&["tag", "-a", "v1", "-m", "v1"]);
    let tag = scratch.git(&["rev-parse", "v1"]);
    assert_eq!(scratch.commit_file(&tag, "f"), CommitFile::NoCommit);
    scratch.write("f", "replaced\n");
    let other = scratch.commit("other");
    scratch.git(&["replace", &commit, &other]);
    assert_eq!(scratch.commit_file(&commit, "f"), text("one\ntwo\nthree\n"));
}

#[test]
fn what_is_no_text_file_is_not_shown() {
    let scratch = Scratch::empty();
    scratch.write("folder/f", "f\n");
    scratch.write("binary", b"a\0b");
    scratch.write("latin1", b"caf\xe9\n");
    scratch.write("most", "a".repeat(MAX));
    scratch.write("more", "a".repeat(MAX + 1));
    symlink("folder/f", scratch.repo.join("link")).unwrap();
    symlink("/etc/hosts", scratch.repo.join("away")).unwrap();
    let commit = scratch.commit("first");
    scratch.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{commit},module"),
    ]);
    scratch.git(&["commit", "-q", "-m", "module"]);
    let commit = scratch.git(&["rev-parse", "HEAD"]);

    for path in ["folder", "binary", "latin1", "link", "away", "module"] {
        assert_eq!(
            scratch.commit_file(&commit, path),
            CommitFile::NotText,
            "{path}"
        );
    }
    // Nothing is read through a link.
    assert_eq!(scratch.commit_file(&commit, "link/f"), CommitFile::NoFile);
    assert_eq!(scratch.commit_file(&commit, "more"), CommitFile::TooLarge);
    assert!(matches!(
        scratch.commit_file(&commit, "most"),
        CommitFile::Text(text) if text.len() == MAX
    ));
}

#[test]
fn a_space_in_a_subfolder_shows_only_its_own_files() {
    let scratch = Scratch::empty();
    scratch.write("app/a", "inside\n");
    scratch.write("apple", "outside\n");
    let commit = scratch.commit("first");
    let folder = scratch.repo.join("app");

    let ask = |path| scratch.commit_file_in(&folder, &commit, path).unwrap();
    assert_eq!(ask("app/a"), text("inside\n"));
    assert_eq!(ask("apple"), CommitFile::Outside);
}

#[test]
fn nothing_the_repository_names_runs_and_nothing_changes() {
    let scratch = Scratch::new();
    let commit = scratch.git(&["rev-parse", "HEAD"]);
    let ran = scratch.path("ran");
    let script = format!("touch {}", ran.display());
    for key in [
        "filter.x.clean",
        "filter.x.smudge",
        "core.fsmonitor",
        "core.pager",
    ] {
        scratch.git(&["config", key, &script]);
    }
    scratch.write(".gitattributes", "* filter=x\n");
    let before = fs::read(scratch.repo.join(".git/index")).unwrap();

    assert_eq!(scratch.commit_file(&commit, "f"), text("one\ntwo\nthree\n"));
    assert!(!ran.exists());
    assert_eq!(fs::read(scratch.repo.join(".git/index")).unwrap(), before);
}

#[test]
fn what_a_partial_clone_lacks_is_not_fetched() {
    let scratch = Scratch::new();
    let first = scratch.git(&["rev-parse", "HEAD"]);
    let blob = scratch.git(&["rev-parse", "HEAD:f"]);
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
    let has_blob = || {
        let mut command = scratch.plain_git(&clone, &["cat-file", "-e", &blob]);
        command.env("GIT_NO_LAZY_FETCH", "1");
        command.status().unwrap().success()
    };
    assert!(!has_blob());

    let found = scratch.commit_file_in(&clone, &first, "f").unwrap();
    assert_eq!(found, CommitFile::NoCommit);
    assert!(!has_blob());
}

#[test]
fn a_folder_with_no_repository_says_so() {
    let scratch = Scratch::new();
    let commit = scratch.git(&["rev-parse", "HEAD"]);
    assert_eq!(
        scratch.commit_file_in(&scratch.path("home"), &commit, "f"),
        Err(ChangesError::NoRepository)
    );
}
