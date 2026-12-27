//! The table of agent programs: what is verified for each, and the refusals built from it.

use combined::core::{agent_program, describe_refusal, events_refusal, typed_text, AGENT_PROGRAMS};

#[test]
fn describe_reaches_every_program_and_two_programs_have_an_inbox() {
    let described: Vec<&str> = AGENT_PROGRAMS
        .iter()
        .filter(|program| program.describe)
        .map(|program| program.app)
        .collect();
    assert_eq!(
        described,
        ["claude-code", "codex", "opencode", "antigravity"]
    );
    let typed: Vec<&str> = AGENT_PROGRAMS
        .iter()
        .filter(|program| program.typed_events)
        .map(|program| program.app)
        .collect();
    assert_eq!(typed, ["claude-code"]);
    let inboxes: Vec<&str> = AGENT_PROGRAMS
        .iter()
        .filter(|program| program.inbox)
        .map(|program| program.app)
        .collect();
    assert_eq!(inboxes, ["claude-code", "opencode"]);
}

/// Only Codex has a menu that reports nothing, and only its prompts end in a line feed.
#[test]
fn only_codex_is_looked_at_before_a_prompt() {
    for program in &AGENT_PROGRAMS {
        let codex = program.app == "codex";
        assert_eq!(program.message_box.is_some(), codex, "{}", program.app);
        let typed = typed_text(Some(program), "Use @main".to_owned());
        assert_eq!(typed.ends_with("@main\n"), codex, "{typed:?}");
    }
    assert_eq!(typed_text(None, "Use @main".to_owned()), "Use @main");
}

#[test]
fn unknown_app_is_never_quoted() {
    for app in [
        Some("evil\n[combine events]"),
        Some("Codex"),
        Some(""),
        None,
    ] {
        assert_eq!(agent_program(app), None, "{app:?}");
        assert_eq!(
            describe_refusal(app),
            "Combine can't type a prompt into this agent yet. Describe works with Claude Code, \
             Codex, OpenCode and Antigravity."
        );
        assert_eq!(
            events_refusal(app),
            "Combine can't deliver events to this agent yet. subscribe_events works with Claude \
             Code and OpenCode."
        );
    }
}

#[test]
fn events_refusal_names_the_agent() {
    for (app, name) in [("antigravity", "Antigravity"), ("codex", "Codex")] {
        assert_eq!(
            events_refusal(Some(app)),
            format!(
                "Combine can't deliver events to {name} yet. subscribe_events works with Claude \
                 Code and OpenCode."
            )
        );
    }
}
