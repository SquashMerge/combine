#![cfg(feature = "test-support")]
//! A project file as the base commit has it, read with the host's git in scratch repositories
//! with their own `HOME` and git settings.

mod git_support;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::thread;
use std::time::Duration;

use combined::adapters::git::GitLocalChanges;
use combined::model::{BaseName, ChangesError, ChangesTarget, FollowedPath};
use combined::ports::{BaseProblem, BaseVersion, Cancel, FileBase, FileProblem, LocalChanges};
use combined::testing::wait_until;
use git_support::{alive, Scratch};

const BOUND: Duration = Duration::from_secs(30);
const MAX: usize = 2_097_152;

fn ask(
    adapter: &GitLocalChanges,
    folder: &Path,
    path: &str,
    base: &str,
    known: Option<&str>,
) -> Result<FileBase, ChangesError> {
    let base = BaseName::parse(base).unwrap();
    adapter.file_base(
        folder.to_str().unwrap(),
        &FollowedPath::parse(path).unwrap(),
        base.as_ref(),
        known,
        MAX,
        &Cancel::default(),
    )
}

impl Scratch {
    /// A repository whose `main` has `a.md` as "old\n".
    fn with_page() -> Scratch {
        let scratch = Scratch::empty();
        scratch.write("a.md", "old\n");
        scratch.commit("first");
        scratch
    }

    fn base_in(&self, folder: &Path, path: &str, base: &str) -> Result<FileBase, ChangesError> {
        ask(&self.adapter(), folder, path, base, None)
    }

    fn version(&self, path: &str) -> BaseVersion {
        self.base_in(&self.repo, path, "HEAD").unwrap().version
    }

    fn text(&self, path: &str) -> String {
        text(self.version(path))
    }
}

fn text(version: BaseVersion) -> String {
    match version {
        BaseVersion::Text { text, .. } => text,
        other => panic!("no text: {other:?}"),
    }
}

fn now(problem: FileProblem) -> BaseVersion {
    BaseVersion::Refused(BaseProblem::Now(problem))
}

#[test]
fn the_base_is_the_one_of_local_changes() {
    let scratch = Scratch::with_page();
    let first = scratch.git(&["rev-parse", "HEAD"]);
    scratch.git(&["switch", "-q", "-c", "work"]);
    scratch.write("a.md", "committed\n");
    let second = scratch.commit("second");
    // The base moves on, and the comparison stays where the branch began.
    scratch.git(&["switch", "-q", "main"]);
    scratch.write("a.md", "later on main\n");
    scratch.commit("main");
    scratch.git(&["switch", "-q", "work"]);
    scratch.write("a.md", "now\n");

    for (base, name, commit, old) in [
        ("", "main", &first, "old\n"),
        ("main", "main", &first, "old\n"),
        ("HEAD", "HEAD", &second, "committed\n"),
        ("HEAD~1", "HEAD~1", &first, "old\n"),
        (&first[..10], &first[..10], &first, "old\n"),
    ] {
        let found = scratch.base_in(&scratch.repo, "a.md", base).unwrap();
        assert_eq!(found.base_name, name, "{base:?}");
        assert_eq!(found.base_commit.as_ref(), Some(commit), "{base:?}");
        assert_eq!(text(found.version), old, "{base:?}");
        let changes = scratch
            .adapter()
            .read(
                scratch.repo.to_str().unwrap(),
                &ChangesTarget {
                    worktree: None,
                    base: BaseName::parse(base).unwrap(),
                },
                &Cancel::default(),
            )
            .unwrap();
        assert_eq!(changes.head.base_name, name, "{base:?}");
        assert_eq!(changes.head.base_commit.as_ref(), Some(commit), "{base:?}");
    }
    assert_eq!(
        scratch.base_in(&scratch.repo, "a.md", "nothing"),
        Err(ChangesError::UnknownBase("nothing".to_string()))
    );

    scratch.git(&["switch", "-q", "-f", "main"]);
    scratch.git(&["switch", "-q", "--orphan", "apart"]);
    scratch.write("a.md", "apart\n");
    scratch.commit("apart");
    assert_eq!(
        scratch.base_in(&scratch.repo, "a.md", "main"),
        Err(ChangesError::NoCommonCommit("main".to_string()))
    );
}

#[test]
fn what_git_cannot_answer_is_said_as_local_changes_says_it() {
    let scratch = Scratch::empty();
    scratch.write("a.md", "new\n");
    for base in ["", "HEAD"] {
        let found = scratch.base_in(&scratch.repo, "a.md", base).unwrap();
        assert_eq!(
            (found.base_name.as_str(), found.base_commit, found.version),
            ("HEAD", None, BaseVersion::Absent)
        );
    }

    let plain = scratch.path("plain");
    fs::create_dir(&plain).unwrap();
    fs::write(plain.join("a.md"), "a\n").unwrap();
    assert_eq!(
        scratch.base_in(&plain, "a.md", ""),
        Err(ChangesError::NoRepository)
    );

    let scratch = Scratch::with_page();
    scratch.write("a.md", "changed\n");
    scratch.commit("second");
    scratch.git(&["config", "uploadpack.allowFilter", "true"]);
    for filter in ["blob:none", "tree:0"] {
        let clone = scratch.path(&filter.replace(':', "-"));
        let url = format!("file://{}", scratch.repo.display());
        let filtered = format!("--filter={filter}");
        scratch.git(&["clone", "-q", &filtered, &url, clone.to_str().unwrap()]);
        assert_eq!(
            scratch.base_in(&clone, "a.md", "HEAD~1"),
            Err(ChangesError::NotDownloaded("HEAD~1".to_string())),
            "{filter}"
        );
        let here = scratch.base_in(&clone, "a.md", "HEAD").unwrap();
        assert_eq!(text(here.version), "changed\n", "{filter}");
    }
}

#[test]
fn an_edit_anywhere_leaves_the_bases_text() {
    let scratch = Scratch::with_page();
    scratch.write("docs/in/b.md", "old b\n");
    scratch.commit("docs");
    let tree = scratch.path("tree");
    scratch.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "other",
        tree.to_str().unwrap(),
    ]);
    fs::write(tree.join("a.md"), "of the other tree\n").unwrap();
    scratch.git_in(&tree, &["commit", "-q", "-a", "-m", "other"]);
    fs::write(tree.join("a.md"), "not committed\n").unwrap();

    scratch.write("a.md", "staged\n");
    scratch.git(&["add", "a.md"]);
    assert_eq!(scratch.text("a.md"), "old\n");
    scratch.write("a.md", "unstaged\n");
    assert_eq!(scratch.text("a.md"), "old\n");

    let linked = scratch.path("linked");
    symlink(&scratch.repo, &linked).unwrap();
    for folder in [scratch.repo.join("docs"), linked.join("docs")] {
        let found = scratch.base_in(&folder, "in/b.md", "").unwrap();
        assert_eq!(text(found.version), "old b\n", "{}", folder.display());
        // The path is the folder's, not the repository's.
        let found = scratch.base_in(&folder, "docs/in/b.md", "").unwrap();
        assert_eq!(found.version, now(FileProblem::Missing));
    }
    let committed = scratch.base_in(&tree, "a.md", "HEAD").unwrap();
    assert_eq!(text(committed.version), "of the other tree\n");
    let began = scratch.base_in(&tree, "a.md", "").unwrap();
    assert_eq!(text(began.version), "old\n");
}

#[test]
fn a_file_the_base_lacks_is_absent() {
    let scratch = Scratch::with_page();
    scratch.write("folder.md/inside", "i\n");
    scratch.write(".gitignore", "ignored.md\n");
    symlink("a.md", scratch.repo.join("link.md")).unwrap();
    let inner = scratch.path("inner");
    scratch.git(&["init", "-q", "-b", "main", inner.to_str().unwrap()]);
    fs::write(inner.join("s.md"), "s\n").unwrap();
    scratch.git_in(&inner, &["add", "s.md"]);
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
    scratch.commit("more");

    scratch.write("untracked.md", "u\n");
    scratch.write("ignored.md", "i\n");
    scratch.git(&["mv", "a.md", "renamed.md"]);
    fs::remove_dir_all(scratch.repo.join("folder.md")).unwrap();
    scratch.write("folder.md", "a file now\n");
    fs::remove_file(scratch.repo.join("link.md")).unwrap();
    scratch.write("link.md", "a file now\n");
    for path in [
        "untracked.md",
        "ignored.md",
        "renamed.md",
        "folder.md",
        "sub/s.md",
    ] {
        assert_eq!(scratch.version(path), BaseVersion::Absent, "{path}");
    }
    let link = scratch.version("link.md");
    assert_eq!(link, BaseVersion::Refused(BaseProblem::Link));
    assert_eq!(
        BaseProblem::Link.message("origin/main"),
        "The version in origin/main can't be shown: it was a link."
    );
}

#[test]
fn a_link_is_followed_only_inside_the_folder() {
    let scratch = Scratch::with_page();
    scratch.write("docs/b.md", "old b\n");
    scratch.write("docs/deep/c.md", "old c\n");
    symlink("docs/b.md", scratch.repo.join("to-b.md")).unwrap();
    symlink("../a.md", scratch.repo.join("docs/out.md")).unwrap();
    symlink("docs/deep", scratch.repo.join("way")).unwrap();
    scratch.commit("links");
    scratch.write("docs/b.md", "now\n");
    assert_eq!(scratch.text("to-b.md"), "old b\n");
    assert_eq!(scratch.text("way/c.md"), "old c\n");
    assert_eq!(scratch.text("docs/out.md"), "old\n");

    // The same repository holds it, but the space's folder doesn't.
    let docs = scratch.repo.join("docs");
    let outside = scratch.base_in(&docs, "out.md", "HEAD").unwrap();
    assert_eq!(outside.version, now(FileProblem::Outside));
    symlink("/etc/hosts", scratch.repo.join("hosts.md")).unwrap();
    symlink(".git/HEAD", scratch.repo.join("head.md")).unwrap();
    symlink("gone.md", scratch.repo.join("dangling.md")).unwrap();
    fs::create_dir(scratch.repo.join("folder.md")).unwrap();
    for (path, problem) in [
        ("hosts.md", FileProblem::Outside),
        ("head.md", FileProblem::InsideGit),
        ("dangling.md", FileProblem::Missing),
        ("folder.md", FileProblem::NotRegular),
    ] {
        assert_eq!(scratch.version(path), now(problem), "{path}");
    }
}

#[test]
fn a_path_is_a_name_and_no_pattern() {
    let scratch = Scratch::with_page();
    let names = [
        ":(top)z.md",
        ":!z.md",
        "z.md",
        "a*b.md",
        "axb.md",
        "[a].md",
        "with space.md",
        "quo\"te.md",
        "back\\slash.md",
        "caf\u{e9}.md",
        "-x.md",
        "--help.md",
    ];
    for name in names {
        scratch.write(name, format!("old {name}\n"));
    }
    scratch.commit("names");
    // Not in the base, where a pattern would find others.
    scratch.write("*.md", "new\n");
    for name in names {
        assert_eq!(scratch.text(name), format!("old {name}\n"));
    }
    assert_eq!(scratch.version("*.md"), BaseVersion::Absent);
}

#[test]
fn a_text_comes_as_it_was_committed() {
    let scratch = Scratch::empty();
    let largest = "a".repeat(MAX);
    let files: [(&str, &[u8]); 6] = [
        ("crlf.md", b"one\r\ntwo\r\n"),
        ("open.md", b"no newline"),
        ("empty.md", b""),
        ("bytes.md", b"n\xff\n"),
        ("largest.md", largest.as_bytes()),
        ("larger.md", &[b'a'; MAX + 1]),
    ];
    for (name, bytes) in files {
        scratch.write(name, bytes);
    }
    scratch.commit("files");
    for (name, _) in files {
        scratch.write(name, "now\n");
    }
    for (name, bytes) in files {
        let found = scratch.version(name);
        match name {
            "bytes.md" => assert_eq!(found, BaseVersion::Refused(BaseProblem::InvalidUtf8)),
            "larger.md" => {
                let problem = BaseProblem::TooLarge { max_bytes: MAX };
                assert_eq!(
                    problem.message("HEAD"),
                    "The version in HEAD can't be shown: it is larger than 2,097,152 bytes."
                );
                assert_eq!(found, BaseVersion::Refused(problem));
            }
            _ => assert!(text(found).as_bytes() == bytes, "{name}"),
        }
    }
}

#[test]
fn a_replaced_object_is_read_as_it_was() {
    let scratch = Scratch::with_page();
    let first = scratch.git(&["rev-parse", "HEAD"]);
    let blob = scratch.git(&["rev-parse", "HEAD:a.md"]);
    scratch.write("a.md", "another\n");
    let second = scratch.commit("second");
    let other = scratch.git(&["rev-parse", "HEAD:a.md"]);
    scratch.git(&["replace", &blob, &other]);
    scratch.git(&["replace", &first, &second]);
    assert_eq!(scratch.git(&["show", &format!("{first}:a.md")]), "another");

    let found = scratch.base_in(&scratch.repo, "a.md", &first).unwrap();
    assert_eq!(found.base_commit, Some(first));
    let text = "old\n".to_owned();
    assert_eq!(found.version, BaseVersion::Text { blob, text });
}

#[test]
fn a_known_blob_isnt_read_again() {
    let scratch = Scratch::with_page();
    scratch.write("a.md", "now\n");
    let calls = scratch.path("calls");
    let script = format!(
        "echo \" $* \" >> '{}'\nexec \"$git\" \"$@\"",
        calls.display()
    );
    let adapter = scratch.with_script(&script, |_| {});
    let read = || {
        let made = fs::read_to_string(&calls).unwrap();
        made.matches(" cat-file ").count()
    };
    let BaseVersion::Text { blob, .. } = ask(&adapter, &scratch.repo, "a.md", "", None)
        .unwrap()
        .version
    else {
        panic!("no text");
    };
    assert_eq!(blob, scratch.git(&["rev-parse", "HEAD:a.md"]));
    assert_eq!(read(), 1);
    let again = ask(&adapter, &scratch.repo, "a.md", "", Some(&blob)).unwrap();
    assert_eq!(again.version, BaseVersion::Same);
    assert_eq!(read(), 1);
    // Another blob, and what is none.
    for known in ["0".repeat(40), "--help".to_string()] {
        let other = ask(&adapter, &scratch.repo, "a.md", "", Some(&known)).unwrap();
        assert_eq!(text(other.version), "old\n");
    }
}

#[test]
fn a_stopped_look_leaves_nothing() {
    let scratch = Scratch::with_page();
    let pid_file = scratch.path("pid");
    for command in ["ls-tree", "cat-file"] {
        // The command starts a child of its own and never answers.
        let script = format!(
            "case \" $* \" in *' {command} '*) sleep 60 & echo $! > '{}.part'; \
             mv '{0}.part' '{0}'; wait;; esac\nexec \"$git\" \"$@\"",
            pid_file.display()
        );
        for stop_the_daemon in [false, true] {
            let adapter = scratch.with_script(&script, |_| {});
            let cancel = Cancel::default();
            thread::scope(|scope| {
                let asked = scope.spawn(|| {
                    adapter.file_base(
                        scratch.repo.to_str().unwrap(),
                        &FollowedPath::parse("a.md").unwrap(),
                        None,
                        None,
                        MAX,
                        &cancel,
                    )
                });
                assert!(wait_until(BOUND, || pid_file.exists()), "{command}");
                if stop_the_daemon {
                    adapter.shutdown();
                } else {
                    cancel.cancel();
                }
                assert_eq!(asked.join().unwrap(), Err(ChangesError::Cancelled));
            });
            let pid = fs::read_to_string(&pid_file).unwrap();
            assert!(wait_until(BOUND, || !alive(&pid)), "the group lives on");
            if stop_the_daemon {
                assert_eq!(
                    ask(&adapter, &scratch.repo, "a.md", "", None),
                    Err(ChangesError::Cancelled)
                );
            }
            fs::remove_file(&pid_file).unwrap();
        }
        let slow = scratch.with_script(&script, |config| {
            config.command_limit = Duration::from_secs(2);
        });
        assert_eq!(
            ask(&slow, &scratch.repo, "a.md", "", None),
            Err(ChangesError::TookTooLong)
        );
        fs::remove_file(&pid_file).unwrap();
    }
}
