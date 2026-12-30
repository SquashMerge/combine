//! A terminal as a backend describes it.

use std::collections::BTreeMap;

use combine_protocol::TermId;

use super::agent::{cut_json, AgentStatus, TERMINAL_TITLE_MAX_BYTES};

/// Whether a terminal's program is still running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermState {
    Running,
    Exited { exit_code: Option<i32> },
}

/// One terminal on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermInfo {
    pub id: TermId,
    /// The current directory, as the backend reports it.
    pub cwd: String,
    pub argv: Vec<String>,
    pub state: TermState,
    pub labels: BTreeMap<String, String>,
    pub cols: u16,
    pub rows: u16,
    /// The program's terminal title, or `None`.
    pub title: Option<String>,
    /// The program's own status; `None` when it never reported, has exited, or the backend
    /// lacks `agent_state`.
    pub agent: Option<AgentStatus>,
    /// The folder the program running in the terminal now works in, as the OS resolves it;
    /// `None` when the backend doesn't say, the terminal has exited, or the path is relative,
    /// empty or longer than [`FOREGROUND_CWD_MAX_BYTES`].
    pub foreground_cwd: Option<String>,
    /// The group a terminal manager running on top of the backend put the terminal in, as the
    /// backend's adapter read it; `None` when nothing groups it.
    pub group: Option<TermGroup>,
}

/// How a terminal manager groups a terminal: a stable key shared by every terminal of the
/// group, and the names the manager gives the group and the terminal in it. The names are
/// untrusted text, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermGroup {
    /// Not blank, compared byte for byte.
    pub key: String,
    pub space_name: Option<String>,
    pub tab_name: Option<String>,
}

/// The longest group key a terminal can carry; a longer one counts as none.
pub const GROUP_KEY_MAX_BYTES: usize = 1024;

impl TermGroup {
    /// Whether `key` can name a group: at most [`GROUP_KEY_MAX_BYTES`] and not blank (only
    /// whitespace and control characters). Keys are untrusted text: one that fails is never
    /// grouped by, and never written onto a new terminal.
    pub fn usable_key(key: &str) -> bool {
        key.len() <= GROUP_KEY_MAX_BYTES
            && key.chars().any(|c| !c.is_whitespace() && !c.is_control())
    }
}

/// The longest foreground folder a terminal keeps; a longer one counts as none.
pub const FOREGROUND_CWD_MAX_BYTES: usize = 4096;

impl TermInfo {
    /// Cuts the program's text to its caps, and drops agent status and the foreground folder
    /// from an exited terminal.
    pub fn normalize(&mut self) {
        if matches!(self.state, TermState::Exited { .. }) {
            self.agent = None;
            self.foreground_cwd = None;
        }
        if self
            .foreground_cwd
            .as_deref()
            .is_some_and(|cwd| !cwd.starts_with('/') || cwd.len() > FOREGROUND_CWD_MAX_BYTES)
        {
            self.foreground_cwd = None;
        }
        if let Some(title) = self.title.take() {
            let cut = cut_json(&title, TERMINAL_TITLE_MAX_BYTES);
            self.title = (!cut.is_empty()).then_some(cut);
        }
        if let Some(agent) = &mut self.agent {
            agent.normalize();
        }
    }
}

/// What to start. The spec's "cmd" is `argv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnSpec {
    pub argv: Vec<String>,
    pub cwd: String,
    pub env: BTreeMap<String, String>,
    pub labels: BTreeMap<String, String>,
    pub cols: u16,
    pub rows: u16,
    /// The group to start the terminal in, a terminal manager's, so the manager shows the new
    /// terminal with the group's others; its `space_name` is the name the others give the space,
    /// and its `tab_name` isn't read. `None` starts it in no group.
    /// The backend's adapter writes it the way its manager reads groups; a key
    /// [`TermGroup::usable_key`] refuses is never written.
    pub group: Option<TermGroup>,
}

/// A change after `watch()` was called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermEvent {
    Created(TermInfo),
    Changed(TermInfo),
    Exited {
        id: TermId,
        exit_code: Option<i32>,
    },
    Lost {
        id: TermId,
    },
    Restarted {
        id: TermId,
    },
    /// The backend's own program came back as another release.
    OtherRelease,
}
