//! What clients call terminals and spaces: plain one-line names, cut to 64 characters.

use combine_protocol::TermId;
use combined::core::{folder_name, plain_name, terminal_name, NAME_MAX_CHARS};
use combined::model::{TermGroup, TermInfo, TermState};

fn info(argv: &[&str]) -> TermInfo {
    TermInfo {
        id: TermId("hc:t9".to_string()),
        cwd: "/work".to_string(),
        argv: argv.iter().map(|a| a.to_string()).collect(),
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

fn grouped(tab: &str) -> Option<TermGroup> {
    Some(TermGroup {
        key: "sp1".to_string(),
        space_name: Some("app".to_string()),
        tab_name: Some(tab.to_string()),
    })
}

#[test]
fn plain_name_collapses_strips_and_cuts() {
    assert_eq!(plain_name("  a\tb\n\u{202E}c\u{7}  "), "a b c");
    assert_eq!(plain_name("\u{2066}\u{0}"), "");
    let cut = plain_name(&"x".repeat(200));
    assert_eq!(cut.chars().count(), NAME_MAX_CHARS);
    assert!(cut.ends_with('…'));
    let exact = "y".repeat(NAME_MAX_CHARS);
    assert_eq!(plain_name(&exact), exact);
    let cut = plain_name(&"ab ".repeat(40));
    assert!(cut.chars().count() <= NAME_MAX_CHARS);
    assert!(cut.ends_with('…'));
    assert!(!cut.contains(" …"), "{cut:?}");
}

#[test]
fn folder_name_is_the_last_part() {
    assert_eq!(folder_name("/work/combine"), "combine");
    assert_eq!(folder_name("/work/combine/"), "combine");
    assert_eq!(folder_name("/"), "/");
    assert_eq!(folder_name(""), "/");
    assert_eq!(folder_name("rel/x"), "x");
}

#[test]
fn a_terminal_is_named_by_its_label_then_its_tab_then_its_program_then_its_id() {
    let mut labelled = info(&["/bin/sh", "-c", "exec opencode"]);
    labelled.labels = [("name".to_string(), "build \u{202E}box".to_string())].into();
    labelled.group = grouped("OpenCode");
    assert_eq!(terminal_name(&labelled), "build box");

    labelled.labels = [("name".to_string(), "x".repeat(1025))].into();
    assert_eq!(
        terminal_name(&labelled),
        "OpenCode",
        "an over-long label is ignored"
    );

    let mut tab = info(&["/bin/sh", "-c", "exec opencode"]);
    tab.group = grouped(" \t ");
    assert_eq!(terminal_name(&tab), "sh", "a blank tab name is skipped");
    tab.group = grouped("OpenCode");
    assert_eq!(terminal_name(&tab), "OpenCode");

    assert_eq!(terminal_name(&info(&["/usr/local/bin/claude"])), "claude");
    assert_eq!(terminal_name(&info(&[])), "hc:t9");
}
