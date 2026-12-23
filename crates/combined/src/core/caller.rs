//! Which space an MCP caller belongs to.

use combine_protocol::{McpCaller, TermId};

use super::terminal_list::TerminalList;
use crate::model::SpaceId;
use crate::ports::CallerIdentity;

/// What put the caller in its space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallerMatch {
    Terminal,
    Cwd,
}

/// The space an MCP caller resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCaller {
    pub space: SpaceId,
    /// The caller's terminal slot: always `None`, since terminals have no slot (SPEC rev 34).
    pub slot: Option<String>,
    pub by: CallerMatch,
    /// The TermId the CallerIdentity port accepted for a terminal match; None for a cwd match.
    pub terminal: Option<TermId>,
    /// The nearest listed space holding the caller's working directory, whatever matched it.
    pub folder: Option<SpaceId>,
    /// The message socket Claude Code named in the caller's environment.
    pub agent_socket: Option<String>,
    /// The OpenCode server the shim saw running the caller.
    pub agent_program: Option<String>,
}

/// The caller's terminal when the backend's identity accepts it and the terminal is listed in a
/// space with an absolute root, else the nearest listed space holding the caller's working directory, else `None`. Empty
/// strings count as absent.
pub fn resolve_caller(
    caller: &McpCaller,
    identity: Option<&dyn CallerIdentity>,
    terminals: &TerminalList,
) -> Option<ResolvedCaller> {
    let folder = caller
        .cwd
        .as_deref()
        .filter(|cwd| !cwd.is_empty())
        .and_then(|cwd| terminals.space_for_cwd(cwd));
    let (space, by, terminal) = match terminal_space(caller, identity, terminals) {
        Some((space, term)) => (space, CallerMatch::Terminal, Some(term)),
        None => (folder.clone()?, CallerMatch::Cwd, None),
    };
    let present = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
    Some(ResolvedCaller {
        space,
        slot: None,
        by,
        terminal,
        folder,
        agent_socket: present(&caller.agent_socket),
        agent_program: present(&caller.agent_program),
    })
}

fn terminal_space(
    caller: &McpCaller,
    identity: Option<&dyn CallerIdentity>,
    terminals: &TerminalList,
) -> Option<(SpaceId, TermId)> {
    let id = caller.terminal_id.as_deref().filter(|id| !id.is_empty())?;
    let socket = caller
        .terminal_socket
        .as_deref()
        .filter(|socket| !socket.is_empty())?;
    let term = identity?.terminal(id, socket)?;
    // A terminal whose cwd isn't absolute (an empty one included) is in a space that holds no
    // panels, so it counts as no terminal.
    terminals
        .space_of_terminal(&term)
        .filter(|space| space.0.starts_with('/'))
        .map(|space| (space, term))
}
