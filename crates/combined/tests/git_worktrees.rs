#![cfg(feature = "test-support")]
//! The worktrees of a repository, against the host's git: the list, the way into one of them, and
//! the count of its files. Every repository is one the test makes.

mod git_support;

use std::collections::BTreeMap;
use std::fs::{self, FileTimes, OpenOptions};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use combine_protocol::WorktreesResult;
use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::git::GitLocalChanges;
use combined::core::WorktreeTimes;
use combined::model::{
    BaseName, Changes, ChangesCount, ChangesError, ChangesTarget, SpaceId, Worktree, Worktrees,
    WORKTREES_MAX,
};
use combined::ports::{Cancel, LocalChanges, ProjectDirs};
use combined::testing::write_executable;
use git_support::{alive, Scratch};

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

fn shown(path: &Path) -> ChangesTarget {
    ChangesTarget {
        worktree: Some(text(path)),
        base: None,
    }
}

/// The path as git lists it.
fn real(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap()
}

impl Scratch {
    /// A new worktree at `name` beside the repository, on a branch of that name.
    fn worktree(&self, name: &str) -> PathBuf {
        let path = self.path(name);
        self.git(&["worktree", "add", "-q", "-b", name, &text(&path)]);
        real(&path)
    }

    fn list(&self) -> Worktrees {
        self.list_from(&self.repo, &self.adapter())
    }

    fn list_from(&self, folder: &Path, adapter: &GitLocalChanges) -> Worktrees {
        adapter
            .worktrees(&text(folder), &Cancel::default())
            .unwrap()
    }

    /// The list as a menu gets it.
    fn ordered(&self) -> Worktrees {
        let space = SpaceId(text(&self.repo));
        let WorktreesResult::List {
            worktrees,
            left_out,
        } = WorktreeTimes::default().list(&space, self.list())
        else {
            panic!("a problem");
        };
        let rows = worktrees.into_iter().map(|row| Worktree {
            path: row.path,
            branch: row.branch,
            commit: row.commit,
            changed_ms: row.changed_ms,
            locked: row.locked,
            own: row.own,
        });
        Worktrees {
            worktrees: rows.collect(),
            left_out,
        }
    }

    fn read_in(&self, folder: &Path, worktree: &Path) -> Result<Changes, ChangesError> {
        let target = shown(worktree);
        let adapter = self.adapter();
        let read = adapter.read(&text(folder), &target, &Cancel::default());
        let check = adapter.check(&text(folder), &target, &Cancel::default());
        // A check and a read say the same of a folder.
        assert_eq!(
            check,
            read.as_ref()
                .map(|changes| changes.fingerprint.clone())
                .map_err(Clone::clone)
        );
        read
    }

    fn count(&self, target: &ChangesTarget) -> Result<ChangesCount, ChangesError> {
        self.adapter()
            .count(&text(&self.repo), target, true, &Cancel::default())
    }
}

fn paths(changes: &Changes) -> Vec<&str> {
    let files = changes.files.iter();
    files.map(|file| file.path.as_str()).collect()
}

fn names(list: &Worktrees) -> Vec<String> {
    let worktrees = list.worktrees.iter();
    worktrees
        .map(|worktree| worktree.path.rsplit('/').next().unwrap().to_owned())
        .collect()
}

fn find<'a>(list: &'a Worktrees, path: &Path) -> &'a Worktree {
    let mut worktrees = list.worktrees.iter();
    worktrees
        .find(|worktree| Path::new(&worktree.path) == path)
        .unwrap_or_else(|| panic!("no {path:?} in {list:?}"))
}

/// Every file under `folder` with its bytes and when it was written.
fn everything(folder: &Path) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
    let mut found = BTreeMap::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let about = fs::symlink_metadata(&path).unwrap();
            if about.is_dir() {
                folders.push(path);
            } else {
                let bytes = fs::read(&path).unwrap_or_default();
                found.insert(path, (bytes, about.modified().unwrap()));
            }
        }
    }
    found
}

/// Sets when git last wrote the index and `HEAD` of a worktree whose private folder is `at`.
fn written(at: &Path, seconds: u64) {
    let time = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
    for name in ["index", "HEAD"] {
        let file = OpenOptions::new().write(true).open(at.join(name)).unwrap();
        file.set_times(FileTimes::new().set_modified(time)).unwrap();
    }
}

#[test]
fn each_worktree_shows_its_own_changes() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    let two = scratch.worktree("two");
    scratch.write("here", "h\n");
    fs::write(one.join("f"), "one\n2\nthree\n").unwrap();
    fs::write(one.join("new"), "n\n").unwrap();
    fs::write(two.join("committed"), "c\n").unwrap();
    scratch.git_in(&two, &["add", "-A"]);
    scratch.git_in(&two, &["commit", "-q", "-m", "second"]);
    let before = everything(scratch.path("").as_path())
        .into_iter()
        .filter(|(path, _)| !path.starts_with(scratch.path("data")))
        .collect::<Vec<_>>();

    let first = scratch.read_in(&scratch.repo, &one).unwrap();
    assert_eq!(paths(&first), ["f", "new"]);
    assert_eq!(first.head.branch.as_deref(), Some("one"));
    assert_eq!(first.head.worktree, Some(text(&one)));
    let second = scratch.read_in(&scratch.repo, &two).unwrap();
    // Since the commit its branch grew from.
    assert_eq!(paths(&second), ["committed"]);
    assert_eq!(second.head.base_name, "main");
    assert_eq!(second.head.base_commit, first.head.commit);

    // The space's own folder, named or not, is no other worktree.
    for target in [ChangesTarget::default(), shown(&real(&scratch.repo))] {
        let own = scratch
            .adapter()
            .read(&text(&scratch.repo), &target, &Cancel::default())
            .unwrap();
        assert_eq!(
            (paths(&own), own.head.worktree.clone()),
            (vec!["here"], None)
        );
    }

    let list = scratch.list();
    assert_eq!((list.worktrees.len(), list.left_out), (3, 0));
    assert_eq!(names(&list)[0], "repo");
    let after = everything(scratch.path("").as_path())
        .into_iter()
        .filter(|(path, _)| !path.starts_with(scratch.path("data")))
        .collect::<Vec<_>>();
    assert!(before == after, "something was written");
    assert_eq!(scratch.private_folders(), 0);
}

#[test]
fn a_space_in_a_worktree_can_show_the_main_one() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    scratch.write("here", "h\n");
    let list = scratch.list_from(&one, &scratch.adapter());
    assert_eq!(names(&list), ["one", "repo"]);
    assert!(list.worktrees[0].own && !list.worktrees[1].own);
    let main = real(&scratch.repo);
    let read = scratch.read_in(&one, &main).unwrap();
    assert_eq!(paths(&read), ["here"]);
    assert_eq!(read.head.worktree, Some(text(&main)));
}

#[test]
fn the_list_is_the_spaces_own_and_then_the_newest() {
    let scratch = Scratch::new();
    for name in ["old", "new", "middle"] {
        scratch.worktree(name);
    }
    let detached = scratch.path("detached");
    scratch.git(&["worktree", "add", "-q", "--detach", &text(&detached)]);
    let git = scratch.repo.join(".git");
    for (name, at) in [
        ("old", 100),
        ("new", 400),
        ("middle", 300),
        ("detached", 200),
    ] {
        written(&git.join("worktrees").join(name), at);
    }
    written(&git, 50);
    scratch.git(&["worktree", "lock", "--reason", "a b", &text(&detached)]);
    let list = scratch.ordered();
    assert_eq!(names(&list), ["repo", "new", "middle", "detached", "old"]);
    let times: Vec<_> = list.worktrees.iter().map(|at| at.changed_ms).collect();
    assert_eq!(times, [50, 400, 300, 200, 100].map(|at| Some(at * 1_000)));
    let detached = &list.worktrees[3];
    assert_eq!((detached.branch.as_deref(), detached.locked), (None, true));
    assert_eq!(detached.commit, Some(scratch.git(&["rev-parse", "HEAD"])));
    assert_eq!(list.worktrees[1].branch.as_deref(), Some("new"));
    // A locked one is shown as any other.
    let path = PathBuf::from(&detached.path);
    assert!(scratch.read_in(&scratch.repo, &path).is_ok());
}

#[test]
fn a_worktree_that_is_gone_is_said_to_be_until_it_is_back() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    fs::write(one.join("new"), "n\n").unwrap();
    scratch.git(&["worktree", "remove", "--force", &text(&one)]);
    assert_eq!(
        scratch.read_in(&scratch.repo, &one),
        Err(ChangesError::WorktreeGone)
    );
    // Made again at the same place, for another branch.
    scratch.git(&["worktree", "add", "-q", "-b", "again", &text(&one)]);
    let back = scratch.read_in(&scratch.repo, &one).unwrap();
    assert_eq!(
        (back.head.branch.as_deref(), back.files.len()),
        (Some("again"), 0)
    );

    // Its folder deleted, and nothing told git: it is prunable, and stays so.
    fs::remove_dir_all(&one).unwrap();
    assert_eq!(
        scratch.read_in(&scratch.repo, &one),
        Err(ChangesError::WorktreeGone)
    );
    assert_eq!(names(&scratch.list()), ["repo"]);
    assert!(scratch.repo.join(".git/worktrees/one").is_dir(), "pruned");

    // Locked, it isn't prunable, and still isn't there.
    let two = scratch.worktree("two");
    scratch.git(&["worktree", "lock", &text(&two)]);
    fs::remove_dir_all(&two).unwrap();
    assert_eq!(
        scratch.read_in(&scratch.repo, &two),
        Err(ChangesError::WorktreeGone)
    );
    assert_eq!(names(&scratch.list()), ["repo"]);
}

#[test]
fn a_worktree_moved_by_hand_is_gone_until_git_repairs_it() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    let moved = one.with_file_name("moved");
    fs::rename(&one, &moved).unwrap();
    for path in [&one, &moved] {
        assert_eq!(
            scratch.read_in(&scratch.repo, path),
            Err(ChangesError::WorktreeGone),
            "{path:?}"
        );
    }
    scratch.git(&["worktree", "repair", &text(&moved)]);
    assert!(scratch.read_in(&scratch.repo, &moved).is_ok());
}

#[test]
fn a_folder_git_does_not_list_is_refused() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    let other = Scratch::new();
    let foreign = other.worktree("foreign");
    let inside = one.join("inside");
    fs::create_dir(&inside).unwrap();
    for path in [
        real(&other.repo),
        foreign,
        inside,
        scratch.path("home"),
        PathBuf::from("/"),
        PathBuf::from("/nowhere/at/all"),
    ] {
        assert_eq!(
            scratch.read_in(&scratch.repo, &path),
            Err(ChangesError::WorktreeGone),
            "{path:?}"
        );
        let asked =
            scratch
                .adapter()
                .worktree(&text(&scratch.repo), &text(&path), &Cancel::default());
        assert_eq!(asked, Err(ChangesError::WorktreeGone));
    }
    // By another way to the same folder it is the one git lists.
    let link = scratch.path("link");
    symlink(&one, &link).unwrap();
    let asked = scratch
        .adapter()
        .worktree(&text(&scratch.repo), &text(&link), &Cancel::default());
    assert_eq!(asked, Ok(Some(text(&one))));
}

#[test]
fn the_spaces_folder_is_always_listed_and_is_no_choice() {
    let scratch = Scratch::new();
    // Git lists the git folder in place of both of these.
    let apart = scratch.path("apart");
    let kept = scratch.path("kept.git");
    let separate = format!("--separate-git-dir={}", text(&kept));
    scratch.git(&[
        "clone",
        "-q",
        &separate,
        &text(&scratch.repo),
        &text(&apart),
    ]);
    let above = scratch.path("above");
    fs::create_dir(&above).unwrap();
    scratch.git_in(&above, &["init", "-q", "-b", "main"]);
    let from = text(&scratch.repo);
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
    scratch.git_in(&above, &[&add[..], &[&from, "sub"]].concat());
    let linked = scratch.path("link");
    for (folder, name) in [(apart, "beside"), (above.join("sub"), "within")] {
        let other = scratch.path(name);
        scratch.git_in(
            &folder,
            &["worktree", "add", "-q", "-b", name, &text(&other)],
        );
        let list = scratch.list_from(&folder, &scratch.adapter());
        let own = &list.worktrees[0];
        assert!(own.own, "{list:?}");
        assert_eq!(Path::new(&own.path), real(&folder));
        assert_eq!(own.branch.as_deref(), Some("main"));
        assert!(own.commit.is_some() && own.changed_ms.is_some());
        assert_eq!(names(&list)[1..], [name]);
        // By its path, or by a link to it, it is the space's folder and nothing else.
        let _ = fs::remove_file(&linked);
        symlink(&folder, &linked).unwrap();
        for path in [&folder, &linked] {
            let read = scratch.read_in(&folder, path).unwrap();
            assert_eq!(read.head.worktree, None);
        }
        assert!(scratch.read_in(&folder, &real(&other)).is_ok());
    }
}

/// Swaps two folders while git writes the diff of one of them.
#[test]
fn a_worktree_replaced_during_a_read_is_not_shown() {
    let scratch = Scratch::new();
    scratch.write("app/a", "a\n");
    scratch.commit("app");
    let one = scratch.worktree("one");
    let two = scratch.worktree("two");
    fs::write(one.join("app/a"), "one\n").unwrap();
    fs::write(two.join("app/a"), "two\n").unwrap();
    let space = text(&scratch.repo.join("app"));
    let target = shown(&one);
    let aside = scratch.path("aside");
    for (part, commands) in [
        ("", "diff"),
        ("/.git", "diff"),
        ("/app", "diff"),
        ("", "status"),
    ] {
        let (at, by) = (
            format!("{}{part}", text(&one)),
            format!("{}{part}", text(&two)),
        );
        // Once: a second run finds the folders swapped already.
        let ran = scratch.path("ran");
        let _ = fs::remove_file(&ran);
        let script = format!(
            "case \" $* \" in *\" {commands} \"*)\n[ -e '{ran}' ] || {{ : > '{ran}'; \
             /bin/mv '{at}' '{aside}'; /bin/mv '{by}' '{at}'; /bin/mv '{aside}' '{by}'; }};;\n\
             esac\nexec \"$git\" \"$@\"",
            ran = ran.display(),
            aside = aside.display(),
        );
        let swapped = scratch.with_script(&script, |_| {});
        let read = swapped.read(&space, &target, &Cancel::default());
        assert_eq!(
            read,
            Err(ChangesError::WorktreeReplaced),
            "{part} {commands}"
        );
        assert!(ran.exists());
        fs::remove_file(&ran).unwrap();
        let count = swapped.count(&space, &target, true, &Cancel::default());
        assert_eq!(
            count,
            Err(ChangesError::WorktreeReplaced),
            "{part} {commands}"
        );
        if commands == "status" {
            fs::remove_file(&ran).unwrap();
            let check = swapped.check(&space, &target, &Cancel::default());
            assert_eq!(check, Err(ChangesError::WorktreeReplaced));
        }
    }
}

#[test]
fn a_repository_put_in_a_worktrees_place_runs_nothing_it_names() {
    let scratch = Scratch::new();
    scratch.write("a", "one\n");
    scratch.commit("a");
    let one = scratch.worktree("one");
    // A clone, so its commits are known here too. Its filter would run for an edited file.
    let other = scratch.path("other");
    let marker = scratch.path("marker");
    scratch.git(&["clone", "-q", &text(&scratch.repo), &text(&other)]);
    let within = |args: &[&str]| {
        let at = text(&other);
        scratch.git(&[&["-C", at.as_str()], args].concat());
    };
    fs::write(other.join(".gitattributes"), "* filter=evil\n").unwrap();
    let evil = format!("sh -c ': > {}; cat'", marker.display());
    within(&["config", "filter.evil.clean", &evil]);
    fs::write(other.join("a"), "two\n").unwrap();
    // Swapped just before git starts, so git starts in the other one.
    let script = format!(
        "case \" $* \" in *\" status \"*) /bin/mv '{one}' '{aside}'; /bin/mv '{other}' '{one}'; cd '{one}';; esac\n\
         exec \"$git\" \"$@\"",
        one = one.display(),
        aside = scratch.path("aside").display(),
        other = other.display(),
    );
    let read = scratch.with_script(&script, |_| {}).read(
        &text(&scratch.repo),
        &shown(&one),
        &Cancel::default(),
    );
    assert!(!marker.exists(), "the other repository's filter ran");
    assert_eq!(read, Err(ChangesError::WorktreeReplaced));
    // It would have: git run there by itself does.
    scratch.git(&["-C", &text(&one), "status"]);
    assert!(marker.exists());
}

#[test]
fn a_link_led_to_another_worktree_is_a_change() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    let two = scratch.worktree("two");
    for at in [&one, &two] {
        scratch.git(&["-C", &text(at), "checkout", "-q", "--detach"]);
    }
    let link = scratch.path("link");
    symlink(&one, &link).unwrap();
    let look = || {
        let space = text(&scratch.repo);
        let adapter = scratch.adapter();
        let cancel = Cancel::default();
        let print = adapter.check(&space, &shown(&link), &cancel).unwrap();
        let read = adapter.read(&space, &shown(&link), &cancel).unwrap();
        assert_eq!(read.fingerprint, print);
        (print, read.head.worktree)
    };
    let first = look();
    assert_eq!(first, look());
    assert_eq!(first.1, Some(text(&one)));
    fs::remove_file(&link).unwrap();
    symlink(&two, &link).unwrap();
    let second = look();
    assert_eq!(second.1, Some(text(&two)));
    assert_ne!(first.0, second.0);
}

#[test]
fn a_link_in_a_worktrees_place_is_refused() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    let two = scratch.worktree("two");
    fs::rename(&one, scratch.path("aside")).unwrap();
    symlink(&two, &one).unwrap();
    assert_eq!(
        scratch.read_in(&scratch.repo, &one),
        Err(ChangesError::WorktreeElsewhere)
    );
    assert_eq!(names(&scratch.list()).len(), 2);
}

/// Whether what `changes` were read in is still so.
fn still(changes: &Changes) -> bool {
    FsProjectDirs.is_checked_out(changes.head.checkout.as_ref().unwrap())
}

#[test]
fn a_checkout_holds_until_the_branch_or_the_folder_is_another() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    let read = || scratch.read_in(&scratch.repo, &one).unwrap();
    let first = read();
    let checkout = first.head.checkout.clone().unwrap();
    assert_eq!(checkout.branch, "one");
    assert_eq!(checkout.path(), Some(text(&one).as_str()));
    fs::write(one.join("new"), "n\n").unwrap();
    assert!(still(&first), "an edit is no other checkout");
    assert_eq!(read().head.checkout, Some(checkout));

    let git = |args: &[&str]| scratch.git(&[&["-C", &text(&one)], args].concat());
    git(&["switch", "-q", "-c", "a/b"]);
    assert!(!still(&first));
    let other = read();
    assert!(still(&other));
    git(&["switch", "-q", "--detach"]);
    assert!(!still(&other));
    assert_eq!(read().head.checkout, None);
    git(&["switch", "-q", "a/b"]);
    assert!(still(&other));

    // A link to another folder in its place, and then the same worktree made anew.
    let away = one.with_file_name("away");
    fs::rename(&one, &away).unwrap();
    symlink(&away, &one).unwrap();
    assert!(!still(&other));
    fs::remove_file(&one).unwrap();
    fs::rename(&away, &one).unwrap();
    assert!(still(&other));
    fs::rename(&one, &away).unwrap();
    fs::create_dir(&one).unwrap();
    for file in [".git", "new"] {
        fs::copy(away.join(file), one.join(file)).unwrap();
    }
    assert!(!still(&other));
    let anew = read();
    assert!(still(&anew));
    assert_ne!(anew.head.checkout, other.head.checkout);
    assert_ne!(anew.fingerprint, other.fingerprint);
}

#[test]
fn the_spaces_own_checkout_holds_until_its_branch_is_another() {
    let scratch = Scratch::new();
    let target = ChangesTarget {
        worktree: None,
        base: None,
    };
    let read = || {
        let folder = text(&scratch.repo);
        scratch
            .adapter()
            .read(&folder, &target, &Cancel::default())
            .unwrap()
    };
    let first = read();
    assert_eq!(first.head.checkout.as_ref().unwrap().path(), None);
    assert!(still(&first));
    scratch.git(&["switch", "-q", "-c", "other"]);
    assert!(!still(&first));
    assert!(still(&read()));
}

#[test]
fn a_look_at_the_time_finds_edits_and_counts_nothing() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    let ran = scratch.path("ran");
    let script = format!("echo \"$*\" >> '{}'\nexec \"$git\" \"$@\"", ran.display());
    let adapter = scratch.with_script(&script, |_| {});
    let look = || {
        let folder = text(&scratch.repo);
        adapter
            .count(&folder, &shown(&one), false, &Cancel::default())
            .unwrap()
    };
    let git = scratch.repo.join(".git/worktrees/one");
    written(&git, 100);
    assert_eq!(look().files, None);
    assert_eq!(look().changed_ms, Some(100_000));
    for (name, at) in [("f", 200), ("new", 300)] {
        fs::write(one.join(name), "edited\n").unwrap();
        let file = OpenOptions::new().write(true).open(one.join(name)).unwrap();
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(at);
        file.set_times(FileTimes::new().set_modified(time)).unwrap();
        assert_eq!(look().changed_ms, Some(at * 1_000));
    }
    let ran = fs::read_to_string(&ran).unwrap();
    assert!(
        !ran.contains(" diff ") && !ran.contains("merge-base"),
        "{ran}"
    );
    assert_eq!(scratch.private_folders(), 0);
}

#[test]
fn a_worktree_whose_git_leads_elsewhere_is_refused() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    let two = scratch.worktree("two");
    let other = Scratch::new();
    let foreign = other.worktree("foreign");
    let dot_git = one.join(".git");

    // Another repository's worktree in its place.
    fs::copy(foreign.join(".git"), &dot_git).unwrap();
    assert_eq!(
        scratch.read_in(&scratch.repo, &one),
        Err(ChangesError::WorktreeElsewhere)
    );
    // Another repository.
    fs::remove_file(&dot_git).unwrap();
    scratch.git_in(&one, &["init", "-q"]);
    assert_eq!(
        scratch.read_in(&scratch.repo, &one),
        Err(ChangesError::WorktreeElsewhere)
    );
    // A link to this repository, which would be followed out of the folder.
    fs::remove_dir_all(&dot_git).unwrap();
    symlink(two.join(".git"), &dot_git).unwrap();
    assert_eq!(
        scratch.read_in(&scratch.repo, &one),
        Err(ChangesError::WorktreeElsewhere)
    );
    assert_eq!(
        names(&scratch.list())
            .iter()
            .filter(|name| *name == "one")
            .count(),
        0
    );
}

#[test]
fn a_bare_repositorys_worktrees_are_shown_without_it() {
    let scratch = Scratch::new();
    let bare = scratch.path("bare.git");
    scratch.git(&["clone", "-q", "--bare", &text(&scratch.repo), &text(&bare)]);
    let one = scratch.path("from-bare");
    let two = scratch.path("two-bare");
    for (path, name) in [(&one, "a"), (&two, "b")] {
        scratch.git_in(&bare, &["worktree", "add", "-q", "-b", name, &text(path)]);
    }
    fs::write(two.join("new"), "n\n").unwrap();
    let mut listed = names(&scratch.list_from(&one, &scratch.adapter()));
    listed.sort();
    assert_eq!(listed, ["from-bare", "two-bare"]);
    assert_eq!(paths(&scratch.read_in(&one, &real(&two)).unwrap()), ["new"]);
    assert_eq!(
        scratch.read_in(&one, &real(&bare)),
        Err(ChangesError::WorktreeGone)
    );
}

#[test]
fn a_space_in_a_subfolder_shows_that_folder_of_the_worktree() {
    let scratch = Scratch::new();
    scratch.write("app/web/a", "a\n");
    scratch.commit("web");
    let one = scratch.worktree("one");
    fs::write(one.join("app/web/a"), "b\n").unwrap();
    fs::write(one.join("app/web/new"), "n\n").unwrap();
    fs::write(one.join("f"), "outside\n").unwrap();
    let space = scratch.repo.join("app/web");
    let read = scratch.read_in(&space, &one).unwrap();
    assert_eq!(paths(&read), ["a", "new"]);
    assert_eq!(read.head.prefix, "app/web/");
    let listed = scratch.list_from(&space, &scratch.adapter());
    assert!(find(&listed, &real(&scratch.repo)).own);

    // The folder isn't there, or is a link that leads out of the worktree.
    let gone = Err(ChangesError::NoFolderInWorktree("app/web".to_owned()));
    fs::remove_dir_all(one.join("app/web")).unwrap();
    assert_eq!(scratch.read_in(&space, &one), gone);
    symlink(&space, one.join("app/web")).unwrap();
    assert_eq!(scratch.read_in(&space, &one), gone);
}

#[test]
fn links_in_a_worktree_are_not_followed() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    fs::write(scratch.path("secret"), "secret\n").unwrap();
    symlink(scratch.path("secret"), one.join("link")).unwrap();
    symlink(scratch.path(""), one.join("folder")).unwrap();
    let read = scratch.read_in(&scratch.repo, &one).unwrap();
    assert_eq!(paths(&read), ["folder", "link"]);
    assert!(read
        .files
        .iter()
        .all(|file| !file.patch.contains("+secret\n")));
}

#[test]
fn programs_a_worktree_names_do_not_run() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    let ran = scratch.path("ran");
    let script = scratch.path("program");
    write_executable(
        &script,
        &format!("#!/bin/sh\ntouch '{}'\ncat\n", ran.display()),
    );
    let program = text(&script);
    // Settings of that worktree alone, which the space's folder doesn't have.
    scratch.git(&["config", "extensions.worktreeConfig", "true"]);
    for key in [
        "filter.x.clean",
        "filter.x.process",
        "core.fsmonitor",
        "diff.external",
    ] {
        scratch.git_in(&one, &["config", "--worktree", key, &program]);
    }
    fs::write(one.join(".gitattributes"), "* filter=x\n").unwrap();
    fs::write(one.join("f"), "changed\n").unwrap();
    let read = scratch.read_in(&scratch.repo, &one).unwrap();
    assert_eq!(paths(&read), [".gitattributes", "f"]);
    assert_eq!(scratch.count(&shown(&one)).unwrap().files, Some(2));
    assert_eq!(scratch.list().worktrees.len(), 2);
    assert!(!ran.exists(), "a program ran");
}

#[test]
fn a_count_is_what_a_read_lists() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    let clean = scratch.count(&shown(&one)).unwrap();
    assert_eq!(clean.files, Some(0));
    scratch.git_in(&one, &["mv", "f", "renamed"]);
    fs::write(one.join("g"), "g\n").unwrap();
    fs::write(one.join("odd\nname"), "o\n").unwrap();
    fs::create_dir_all(one.join("in/side")).unwrap();
    fs::write(one.join("in/side/new"), "n\n").unwrap();
    fs::create_dir_all(one.join(".workspace")).unwrap();
    fs::write(one.join(".workspace/x"), "x\n").unwrap();
    let read = scratch.read_in(&scratch.repo, &one).unwrap();
    let count = scratch.count(&shown(&one)).unwrap();
    assert_eq!((count.files, read.files.len()), (Some(4), 4));
    assert!(count.changed_ms > clean.changed_ms, "{count:?} {clean:?}");
    // Against the base the space names, as a read is.
    let based = ChangesTarget {
        base: BaseName::parse("HEAD").unwrap(),
        ..shown(&one)
    };
    fs::write(one.join("committed"), "c\n").unwrap();
    scratch.git_in(&one, &["add", "-A"]);
    scratch.git_in(&one, &["commit", "-q", "-m", "all"]);
    assert_eq!(scratch.count(&based).unwrap().files, Some(0));
    assert_eq!(scratch.private_folders(), 0);
}

#[test]
fn a_count_stops_when_told_to_and_at_its_limit() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    let pid = scratch.path("pid");
    let script = format!(
        "case \"$*\" in *status*) echo $$ > '{}'; sleep 60;; esac\nexec \"$git\" \"$@\"",
        pid.display()
    );
    let slow = scratch.with_script(&script, |_| {});
    let cancel = Cancel::default();
    let target = shown(&one);
    thread::scope(|scope| {
        let count = scope.spawn(|| slow.count(&text(&scratch.repo), &target, true, &cancel));
        let started = Instant::now();
        while fs::read_to_string(&pid).map_or(true, |pid| pid.trim().is_empty()) {
            assert!(started.elapsed() < Duration::from_secs(30), "never began");
            thread::sleep(Duration::from_millis(5));
        }
        cancel.cancel();
        assert_eq!(count.join().unwrap(), Err(ChangesError::Cancelled));
    });
    assert!(!alive(&fs::read_to_string(&pid).unwrap()));

    let short = scratch.with_script(&script, |config| {
        config.count_limit = Duration::from_millis(1_500);
    });
    let count = short.count(&text(&scratch.repo), &shown(&one), true, &Cancel::default());
    assert_eq!(count, Err(ChangesError::TookTooLong));
}

#[test]
fn a_branch_switched_inside_a_worktree_is_seen() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    let adapter = scratch.adapter();
    let check = || {
        adapter
            .check(&text(&scratch.repo), &shown(&one), &Cancel::default())
            .unwrap()
    };
    let before = check();
    assert_eq!(check(), before);
    scratch.git_in(&one, &["switch", "-q", "-c", "other"]);
    assert_ne!(check(), before);
    let read = scratch.read_in(&scratch.repo, &one).unwrap();
    assert_eq!(read.head.branch.as_deref(), Some("other"));
    assert_eq!(find(&scratch.list(), &one).branch.as_deref(), Some("other"));
}

/// A repository with more worktrees than one list holds, made as git keeps them: adding each with
/// git would take a minute.
#[test]
fn a_long_list_is_cut_at_the_newest() {
    let scratch = Scratch::new();
    let one = scratch.worktree("one");
    let kept = scratch.repo.join(".git/worktrees");
    for n in 0..WORKTREES_MAX + 10 {
        let (folder, private) = (
            scratch.path(&format!("w{n:03}")),
            kept.join(format!("w{n:03}")),
        );
        fs::create_dir(&folder).unwrap();
        fs::create_dir(&private).unwrap();
        fs::write(
            folder.join(".git"),
            format!("gitdir: {}\n", private.display()),
        )
        .unwrap();
        fs::write(
            private.join("gitdir"),
            format!("{}/.git\n", folder.display()),
        )
        .unwrap();
        fs::write(private.join("commondir"), "../..\n").unwrap();
        for name in ["HEAD", "index"] {
            fs::copy(kept.join("one").join(name), private.join(name)).unwrap();
        }
        written(&private, 1_000 + n as u64);
    }
    written(&kept.join("one"), 1);
    let list = scratch.ordered();
    assert_eq!((list.worktrees.len(), list.left_out), (WORKTREES_MAX, 12));
    assert_eq!(names(&list)[..3], ["repo", "w209", "w208"]);
    // One past the end can still be shown by its path.
    assert!(scratch.read_in(&scratch.repo, &one).is_ok());
}

#[test]
fn a_folder_with_no_repository_has_no_worktrees() {
    let scratch = Scratch::new();
    let found = scratch
        .adapter()
        .worktrees(&text(&scratch.path("home")), &Cancel::default());
    assert_eq!(found, Err(ChangesError::NoRepository));
    let old = scratch.with_script("echo 'git version 2.30.1'", |_| {});
    let found = old.worktrees(&text(&scratch.repo), &Cancel::default());
    assert_eq!(
        found.unwrap_err().to_string(),
        "Combine needs git 2.38 or later; this host has 2.30."
    );
}
