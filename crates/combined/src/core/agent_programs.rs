//! The agent programs Combine knows, and what has been verified for each: whether a multi-line
//! paste typed into it is submitted exactly once, and whether it has an inbox Combine delivers to.
//! The refusals here never quote the program's own `app` text.

use crate::ports::CursorRow;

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

/// A program's message box, and how it looks when nothing is in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageBox {
    /// What its row starts with.
    pub prompt: &'static str,
    /// The program's own words after that, drawn dim.
    pub placeholder: &'static str,
    /// The cursor's column in it, from 0.
    pub column: u16,
}

impl MessageBox {
    /// Whether a prompt typed now goes into the box, and only the prompt: the cursor is in it and
    /// it is empty. A menu, a dialog or a search hides the cursor or has it elsewhere, and a
    /// draft takes the place of the box's own words. A draft of the same words isn't dim.
    pub fn takes_prompt(&self, cursor: Option<&CursorRow>) -> bool {
        cursor.is_some_and(|at| {
            at.column == self.column
                && at.text.strip_prefix(self.prompt) == Some(self.placeholder)
                && at.dim == self.placeholder
                && !is_image_label(&at.above)
        })
    }
}

/// `[Image #1]`: Codex draws an attached image that has no place in the draft in a row of its own
/// above the box, which still reads as empty.
fn is_image_label(row: &str) -> bool {
    row.strip_prefix("[Image #")
        .and_then(|rest| rest.strip_suffix(']'))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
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
    /// Set for a program that reports no `blocked` for its menus, where typed text is lost and the
    /// submit key picks an entry: a prompt is typed only while this box is seen empty.
    pub message_box: Option<MessageBox>,
}

pub const AGENT_PROGRAMS: [AgentProgram; 4] = [
    AgentProgram {
        app: "claude-code",
        name: "Claude Code",
        describe: true,
        typed_events: true,
        inbox: true,
        dollar: Dollar::Plain,
        message_box: None,
    },
    AgentProgram {
        app: "codex",
        name: "Codex",
        describe: true,
        typed_events: false,
        inbox: false,
        dollar: Dollar::CallsSkill,
        // Codex 0.179.0.
        message_box: Some(MessageBox {
            prompt: "› ",
            placeholder: "Ask Codex to do anything",
            column: 2,
        }),
    },
    AgentProgram {
        app: "opencode",
        name: "OpenCode",
        describe: true,
        typed_events: false,
        inbox: true,
        dollar: Dollar::Plain,
        message_box: None,
    },
    AgentProgram {
        app: "antigravity",
        name: "Antigravity",
        describe: true,
        typed_events: false,
        inbox: false,
        dollar: Dollar::CallsSkill,
        message_box: None,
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

/// The text of a refusal for a prompt to a program whose message box isn't there or isn't empty.
pub fn message_box_refusal(program: &AgentProgram) -> String {
    format!(
        "{} shows a menu or has a draft; close or clear it and send again.",
        program.name
    )
}

/// The text of a refusal for a prompt to a program whose screen couldn't be read.
pub fn unseen_refusal(program: &AgentProgram) -> String {
    format!(
        "Combine couldn't see {}'s screen, so it typed nothing; send again.",
        program.name
    )
}

/// `prompt` as it is typed into `program`. At a name Codex could complete, such as `@name` or
/// `$name`, its submit key picks the completion; a line feed after it ends the name, and Codex
/// drops it.
pub fn typed_text(program: Option<&AgentProgram>, mut prompt: String) -> String {
    if program.is_some_and(|program| program.message_box.is_some()) {
        prompt.push('\n');
    }
    prompt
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
