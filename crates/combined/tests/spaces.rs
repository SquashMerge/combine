//! Spaces: which folder, worktree or repository each terminal belongs to, groups of terminals
//! (herdr's spaces, as the adapter reads them), and what each space is called.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use combine_protocol::TermId;
use combined::core::Spaces;
use combined::model::{RootKind, Space, SpaceId, TermGroup, TermInfo, TermState};
use combined::ports::{GitEntry, GitProbe};
use common::FakeGitProbe;

fn info(id: &str, cwd: &str) -> TermInfo {
    TermInfo {
        id: TermId(id.to_string()),
        cwd: cwd.to_string(),
        argv: vec!["sh".to_string()],
        state: TermState::Running,
        labels: Default::default(),
        cols: 80,
        rows: 24,
        title: None,
        agent: None,
        foreground_cwd: None,
        group: None,
    }
}

/// A terminal a terminal manager groups: its group's key, `"<space name> / <tab name>"` (no
/// names without ` / `) and its foreground folder.
fn tab(id: &str, cwd: &str, now_in: &str, key: &str, place: &str) -> TermInfo {
    let mut info = info(id, cwd);
    let (space_name, tab_name) = match place.split_once(" / ") {
        Some((space, tab)) => (Some(space.to_string()), Some(tab.to_string())),
        None => (None, None),
    };
    info.group = Some(TermGroup {
        key: key.to_string(),
        space_name,
        tab_name,
    });
    info.foreground_cwd = Some(now_in.to_string());
    info
}

fn id(text: &str) -> TermId {
    TermId(text.to_string())
}

fn spaces(probe: FakeGitProbe) -> Spaces {
    Spaces::new(Box::new(probe))
}

fn space(path: &str, kind: RootKind, terminals: &[&str]) -> Space {
    let name = path
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or("/");
    named(path, kind, terminals, name)
}

fn named(path: &str, kind: RootKind, terminals: &[&str], name: &str) -> Space {
    Space {
        id: SpaceId(path.to_string()),
        kind,
        terminals: terminals.iter().map(|t| id(t)).collect(),
        name: name.to_string(),
    }
}

fn space_of(spaces: &Spaces, term: &str) -> Option<String> {
    spaces.space_of(&id(term)).map(|space| space.0.clone())
}

#[test]
fn terminal_joins_its_git_root() {
    let mut spaces = spaces(FakeGitProbe::default().with_repository("/work/repo"));
    spaces.apply_list(&[
        info("fake:1", "/work/repo/src/deep"),
        info("fake:2", "/work/repo"),
    ]);
    assert_eq!(
        spaces.spaces(),
        [space(
            "/work/repo",
            RootKind::Repository,
            &["fake:1", "fake:2"]
        )]
    );
    assert_eq!(
        spaces.space_of(&id("fake:1")),
        Some(&SpaceId("/work/repo".to_string()))
    );
    assert_eq!(spaces.space_of(&id("fake:9")), None);
}

#[test]
fn worktree_is_its_own_space() {
    let mut spaces = spaces(FakeGitProbe::default().with_worktree("/work/tree"));
    spaces.apply_list(&[info("fake:1", "/work/tree/sub")]);
    assert_eq!(
        spaces.spaces(),
        [space("/work/tree", RootKind::Worktree, &["fake:1"])]
    );
}

#[test]
fn worktree_inside_a_repository_is_its_own_space() {
    let mut spaces = spaces(
        FakeGitProbe::default()
            .with_repository("/work/repo")
            .with_worktree("/work/repo/wt"),
    );
    spaces.apply_list(&[
        info("fake:1", "/work/repo/wt/a"),
        info("fake:2", "/work/repo/b"),
    ]);
    assert_eq!(
        spaces.spaces(),
        [
            space("/work/repo", RootKind::Repository, &["fake:2"]),
            space("/work/repo/wt", RootKind::Worktree, &["fake:1"]),
        ]
    );
}

#[test]
fn folder_outside_git_is_its_own_space() {
    let mut spaces = spaces(FakeGitProbe::default().with_repository("/other"));
    spaces.apply_list(&[
        info("fake:1", "/tmp/scratch/"),
        info("fake:2", "/tmp/./scratch"),
        info("fake:3", "/tmp/scratch/inner"),
    ]);
    assert_eq!(
        spaces.spaces(),
        [
            space("/tmp/scratch", RootKind::Folder, &["fake:1", "fake:2"]),
            space("/tmp/scratch/inner", RootKind::Folder, &["fake:3"]),
        ]
    );
}

#[test]
fn relative_cwd_is_its_own_space() {
    let mut spaces = spaces(FakeGitProbe::default().with_repository("work"));
    spaces.apply_list(&[info("fake:1", "work/x"), info("fake:2", "")]);
    assert_eq!(
        spaces.spaces(),
        [
            named("", RootKind::Folder, &["fake:2"], "/"),
            named("work/x", RootKind::Folder, &["fake:1"], "x"),
        ]
    );
}

#[test]
fn a_terminal_outside_herdr_stays_when_its_program_changes_directory() {
    let mut spaces = spaces(FakeGitProbe::default().with_repository("/work/repo"));
    spaces.apply_list(&[info("fake:1", "/work/repo/a")]);
    let mut moved = info("fake:1", "/elsewhere");
    moved.foreground_cwd = Some("/elsewhere".to_string());
    spaces.apply_list(&[moved]);
    assert_eq!(
        spaces.spaces(),
        [space("/work/repo", RootKind::Repository, &["fake:1"])]
    );

    let mut both = vec![info("fake:1", "/work/repo/a"), info("fake:2", "/elsewhere")];
    both[0].foreground_cwd = Some("/elsewhere".to_string());
    spaces.apply_list(&both);
    assert_eq!(spaces.spaces().len(), 2);
}

#[test]
fn exited_stays_and_lost_leaves() {
    let mut spaces = spaces(FakeGitProbe::default().with_repository("/work/repo"));
    let mut list = vec![info("fake:1", "/work/repo"), info("fake:2", "/work/repo")];
    spaces.apply_list(&list);
    list[0].state = TermState::Exited { exit_code: Some(1) };
    spaces.apply_list(&list);
    assert_eq!(
        spaces.spaces(),
        [space(
            "/work/repo",
            RootKind::Repository,
            &["fake:1", "fake:2"]
        )]
    );
    list.remove(0);
    spaces.apply_list(&list);
    assert_eq!(
        spaces.spaces(),
        [space("/work/repo", RootKind::Repository, &["fake:2"])]
    );
    spaces.apply_list(&[]);
    assert!(spaces.spaces().is_empty());
    assert_eq!(spaces.space_of(&id("fake:2")), None);

    spaces.apply_list(&[info("fake:3", "/a"), info("fake:4", "/b")]);
    spaces.apply_list(&[info("fake:4", "/b")]);
    assert_eq!(
        spaces.spaces(),
        [space("/b", RootKind::Folder, &["fake:4"])]
    );
}

/// The issue's case: a tab whose shell started in one repository, then `cd` into another and
/// ran an agent, belongs with herdr's space, not the folder it started in.
#[test]
fn tabs_sharing_a_herdr_space_are_one_space_in_the_folder_they_work_in() {
    let mut spaces = spaces(
        FakeGitProbe::default()
            .with_repository("/work/combine")
            .with_repository("/work/trellis"),
    );
    spaces.apply_list(&[
        tab(
            "hc:t1",
            "/work/trellis",
            "/work/combine",
            "sp1",
            "combine / claude",
        ),
        info("hc:t2", "/work/trellis"),
        tab(
            "hc:t3",
            "/work/combine",
            "/work/combine/crates",
            "sp1",
            "combine / OpenCode",
        ),
    ]);
    assert_eq!(
        spaces.spaces(),
        [
            named(
                "/work/combine",
                RootKind::Repository,
                &["hc:t1", "hc:t3"],
                "combine"
            ),
            space("/work/trellis", RootKind::Repository, &["hc:t2"]),
        ]
    );
    assert_eq!(space_of(&spaces, "hc:t1").as_deref(), Some("/work/combine"));
}

#[test]
fn a_herdr_space_takes_the_folder_most_of_its_tabs_are_in() {
    let mut spaces = spaces(FakeGitProbe::default());
    let mut list = vec![
        tab("hc:t1", "/a", "/a", "sp1", "app / one"),
        tab("hc:t2", "/a", "/a", "sp1", "app / two"),
        tab("hc:t3", "/a", "/a", "sp1", "app / three"),
    ];
    spaces.apply_list(&list);
    assert_eq!(space_of(&spaces, "hc:t3").as_deref(), Some("/a"));

    // One `cd` in one tab doesn't move the space.
    list[2].foreground_cwd = Some("/b".to_string());
    spaces.apply_list(&list);
    assert_eq!(
        spaces.spaces(),
        [named(
            "/a",
            RootKind::Folder,
            &["hc:t1", "hc:t2", "hc:t3"],
            "app"
        )]
    );

    // Once most of them are elsewhere, the space is there: a new space ID.
    list[1].foreground_cwd = Some("/b".to_string());
    spaces.apply_list(&list);
    assert_eq!(
        spaces.spaces(),
        [named(
            "/b",
            RootKind::Folder,
            &["hc:t1", "hc:t2", "hc:t3"],
            "app"
        )]
    );
}

#[test]
fn a_tie_goes_to_the_folder_first_in_list_order() {
    let mut spaces = spaces(FakeGitProbe::default());
    spaces.apply_list(&[
        tab("hc:t1", "/x", "/b", "sp1", "app / one"),
        tab("hc:t2", "/x", "/a", "sp1", "app / two"),
        tab("hc:t3", "/x", "/a", "sp1", "app / three"),
        tab("hc:t4", "/x", "/b", "sp1", "app / four"),
    ]);
    assert_eq!(space_of(&spaces, "hc:t2").as_deref(), Some("/b"));
}

#[test]
fn without_a_foreground_folder_a_tab_counts_where_it_started() {
    let mut spaces = spaces(FakeGitProbe::default().with_repository("/work/repo"));
    let mut first = tab("hc:t1", "/work/repo/sub", "/other", "sp1", "repo / one");
    first.foreground_cwd = None;
    let mut second = tab("hc:t2", "/work/repo", "/other", "sp1", "repo / two");
    second.foreground_cwd = None;
    let third = tab("hc:t3", "/work/repo", "/other", "sp1", "repo / three");
    spaces.apply_list(&[first, second, third]);
    assert_eq!(space_of(&spaces, "hc:t3").as_deref(), Some("/work/repo"));
}

/// Two herdr spaces in one folder, and a terminal herdr doesn't manage there, are one Combine
/// space: its ID is the folder. Its name is the first `where` in list order.
#[test]
fn herdr_spaces_in_one_folder_share_it_and_the_first_name_wins() {
    let mut spaces = spaces(FakeGitProbe::default().with_repository("/work/repo"));
    spaces.apply_list(&[
        info("hc:t1", "/work/repo"),
        tab("hc:t2", "/tmp", "/work/repo", "sp2", "review / diff"),
        tab("hc:t3", "/tmp", "/work/repo/src", "sp1", "build / shell"),
    ]);
    assert_eq!(
        spaces.spaces(),
        [named(
            "/work/repo",
            RootKind::Repository,
            &["hc:t1", "hc:t2", "hc:t3"],
            "review"
        )]
    );
}

#[test]
fn the_space_name_is_the_space_part_of_where_else_the_folder() {
    let mut spaces = spaces(FakeGitProbe::default());
    spaces.apply_list(&[
        tab("hc:t1", "/a", "/a", "sp1", "my app / a / b"),
        tab("hc:t2", "/b", "/b", "sp2", "no separator"),
        tab("hc:t3", "/c", "/c", "sp3", " \u{202E} / tab"),
        tab("hc:t4", "/d", "/d", "sp4", "\u{7}left\tside  / tab"),
    ]);
    let names: Vec<(&str, &str)> = spaces
        .spaces()
        .iter()
        .map(|space| (space.id.0.as_str(), space.name.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("/a", "my app"),
            ("/b", "b"),
            ("/c", "c"),
            ("/d", "left side")
        ]
    );
}

#[test]
fn a_long_space_name_is_cut_to_64_characters() {
    let mut spaces = spaces(FakeGitProbe::default());
    let long = format!("{} / tab", "n".repeat(300));
    spaces.apply_list(&[tab("hc:t1", "/a", "/a", "sp1", &long)]);
    let name = &spaces.spaces()[0].name;
    assert_eq!(name.chars().count(), 64);
    assert!(name.ends_with('…'));
}

#[test]
fn a_terminal_that_leaves_herdr_goes_back_where_it_started() {
    let mut spaces = spaces(FakeGitProbe::default());
    let mut list = vec![tab("hc:t1", "/a", "/b", "sp1", "x / one")];
    spaces.apply_list(&list);
    assert_eq!(space_of(&spaces, "hc:t1").as_deref(), Some("/b"));
    list[0].group = None;
    spaces.apply_list(&list);
    assert_eq!(space_of(&spaces, "hc:t1").as_deref(), Some("/a"));
}

struct CountingProbe(Arc<AtomicUsize>);

impl GitProbe for CountingProbe {
    fn git_entry(&self, _dir: &str) -> GitEntry {
        self.0.fetch_add(1, Ordering::SeqCst);
        GitEntry::Absent
    }
}

#[test]
fn a_foreground_folder_is_located_again_only_when_it_changes() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut spaces = Spaces::new(Box::new(CountingProbe(Arc::clone(&calls))));
    let mut list = vec![tab("hc:t1", "/a", "/b/c", "sp1", "x / one")];
    spaces.apply_list(&list);
    let first = calls.load(Ordering::SeqCst);
    assert!(first > 0);
    for _ in 0..3 {
        spaces.apply_list(&list);
    }
    assert_eq!(calls.load(Ordering::SeqCst), first);
    list[0].foreground_cwd = Some("/d".to_string());
    spaces.apply_list(&list);
    assert!(calls.load(Ordering::SeqCst) > first);
}

fn spawn_group(spaces: &Spaces, space: &str) -> Option<String> {
    spaces
        .spawn_group(&SpaceId(space.to_string()))
        .map(|group| group.key.as_str())
        .map(str::to_string)
}

/// A terminal started in a herdr-managed space joins that herdr space: the space's spawn group
/// is the key its terminals are grouped by. A space no group manages has none.
#[test]
fn a_grouped_space_spawns_into_its_group_and_a_folder_space_into_none() {
    let mut spaces = spaces(
        FakeGitProbe::default()
            .with_repository("/work/combine")
            .with_repository("/work/trellis"),
    );
    spaces.apply_list(&[
        tab(
            "hc:t1",
            "/work/combine",
            "/work/combine",
            "sp1",
            "combine / claude",
        ),
        info("hc:t2", "/work/trellis"),
    ]);
    assert_eq!(
        spawn_group(&spaces, "/work/combine").as_deref(),
        Some("sp1")
    );
    assert_eq!(spawn_group(&spaces, "/work/trellis"), None);
    assert_eq!(spawn_group(&spaces, "/work/unlisted"), None);

    // A space whose last grouped terminal leaves its group spawns into none again.
    spaces.apply_list(&[info("hc:t2", "/work/trellis")]);
    assert_eq!(spawn_group(&spaces, "/work/combine"), None);
}

/// Several herdr spaces in one folder: the new terminal joins the group of the terminal that
/// names the space (the first in list order whose group names one), else the first terminal in
/// a group, in list order.
#[test]
fn a_space_of_several_groups_spawns_into_the_one_that_names_it() {
    let mut spaces = spaces(FakeGitProbe::default().with_repository("/work/repo"));
    // The first grouped terminal names no space; the next one does, so its group wins.
    spaces.apply_list(&[
        info("hc:t1", "/work/repo"),
        tab("hc:t2", "/tmp", "/work/repo", "sp2", "no separator"),
        tab("hc:t3", "/tmp", "/work/repo/src", "sp1", "build / shell"),
        tab("hc:t4", "/tmp", "/work/repo", "sp3", "review / diff"),
    ]);
    assert_eq!(spaces.spaces()[0].name, "build");
    assert_eq!(spawn_group(&spaces, "/work/repo").as_deref(), Some("sp1"));

    // With no group naming the space, the first grouped terminal in list order wins.
    spaces.apply_list(&[
        info("hc:t1", "/work/repo"),
        tab("hc:t2", "/tmp", "/work/repo", "sp2", "no separator"),
        tab("hc:t3", "/tmp", "/work/repo/src", "sp1", "nor here"),
    ]);
    assert_eq!(spaces.spaces()[0].name, "repo");
    assert_eq!(spawn_group(&spaces, "/work/repo").as_deref(), Some("sp2"));
}

/// Group keys are untrusted: a blank or over-long key is never a spawn group, even when the
/// terminal that carries it names the space.
#[test]
fn an_unusable_group_key_is_never_a_spawn_group() {
    let over = "s".repeat(combined::model::GROUP_KEY_MAX_BYTES + 1);
    let at_bound = "s".repeat(combined::model::GROUP_KEY_MAX_BYTES);
    for bad in [over.as_str(), " \t\u{7}", ""] {
        let mut spaces = spaces(FakeGitProbe::default());
        spaces.apply_list(&[tab("hc:t1", "/a", "/a", bad, "app / one")]);
        assert_eq!(spawn_group(&spaces, "/a"), None, "key {bad:?}");

        // A usable key later in the list is used instead.
        spaces.apply_list(&[
            tab("hc:t1", "/a", "/a", bad, "app / one"),
            tab("hc:t2", "/a", "/a", "sp9", "app / two"),
        ]);
        assert_eq!(spawn_group(&spaces, "/a").as_deref(), Some("sp9"));
    }
    let mut spaces = spaces(FakeGitProbe::default());
    spaces.apply_list(&[tab("hc:t1", "/a", "/a", &at_bound, "app / one")]);
    assert_eq!(spawn_group(&spaces, "/a"), Some(at_bound));
}

/// The terminal a space gets keeps the space's name when the one that gave it is gone.
#[test]
fn a_spawn_group_carries_the_name_of_the_space() {
    let id = SpaceId("/work/repo".to_string());
    let mut spaces = spaces(FakeGitProbe::default().with_repository("/work/repo"));
    spaces.apply_list(&[tab(
        "hc:t1",
        "/work/repo",
        "/work/repo",
        "sp1",
        "My  app / shell",
    )]);
    let group = spaces.spawn_group(&id).unwrap().clone();
    // As written, not made plain, and without the other terminal's tab.
    assert_eq!(group.space_name.as_deref(), Some("My  app"));
    assert_eq!(group.tab_name, None);

    let mut second = info("hc:t2", "/work/repo");
    second.group = Some(group);
    spaces.apply_list(&[second]);
    assert_eq!(spaces.spaces()[0].name, "My app");

    spaces.apply_list(&[tab(
        "hc:t1",
        "/work/repo",
        "/work/repo",
        "sp1",
        "no separator",
    )]);
    assert_eq!(spaces.spawn_group(&id).unwrap().space_name, None);
}
