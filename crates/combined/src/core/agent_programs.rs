//! The agent programs Combine knows, and what has been verified for each: whether a multi-line
//! paste typed into it is submitted exactly once, and whether it has an inbox Combine delivers to.
//! The refusals here never quote the program's own `app` text.

/// How an agent program reads `$name` in the text of a prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dollar {
    /// As a call of the skill of that name, or it isn't known that it doesn't.
    CallsSkill,
    /// As any other text.
    Plain,
}

/// How the program whose status reports `app` reads `$name`.
pub fn dollar(app: Option<&str>) -> Dollar {
    agent_program(app).map_or(Dollar::CallsSkill, |program| program.dollar)
}

/// One agent program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentProgram {
    /// `app` in the program's status report.
    pub app: &'static str,
    /// What people and agents are told it is.
    pub name: &'static str,
    /// Describe may type a prompt into it.
    pub describe: bool,
    /// Events may be typed into its terminal.
    pub typed_events: bool,
    /// Events may go to its inbox.
    pub inbox: bool,
    /// `Plain` only where that is known.
    pub dollar: Dollar,
}

pub const AGENT_PROGRAMS: [AgentProgram; 4] = [
    AgentProgram {
        app: "claude-code",
        name: "Claude Code",
        describe: true,
        typed_events: true,
        inbox: true,
        dollar: Dollar::Plain,
    },
    AgentProgram {
        app: "codex",
        name: "Codex",
        describe: false,
        typed_events: false,
        inbox: false,
        dollar: Dollar::CallsSkill,
    },
    AgentProgram {
        app: "opencode",
        name: "OpenCode",
        describe: true,
        typed_events: false,
        inbox: true,
        dollar: Dollar::Plain,
    },
    AgentProgram {
        app: "antigravity",
        name: "Antigravity",
        describe: true,
        typed_events: false,
        inbox: false,
        dollar: Dollar::CallsSkill,
    },
];

/// The known program whose status reports `app`.
pub fn agent_program(app: Option<&str>) -> Option<&'static AgentProgram> {
    AGENT_PROGRAMS
        .iter()
        .find(|program| Some(program.app) == app)
}

/// The text of a refusal for a prompt typed into an agent Describe can't reach.
pub fn describe_refusal(app: Option<&str>) -> String {
    format!(
        "Combine can't type a prompt into {} yet. Describe works with {}.",
        shown(app),
        names(|program| program.describe)
    )
}

/// The text of a refusal for an event subscription of an agent events can't reach.
pub fn events_refusal(app: Option<&str>) -> String {
    format!(
        "Combine can't deliver events to {} yet. subscribe_events works with {}.",
        shown(app),
        names(|program| program.typed_events || program.inbox)
    )
}

/// The text of a refusal for a caller whose harness named no session, where events would go to
/// a session's inbox.
pub fn unknown_session_refusal() -> String {
    format!(
        "Combine can't tell which agent session is calling, so it can't deliver events to it. subscribe_events works with {}.",
        names(|program| program.typed_events || program.inbox)
    )
}

fn shown(app: Option<&str>) -> &'static str {
    agent_program(app).map_or("this agent", |program| program.name)
}

/// The names of the programs `works` holds of, as a sentence lists them.
fn names(works: fn(&AgentProgram) -> bool) -> String {
    let names: Vec<&str> = AGENT_PROGRAMS
        .iter()
        .filter(|program| works(program))
        .map(|program| program.name)
        .collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    }
}
