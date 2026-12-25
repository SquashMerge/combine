#![cfg(feature = "test-support")]
//! `FsProjectFiles` on a real temporary project: the path rule, the confined read, the watch
//! and the listing (#380).

mod daemon_support;

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::time::Duration;

use combined::adapters::fs::project_files::FsProjectFiles;
use combined::model::{json_len, ContentHash, FollowedPath, SpaceId, FOLLOWED_PATH_MAX_BYTES};
use combined::ports::{
    FileList, FileProblem, FollowedChange, FollowedText, ProjectFiles, FILE_LIST_MAX,
    FILE_LIST_MAX_BYTES,
};
use daemon_support::ShortTempDir;
use futures::stream::BoxStream;
use futures::StreamExt;
use sha2::{Digest, Sha256};

const MAX: usize = 64;
/// Longer than two checks of the followed files.
const QUIET: Duration = Duration::from_millis(1_300);

struct Project {
    /// Holds the project, and beside it what is outside.
    scratch: ShortTempDir,
    space: SpaceId,
    files: FsProjectFiles,
}

impl Project {
    fn new() -> Project {
        let scratch = ShortTempDir::new();
        let root = scratch.path().join("project");
        fs::create_dir(&root).unwrap();
        Project {
            space: SpaceId(root.to_str().unwrap().to_owned()),
            scratch,
            files: FsProjectFiles::start().unwrap(),
        }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.scratch.path().join("project").join(path)
    }

    fn write(&self, path: &str, text: &str) {
        fs::create_dir_all(self.at(path).parent().unwrap()).unwrap();
        fs::write(self.at(path), text).unwrap();
    }

    /// Saves as an editor does: whole, with a rename over the file.
    fn save(&self, path: &str, text: &str) {
        let temp = self.scratch.path().join("saving");
        fs::write(&temp, text).unwrap();
        fs::rename(temp, self.at(path)).unwrap();
    }

    fn read(&self, path: &str) -> Result<FollowedText, FileProblem> {
        self.files.read(&self.space, &followed(path), MAX)
    }

    fn list(&self) -> FileList {
        self.files.list_markdown(&self.space).unwrap()
    }

    fn listed(&self) -> Vec<String> {
        let list = self.list();
        assert!(!list.truncated);
        list.paths.iter().map(FollowedPath::to_string).collect()
    }
}

fn followed(path: &str) -> FollowedPath {
    FollowedPath::parse(path).unwrap()
}

struct Changes {
    runtime: tokio::runtime::Runtime,
    stream: BoxStream<'static, FollowedChange>,
}

impl Changes {
    fn of(files: &FsProjectFiles) -> Changes {
        Changes {
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap(),
            stream: files.changes(),
        }
    }

    /// The next change within `wait`. The outer `None` is no change, the inner the stream's end.
    fn within(&mut self, wait: Duration) -> Option<Option<FollowedChange>> {
        let next = self.stream.next();
        self.runtime
            .block_on(async { tokio::time::timeout(wait, next).await.ok() })
    }

    fn next_path(&mut self) -> String {
        let change = self.within(Duration::from_secs(20)).expect("a change");
        change.expect("the stream goes on").path.to_string()
    }

    fn none(&mut self) {
        assert_eq!(self.within(QUIET), None);
    }
}

#[test]
fn a_path_is_refused_with_its_reason() {
    for path in [
        "a.md",
        "docs/plan.md",
        "docs/PLAN.MD",
        "notes.markdown",
        ".github/x.md",
        ".gitignore.md",
        "a b/\"q\"\\.md",
        ".md",
    ] {
        assert_eq!(followed(path).as_str(), path);
    }
    let outside = "the path leads outside the project";
    let git = "the path leads into .git";
    let kind = "only .md and .markdown files can be shown";
    for (path, why) in [
        ("../a.md", outside),
        ("docs/../../a.md", outside),
        (".git/a.md", git),
        ("sub/.GiT/a.md", git),
        ("a.txt", kind),
        ("md", kind),
        ("a.md/b", kind),
        ("", "the path isn't valid: it is empty"),
        (
            "/a.md",
            "the path isn't valid: it doesn't start in the project's folder",
        ),
        (
            "a//b.md",
            "the path isn't valid: it has an empty or . segment",
        ),
        (
            "./a.md",
            "the path isn't valid: it has an empty or . segment",
        ),
        ("a\n.md", "the path isn't valid: it has a control character"),
        (
            "a\u{85}.md",
            "the path isn't valid: it has a control character",
        ),
    ] {
        let refused = FollowedPath::parse(path).unwrap_err();
        assert_eq!(refused.to_string(), why, "{path:?}");
    }
    let longest = format!("{}.md", "a".repeat(FOLLOWED_PATH_MAX_BYTES - 3));
    assert_eq!(followed(&longest).as_str(), longest);
    let refused = FollowedPath::parse(&format!("a{longest}")).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "the path isn't valid: it is longer than 1,024 bytes"
    );
}

#[test]
fn a_problem_has_its_code_and_message() {
    for (problem, code, message) in [
        (
            FileProblem::Missing,
            "file_missing",
            "the file doesn't exist",
        ),
        (
            FileProblem::Unreadable("why".to_owned()),
            "file_unreadable",
            "the file can't be read: why",
        ),
        (
            FileProblem::Outside,
            "file_outside",
            "the path leads outside the project",
        ),
        (
            FileProblem::InsideGit,
            "file_outside",
            "the path leads into .git",
        ),
        (
            FileProblem::NotRegular,
            "file_not_regular",
            "it isn't a regular file",
        ),
        (
            FileProblem::TooLarge {
                max_bytes: 2_097_152,
            },
            "too_large",
            "the file is larger than 2,097,152 bytes",
        ),
        (
            FileProblem::TooLarge { max_bytes: 204_800 },
            "too_large",
            "the file is larger than 204,800 bytes",
        ),
        (
            FileProblem::TooLarge { max_bytes: 64 },
            "too_large",
            "the file is larger than 64 bytes",
        ),
        (
            FileProblem::InvalidUtf8,
            "invalid_utf8",
            "the file isn't valid UTF-8",
        ),
    ] {
        assert_eq!(problem.code(), code);
        assert_eq!(problem.to_string(), message);
    }
}

#[test]
fn a_file_is_read_with_its_hash_up_to_the_limit() {
    let project = Project::new();
    project.write("docs/plan.md", "# Plan");
    assert_eq!(
        project.read("docs/plan.md"),
        Ok(FollowedText {
            text: "# Plan".to_owned(),
            hash: ContentHash(Sha256::digest(b"# Plan").into()),
        })
    );
    project.write("empty.md", "");
    assert_eq!(project.read("empty.md").unwrap().text, "");
    project.write("full.md", &"x".repeat(MAX));
    assert_eq!(project.read("full.md").unwrap().text.len(), MAX);
    project.write("over.md", &"x".repeat(MAX + 1));
    assert_eq!(
        project.read("over.md"),
        Err(FileProblem::TooLarge { max_bytes: MAX })
    );
    fs::write(project.at("latin.md"), b"caf\xe9").unwrap();
    assert_eq!(project.read("latin.md"), Err(FileProblem::InvalidUtf8));
    assert_eq!(project.read("gone.md"), Err(FileProblem::Missing));
    assert_eq!(project.read("gone/gone.md"), Err(FileProblem::Missing));
    assert_eq!(project.read("empty.md/a.md"), Err(FileProblem::Missing));
}

#[test]
fn a_file_without_permission_is_unreadable() {
    let project = Project::new();
    project.write("a.md", "a");
    fs::set_permissions(project.at("a.md"), fs::Permissions::from_mode(0o000)).unwrap();
    let problem = project.read("a.md").unwrap_err();
    assert!(matches!(problem, FileProblem::Unreadable(_)), "{problem:?}");
    fs::set_permissions(project.at("a.md"), fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(project.read("a.md").unwrap().text, "a");
}

#[test]
fn a_link_inside_the_project_is_read() {
    let project = Project::new();
    project.write("docs/plan.md", "plan");
    symlink("docs/plan.md", project.at("relative.md")).unwrap();
    symlink(project.at("docs/plan.md"), project.at("absolute.md")).unwrap();
    symlink("docs", project.at("folder")).unwrap();
    for path in ["relative.md", "absolute.md", "folder/plan.md"] {
        assert_eq!(project.read(path).unwrap().text, "plan", "{path}");
    }
    // The project's own folder reached through a link.
    let link = project.scratch.path().join("link");
    symlink(project.at(""), &link).unwrap();
    let space = SpaceId(link.to_str().unwrap().to_owned());
    let read = project.files.read(&space, &followed("relative.md"), MAX);
    assert_eq!(read.unwrap().text, "plan");
}

#[test]
fn a_file_is_known_by_another_path() {
    let project = Project::new();
    project.write("docs/plan.md", "plan");
    project.write("docs/other.md", "plan");
    symlink("docs/plan.md", project.at("link.md")).unwrap();
    symlink("docs", project.at("folder")).unwrap();
    let outside = project.scratch.path().join("outside.md");
    fs::write(&outside, "plan").unwrap();
    symlink(&outside, project.at("out.md")).unwrap();
    symlink(&outside, project.at("out2.md")).unwrap();
    let same = |path: &str, among: &[&str]| {
        let among: Vec<FollowedPath> = among.iter().map(|path| followed(path)).collect();
        let found = project
            .files
            .same_file(&project.space, &followed(path), &among);
        found.map(|path| path.to_string())
    };
    let plan = Some("docs/plan.md".to_owned());
    assert_eq!(same("link.md", &["docs/other.md", "docs/plan.md"]), plan);
    assert_eq!(same("folder/plan.md", &["docs/plan.md", "link.md"]), plan);
    assert_eq!(
        same("docs/plan.md", &["link.md"]).as_deref(),
        Some("link.md")
    );
    // The same text isn't the same file.
    assert_eq!(same("docs/other.md", &["docs/plan.md", "link.md"]), None);
    // What can't be shown is never the same file.
    assert_eq!(same("gone.md", &["gone.md", "docs/plan.md"]), None);
    assert_eq!(same("out.md", &["out2.md"]), None);
    // A disk that ignores case has one file for both.
    if project.at("DOCS/PLAN.MD").exists() {
        assert_eq!(
            same("DOCS/PLAN.MD", &["docs/other.md", "docs/plan.md"]),
            plan
        );
    }
}

#[test]
fn a_link_that_leaves_the_project_is_refused() {
    let project = Project::new();
    let outside = project.scratch.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret.md"), "secret").unwrap();
    // A folder whose name only starts as the project's does.
    let beside = project.scratch.path().join("project-other");
    fs::create_dir(&beside).unwrap();
    fs::write(beside.join("secret.md"), "secret").unwrap();
    project.write(".git/secret.md", "secret");
    project.write("sub/.git/secret.md", "secret");
    symlink(outside.join("secret.md"), project.at("file.md")).unwrap();
    symlink(&outside, project.at("folder")).unwrap();
    symlink("../project-other/secret.md", project.at("beside.md")).unwrap();
    symlink(".git/secret.md", project.at("git.md")).unwrap();
    symlink("sub/.git", project.at("gitdir")).unwrap();
    for (path, problem) in [
        ("file.md", FileProblem::Outside),
        ("folder/secret.md", FileProblem::Outside),
        ("beside.md", FileProblem::Outside),
        ("git.md", FileProblem::InsideGit),
        ("gitdir/secret.md", FileProblem::InsideGit),
    ] {
        assert_eq!(project.read(path), Err(problem), "{path}");
    }
}

#[test]
fn only_a_regular_file_is_read() {
    let project = Project::new();
    fs::create_dir(project.at("folder.md")).unwrap();
    let pipe = project.at("pipe.md");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap();
    assert!(made.success());
    let _socket = UnixListener::bind(project.at("socket.md")).unwrap();
    symlink("pipe.md", project.at("link.md")).unwrap();
    for path in ["folder.md", "pipe.md", "socket.md", "link.md"] {
        assert_eq!(project.read(path), Err(FileProblem::NotRegular), "{path}");
    }
}

#[test]
fn a_missing_root_is_unreadable() {
    let project = Project::new();
    project.write("a.md", "a");
    fs::remove_dir_all(project.at("")).unwrap();
    let problem = project.read("a.md").unwrap_err();
    assert_eq!(problem.code(), "file_unreadable");
    let refused = project.files.list_markdown(&project.space).unwrap_err();
    assert!(refused.starts_with("the project's folder: "), "{refused}");

    let relative = SpaceId("project".to_owned());
    let problem = project.files.read(&relative, &followed("a.md"), MAX);
    assert_eq!(problem.unwrap_err().code(), "file_unreadable");
    assert!(project.files.list_markdown(&relative).is_err());
}

#[test]
fn a_save_is_reported_once() {
    let project = Project::new();
    project.write("a.md", "one");
    project.write("b.md", "one");
    let mut changes = Changes::of(&project.files);
    changes.none();
    project.files.follow(&project.space, &[followed("a.md")]);
    // A file followed from now on is reported once, whatever happened to it.
    assert_eq!(changes.next_path(), "a.md");
    changes.none();
    project.save("a.md", "two");
    project.save("b.md", "two");
    assert_eq!(changes.next_path(), "a.md");
    changes.none();
    // The same set again reports nothing, and another file joins it with its own report.
    let both = [followed("a.md"), followed("b.md")];
    project.files.follow(&project.space, &both[..1]);
    changes.none();
    project.files.follow(&project.space, &both);
    assert_eq!(changes.next_path(), "b.md");
    changes.none();
}

#[test]
fn a_file_that_appears_is_reported() {
    let project = Project::new();
    let mut changes = Changes::of(&project.files);
    project.files.follow(&project.space, &[followed("a.md")]);
    assert_eq!(changes.next_path(), "a.md");
    changes.none();
    project.save("a.md", "here");
    assert_eq!(changes.next_path(), "a.md");
    fs::remove_file(project.at("a.md")).unwrap();
    assert_eq!(changes.next_path(), "a.md");
    changes.none();
}

#[test]
fn a_change_behind_a_link_is_reported() {
    let project = Project::new();
    project.write("real.md", "one");
    project.write("other.md", "other");
    symlink("real.md", project.at("link.md")).unwrap();
    let mut changes = Changes::of(&project.files);
    project.files.follow(&project.space, &[followed("link.md")]);
    assert_eq!(changes.next_path(), "link.md");
    project.save("real.md", "two");
    assert_eq!(changes.next_path(), "link.md");
    let next = project.scratch.path().join("next");
    symlink("other.md", &next).unwrap();
    fs::rename(next, project.at("link.md")).unwrap();
    assert_eq!(changes.next_path(), "link.md");
    changes.none();
}

#[test]
fn a_space_that_is_no_longer_followed_is_silent() {
    let project = Project::new();
    project.write("a.md", "one");
    let other = SpaceId(project.at("sub").to_str().unwrap().to_owned());
    project.write("sub/b.md", "one");
    let mut changes = Changes::of(&project.files);
    project.files.follow(&project.space, &[followed("a.md")]);
    project.files.follow(&other, &[followed("b.md")]);
    let first: BTreeSet<String> = [changes.next_path(), changes.next_path()].into();
    assert_eq!(first, ["a.md".to_owned(), "b.md".to_owned()].into());
    project.files.follow(&project.space, &[]);
    changes.none();
    project.save("a.md", "two");
    project.save("sub/b.md", "two");
    assert_eq!(changes.next_path(), "b.md");
    changes.none();
    // Followed again, it is reported again: it may have changed since it was last read.
    project.files.follow(&project.space, &[followed("a.md")]);
    assert_eq!(changes.next_path(), "a.md");
}

#[test]
fn a_file_followed_again_is_reported_again() {
    let project = Project::new();
    let mut changes = Changes::of(&project.files);
    let follow = |paths: &[FollowedPath]| project.files.follow(&project.space, paths);
    // The only followed file, so nothing is followed in between.
    follow(&[followed("a.md")]);
    assert_eq!(changes.next_path(), "a.md");
    follow(&[]);
    changes.none();
    follow(&[followed("a.md")]);
    assert_eq!(changes.next_path(), "a.md");
    changes.none();
    // Too fast for a check to see it left.
    follow(&[]);
    follow(&[followed("a.md")]);
    assert_eq!(changes.next_path(), "a.md");
    changes.none();
    // One that stays followed isn't reported when another joins it.
    follow(&[followed("a.md"), followed("b.md")]);
    assert_eq!(changes.next_path(), "b.md");
    changes.none();
}

#[test]
fn a_dropped_adapter_ends_its_thread() {
    for followed_files in [0, 1] {
        let project = Project::new();
        let mut changes = Changes::of(&project.files);
        assert_eq!(
            Changes::of(&project.files).within(QUIET),
            Some(None),
            "the changes are taken once"
        );
        if followed_files == 1 {
            project.files.follow(&project.space, &[followed("a.md")]);
            assert_eq!(changes.next_path(), "a.md");
        }
        // Only the thread holds the stream's sender.
        drop(project.files);
        assert_eq!(changes.within(Duration::from_secs(20)), Some(None));
    }
}

#[test]
fn the_listing_has_shallow_files_first_and_leaves_folders_out() {
    let project = Project::new();
    assert!(project.listed().is_empty());
    for path in [
        "z.md",
        "README.md",
        "a/b/deep.md",
        "a/two.markdown",
        "b/one.md",
        "a/code.rs",
        ".hidden.md",
        ".github/x.md",
        ".git/x.md",
        "node_modules/x.md",
        "a/target/x.md",
        "targets/x.md",
    ] {
        project.write(path, "x");
    }
    fs::create_dir(project.at("folder.md")).unwrap();
    symlink("a", project.at("linked")).unwrap();
    assert_eq!(
        project.listed(),
        [
            "README.md",
            "z.md",
            "a/two.markdown",
            "b/one.md",
            "targets/x.md",
            "a/b/deep.md"
        ]
    );
    let locked = fs::Permissions::from_mode(0o000);
    fs::set_permissions(project.at("a/b"), locked).unwrap();
    let listed = project.listed();
    fs::set_permissions(project.at("a/b"), fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(listed.len(), 5, "{listed:?}");
}

#[test]
fn the_listing_holds_only_paths_it_can_open() {
    let project = Project::new();
    let secret = project.scratch.path().join("secret.md");
    fs::write(&secret, "secret").unwrap();
    for path in [
        "line\nbreak.md",
        "bell\u{7}.md",
        "sub\t/a.md",
        "quo\"te.md",
        "back\\slash.md",
        ".git/x.md",
    ] {
        project.write(path, "x");
    }
    symlink(&secret, project.at("outside.md")).unwrap();
    symlink(".git/x.md", project.at("git.md")).unwrap();
    symlink("gone", project.at("gone.md")).unwrap();
    symlink("sub\t", project.at("folder.md")).unwrap();
    symlink("quo\"te.md", project.at("link.md")).unwrap();
    let listed = project.listed();
    assert_eq!(listed, ["back\\slash.md", "link.md", "quo\"te.md"]);
    for path in listed {
        assert_eq!(project.read(&path).unwrap().text, "x");
    }
}

#[test]
fn the_listing_fits_one_frame() {
    let project = Project::new();
    let long = "\"".repeat(110);
    for file in 0..3_700 {
        fs::write(project.at(&format!("{file:04}{long}.md")), "").unwrap();
    }
    let list = project.list();
    assert!(list.truncated);
    assert!(list.paths.len() < FILE_LIST_MAX);
    let bytes: usize = list
        .paths
        .iter()
        .map(|path| json_len(path.as_str()) + 3)
        .sum();
    let one = json_len(list.paths[0].as_str()) + 3;
    assert!(bytes <= FILE_LIST_MAX_BYTES && bytes + one > FILE_LIST_MAX_BYTES);
    let names: Vec<&str> = list.paths.iter().map(FollowedPath::as_str).collect();
    assert!(serde_json::to_string(&names).unwrap().len() <= FILE_LIST_MAX_BYTES + 2);
    assert!(names[0].starts_with("0000") && names.is_sorted());
}
