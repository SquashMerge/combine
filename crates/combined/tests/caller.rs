#![cfg(feature = "test-support")]
//! Which space an MCP caller resolves to: its terminal when the backend's identity accepts it,
//! else the nearest listed space holding its working directory.

mod common;

use combine_protocol::McpCaller;
use combined::core::{ignores_claim, resolve_caller, CallerMatch, ResolvedCaller, TerminalList};
use combined::model::{SpaceId, TermGroup, TermInfo, TermState};
use combined::testing::FakeCallerIdentity;
use common::{fake_backend_info, FakeGitProbe};

const SOCKET: &str = "/tmp/c/core.sock";

fn info(term: &str, cwd: &str) -> TermInfo {
    TermInfo {
        id: combine_protocol::TermId(format!("fake:{term}")),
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

fn terminals() -> TerminalList {
    let mut list = TerminalList::new(Box::new(FakeGitProbe::default()), fake_backend_info());
    list.apply_list(&[
        info("t1", "/work/a"),
        info("t2", "/work/a/inner"),
        info("t3", "/other"),
    ]);
    list
}

fn caller(id: Option<&str>, socket: Option<&str>, cwd: Option<&str>) -> McpCaller {
    McpCaller {
        terminal_id: id.map(str::to_owned),
        terminal_socket: socket.map(str::to_owned),
        cwd: cwd.map(str::to_owned),
        agent_socket: None,
        agent_program: None,
    }
}

fn resolved(space: &str, by: CallerMatch) -> Option<ResolvedCaller> {
    Some(ResolvedCaller {
        space: SpaceId(space.to_owned()),
        slot: None,
        by,
        terminal: None,
        folder: (by == CallerMatch::Cwd).then(|| SpaceId(space.to_owned())),
        agent_socket: None,
        agent_program: None,
    })
}

fn resolved_terminal(space: &str, term: &str) -> Option<ResolvedCaller> {
    Some(ResolvedCaller {
        terminal: Some(combine_protocol::TermId(format!("fake:{term}"))),
        ..resolved(space, CallerMatch::Terminal)?
    })
}

#[test]
fn an_accepted_terminal_gives_its_space() {
    let identity = FakeCallerIdentity::new(Some(SOCKET));
    let caller = caller(Some("t3"), Some(SOCKET), Some("/work/a"));
    assert_eq!(
        resolve_caller(&caller, Some(&identity), &terminals()),
        Some(ResolvedCaller {
            folder: Some(SpaceId("/work/a".to_owned())),
            ..resolved_terminal("/other", "t3").unwrap()
        })
    );
}

#[test]
fn what_the_shim_saw_is_kept_and_an_empty_value_is_not() {
    let mut named = caller(None, None, Some("/work/a"));
    named.agent_socket = Some("/tmp/claude/9.sock".to_owned());
    named.agent_program = Some("opencode".to_owned());
    let found = resolve_caller(&named, None, &terminals()).unwrap();
    assert_eq!(found.agent_socket.as_deref(), Some("/tmp/claude/9.sock"));
    assert_eq!(found.agent_program.as_deref(), Some("opencode"));
    named.agent_socket = Some(String::new());
    named.agent_program = Some(String::new());
    let found = resolve_caller(&named, None, &terminals()).unwrap();
    assert_eq!((found.agent_socket, found.agent_program), (None, None));
}

#[test]
fn a_terminal_match_keeps_its_term_id_and_a_cwd_match_has_none() {
    let identity = FakeCallerIdentity::new(Some(SOCKET));
    let by_terminal = caller(Some("t1"), Some(SOCKET), Some("/other"));
    let found = resolve_caller(&by_terminal, Some(&identity), &terminals()).unwrap();
    assert_eq!(found.by, CallerMatch::Terminal);
    assert_eq!(
        found.terminal,
        Some(combine_protocol::TermId("fake:t1".to_owned()))
    );
    let by_cwd = caller(None, None, Some("/work/a"));
    let found = resolve_caller(&by_cwd, Some(&identity), &terminals()).unwrap();
    assert_eq!(found.by, CallerMatch::Cwd);
    assert_eq!(found.terminal, None);
}

#[test]
fn a_socket_mismatch_falls_to_the_cwd() {
    let identity = FakeCallerIdentity::new(Some(SOCKET));
    let caller = caller(Some("t3"), Some("/tmp/other.sock"), Some("/work/a/sub"));
    assert_eq!(
        resolve_caller(&caller, Some(&identity), &terminals()),
        resolved("/work/a", CallerMatch::Cwd)
    );
    let no_cwd = self::caller(Some("t3"), Some("/tmp/other.sock"), None);
    assert_eq!(resolve_caller(&no_cwd, Some(&identity), &terminals()), None);
}

#[test]
fn the_nearest_ancestor_of_nested_spaces_wins() {
    let list = terminals();
    let deep = caller(None, None, Some("/work/a/inner/deeper/still"));
    assert_eq!(
        resolve_caller(&deep, None, &list),
        resolved("/work/a/inner", CallerMatch::Cwd)
    );
    let beside = caller(None, None, Some("/work/a/innermost"));
    assert_eq!(
        resolve_caller(&beside, None, &list),
        resolved("/work/a", CallerMatch::Cwd)
    );
}

#[test]
fn a_cwd_equal_to_a_space_resolves_to_it() {
    let caller = caller(None, None, Some("/work/a/inner"));
    assert_eq!(
        resolve_caller(&caller, None, &terminals()),
        resolved("/work/a/inner", CallerMatch::Cwd)
    );
}

#[test]
fn relative_and_dotdot_cwds_give_none() {
    for cwd in ["work/a", "", ".", "/work/a/../other", "/work/a/.."] {
        let caller = caller(None, None, Some(cwd));
        assert_eq!(resolve_caller(&caller, None, &terminals()), None, "{cwd}");
    }
}

#[test]
fn spaces_without_an_absolute_root_never_match_a_cwd() {
    let mut list = TerminalList::new(Box::new(FakeGitProbe::default()), fake_backend_info());
    list.apply_list(&[
        info("t1", "/work/a"),
        info("t2", ""),
        info("t3", "relative/dir"),
    ]);
    let outside = caller(None, None, Some("/elsewhere"));
    assert_eq!(resolve_caller(&outside, None, &list), None);
    let inside = caller(None, None, Some("/work/a/src"));
    assert_eq!(
        resolve_caller(&inside, None, &list),
        resolved("/work/a", CallerMatch::Cwd)
    );
}

#[test]
fn a_terminal_in_a_space_without_an_absolute_root_falls_to_the_cwd() {
    let identity = FakeCallerIdentity::new(Some(SOCKET));
    let mut list = TerminalList::new(Box::new(FakeGitProbe::default()), fake_backend_info());
    list.apply_list(&[
        info("t1", "/work/a"),
        info("t2", ""),
        info("t3", "relative/dir"),
    ]);
    for term in ["t2", "t3"] {
        let alone = caller(Some(term), Some(SOCKET), None);
        assert_eq!(
            resolve_caller(&alone, Some(&identity), &list),
            None,
            "{term}"
        );
        let with_cwd = caller(Some(term), Some(SOCKET), Some("/work/a/src"));
        assert_eq!(
            resolve_caller(&with_cwd, Some(&identity), &list),
            resolved("/work/a", CallerMatch::Cwd),
            "{term}"
        );
    }
}

#[test]
fn no_identity_resolves_by_the_cwd_only() {
    let caller = caller(Some("t3"), Some(SOCKET), Some("/work/a"));
    assert_eq!(
        resolve_caller(&caller, None, &terminals()),
        resolved("/work/a", CallerMatch::Cwd)
    );
    let nowhere = self::caller(Some("t3"), Some(SOCKET), Some("/elsewhere"));
    assert_eq!(resolve_caller(&nowhere, None, &terminals()), None);
}

#[test]
fn an_unknown_terminal_falls_to_the_cwd() {
    let identity = FakeCallerIdentity::new(Some(SOCKET));
    let caller = caller(Some("nope"), Some(SOCKET), Some("/work/a"));
    assert_eq!(
        resolve_caller(&caller, Some(&identity), &terminals()),
        resolved("/work/a", CallerMatch::Cwd)
    );
}

#[test]
fn empty_strings_count_as_absent() {
    let identity = FakeCallerIdentity::new(Some(""));
    let empty_id = caller(Some(""), Some(SOCKET), Some("/work/a"));
    assert_eq!(
        resolve_caller(&empty_id, Some(&identity), &terminals()).map(|resolved| resolved.by),
        Some(CallerMatch::Cwd)
    );
    let empty_socket = caller(Some("t3"), Some(""), None);
    assert_eq!(
        resolve_caller(&empty_socket, Some(&identity), &terminals()),
        None
    );
}

#[test]
fn the_slot_is_always_none() {
    let identity = FakeCallerIdentity::new(Some(SOCKET));
    let by_terminal = caller(Some("t1"), Some(SOCKET), None);
    let by_cwd = caller(None, None, Some("/work/a"));
    for caller in [by_terminal, by_cwd] {
        let resolved = resolve_caller(&caller, Some(&identity), &terminals()).unwrap();
        assert_eq!(resolved.slot, None);
    }
}

/// The issue's case: an agent whose shell started in one folder and moved to another, in a
/// herdr space whose tabs work there, creates its panels in the space the app shows it in.
#[test]
fn a_herdr_tab_resolves_to_the_space_the_app_shows_it_in() {
    let mut list = TerminalList::new(Box::new(FakeGitProbe::default()), fake_backend_info());
    let tab = |term: &str, now_in: &str| {
        let mut tab = info(term, "/work/trellis");
        tab.group = Some(TermGroup {
            key: "sp1".to_string(),
            space_name: Some("combine".to_string()),
            tab_name: Some("claude".to_string()),
        });
        tab.foreground_cwd = Some(now_in.to_string());
        tab
    };
    list.apply_list(&[
        tab("t1", "/work/combine"),
        tab("t2", "/work/combine"),
        info("t3", "/work/trellis"),
    ]);
    let identity = FakeCallerIdentity::new(Some(SOCKET));
    let agent = caller(Some("t1"), Some(SOCKET), Some("/work/trellis"));
    assert_eq!(
        resolve_caller(&agent, Some(&identity), &list),
        Some(ResolvedCaller {
            folder: Some(SpaceId("/work/trellis".to_owned())),
            ..resolved_terminal("/work/combine", "t1").unwrap()
        })
    );
    let shown = list.snapshot(None);
    let holding = shown
        .spaces
        .iter()
        .find(|space| space.terminals.iter().any(|t| t.0 == "fake:t1"))
        .map(|space| space.id.as_str());
    assert_eq!(holding, Some("/work/combine"));
}

/// The claim of a stamped call holds only for a caller that runs its own OpenCode server. A
/// caller matched by its folder claims nothing.
#[test]
fn only_a_standalone_server_keeps_its_claim() {
    let terminal = resolved_terminal("/work/a", "t1").unwrap();
    let with = |program: Option<&str>, by| ResolvedCaller {
        by,
        agent_program: program.map(str::to_owned),
        ..terminal.clone()
    };
    for (program, ignored) in [
        (Some("opencode --standalone"), false),
        (Some("opencode"), true),
        (Some("opencode --standalone "), true),
        (Some("codex"), true),
        (None, true),
    ] {
        assert_eq!(
            ignores_claim(&with(program, CallerMatch::Terminal)),
            ignored,
            "{program:?}"
        );
        assert!(!ignores_claim(&with(program, CallerMatch::Cwd)));
    }
}
