//! The host's terminals and their spaces, as `terminals` snapshots report them.

use std::path::{Component, Path, PathBuf};

use combine_protocol::{
    AgentInfo, AgentKind as WireKind, AgentState as WireState, BackendInfo, RequestId, SpaceInfo,
    SpaceKind, TermId, TerminalInfo, TerminalState, Terminals,
};

use super::spaces::Spaces;
use crate::model::{
    AgentKind, AgentState, AgentStatus, RootKind, Space, SpaceId, TermEvent, TermInfo, TermState,
};
use crate::ports::GitProbe;

/// What changed in the list since [`take_change`](TerminalList::take_change) last said so.
/// The variants are ordered by how much a client must be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ListChange {
    /// Nothing.
    None,
    /// Only `agent` or `title` of listed terminals changed.
    StatusOnly,
    /// Anything else: terminals came, went or exited, or another field changed.
    Terminals,
}

/// What the backend last told the daemon about its terminals, and whether that
/// changed since [`take_change`](Self::take_change) last said so.
pub struct TerminalList {
    spaces: Spaces,
    terminals: Vec<TermInfo>,
    backend: BackendInfo,
    changed: ListChange,
    agent_state: bool,
}

impl TerminalList {
    /// An empty list of `backend`'s terminals. Every snapshot names `backend`.
    pub fn new(probe: Box<dyn GitProbe>, backend: BackendInfo) -> TerminalList {
        TerminalList {
            spaces: Spaces::new(probe),
            terminals: Vec::new(),
            backend,
            changed: ListChange::None,
            agent_state: true,
        }
    }

    /// With `false`, every listed terminal's `agent` is `None`, whatever the backend says.
    pub fn set_agent_state(&mut self, enabled: bool) {
        self.agent_state = enabled;
        if !enabled {
            for known in &mut self.terminals {
                known.agent = None;
            }
        }
    }

    /// What the list keeps of `info`: the program's text cut to its caps, no agent for an
    /// exited terminal or a backend without agent status.
    fn stored(&self, info: &TermInfo) -> TermInfo {
        let mut stored = info.clone();
        stored.normalize();
        if !self.agent_state {
            stored.agent = None;
        }
        stored
    }

    fn mark(&mut self, change: ListChange) {
        self.changed = self.changed.max(change);
    }

    /// Replaces the table with the backend's list, in its order. The first of any duplicate IDs wins.
    pub fn apply_list(&mut self, list: &[TermInfo]) {
        self.spaces.apply_list(list);
        self.terminals.clear();
        for info in list {
            if !self.terminals.iter().any(|known| known.id == info.id) {
                let stored = self.stored(info);
                self.terminals.push(stored);
            }
        }
        self.mark(ListChange::Terminals);
    }

    /// `Created` and `Changed` replace a known terminal in place and append an unknown one,
    /// `Exited` keeps it with its exit code and no agent status and `Lost` removes it, whether
    /// it ran or had exited (the backend removed it, so a pinned tab reads as gone).
    /// `Restarted` changes nothing. A `Changed` that touches only `agent` or `title` of a
    /// known terminal is [`ListChange::StatusOnly`]; everything else is
    /// [`ListChange::Terminals`].
    pub fn apply_event(&mut self, event: &TermEvent) {
        self.spaces.apply_event(event);
        let change = match event {
            TermEvent::Created(info) => {
                self.replace_or_push(info);
                ListChange::Terminals
            }
            TermEvent::Changed(info) => {
                let stored = self.stored(info);
                match self.terminals.iter_mut().find(|known| known.id == info.id) {
                    Some(known) => {
                        let change = if status_only(known, &stored) {
                            ListChange::StatusOnly
                        } else {
                            ListChange::Terminals
                        };
                        *known = stored;
                        change
                    }
                    None => {
                        self.terminals.push(stored);
                        ListChange::Terminals
                    }
                }
            }
            TermEvent::Exited { id, exit_code } => {
                if let Some(info) = self.terminals.iter_mut().find(|known| known.id == *id) {
                    info.state = TermState::Exited {
                        exit_code: *exit_code,
                    };
                    info.agent = None;
                }
                ListChange::Terminals
            }
            TermEvent::Lost { id } => {
                self.terminals.retain(|known| known.id != *id);
                ListChange::Terminals
            }
            TermEvent::Restarted { .. } => return,
        };
        self.mark(change);
    }

    fn replace_or_push(&mut self, info: &TermInfo) {
        let stored = self.stored(info);
        match self.terminals.iter_mut().find(|known| known.id == info.id) {
            Some(known) => *known = stored,
            None => self.terminals.push(stored),
        }
    }

    /// What changed since the last call.
    pub fn take_change(&mut self) -> ListChange {
        std::mem::replace(&mut self.changed, ListChange::None)
    }

    /// Whether anything changed since the last call.
    pub fn take_changed(&mut self) -> bool {
        self.take_change() != ListChange::None
    }

    /// Whether any listed terminal is in `space`.
    pub fn space_listed(&self, space: &SpaceId) -> bool {
        self.spaces.contains(space)
    }

    /// The IDs of the listed spaces, sorted.
    pub fn space_ids(&self) -> Vec<SpaceId> {
        self.spaces
            .spaces()
            .into_iter()
            .map(|space| space.id)
            .collect()
    }

    /// The space a listed terminal was placed in.
    pub fn space_of_terminal(&self, terminal: &TermId) -> Option<SpaceId> {
        self.spaces.space_of(terminal).cloned()
    }

    /// The nearest listed space that is `cwd` or an ancestor of it, compared by path components.
    /// `None` for a relative `cwd`, one with a `..` component, or one under no listed space.
    pub fn space_for_cwd(&self, cwd: &str) -> Option<SpaceId> {
        let path: PathBuf = Path::new(cwd).components().collect();
        if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
            return None;
        }
        self.space_ids()
            .into_iter()
            .filter(|space| {
                let root = Path::new(&space.0);
                root.is_absolute() && path.starts_with(root)
            })
            .max_by_key(|space| Path::new(&space.0).components().count())
    }

    /// A full snapshot: terminals in the backend's list order, and the spaces that hold them
    /// sorted by ID.
    pub fn snapshot(&self, request: Option<RequestId>) -> Terminals {
        Terminals {
            request,
            terminals: self.terminals.iter().map(terminal_info).collect(),
            spaces: self.spaces.spaces().into_iter().map(space_info).collect(),
            backend: self.backend.clone(),
        }
    }
}

fn terminal_info(info: &TermInfo) -> TerminalInfo {
    let (state, exit_code) = match info.state {
        TermState::Running => (TerminalState::Running, None),
        TermState::Exited { exit_code } => (TerminalState::Exited, exit_code),
    };
    TerminalInfo {
        id: info.id.clone(),
        cwd: info.cwd.clone(),
        argv: info.argv.clone(),
        state,
        exit_code,
        labels: info.labels.clone(),
        cols: info.cols,
        rows: info.rows,
        title: info.title.clone(),
        agent: info.agent.as_ref().map(agent_info),
    }
}

fn agent_info(status: &AgentStatus) -> AgentInfo {
    AgentInfo {
        state: match status.state {
            AgentState::Idle => WireState::Idle,
            AgentState::Working => WireState::Working,
            AgentState::Done => WireState::Done,
            AgentState::Blocked => WireState::Blocked,
            AgentState::Error => WireState::Error,
            AgentState::Unknown => WireState::Unknown,
        },
        word: status.word.clone(),
        kind: status.kind.map(|kind| match kind {
            AgentKind::Permission => WireKind::Permission,
            AgentKind::Question => WireKind::Question,
            AgentKind::Auth => WireKind::Auth,
        }),
        progress: status.progress,
        msg: status.msg.clone(),
        title: status.title.clone(),
        app: status.app.clone(),
        turn: status.turn,
        changed_ms: status.changed_ms,
    }
}

/// Whether `old` and `new` differ in nothing but `title` and `agent`. Each field is named, so a
/// field added to `TermInfo` fails to compile here until it is placed.
fn status_only(old: &TermInfo, new: &TermInfo) -> bool {
    let TermInfo {
        id,
        cwd,
        argv,
        state,
        labels,
        cols,
        rows,
        title: _,
        agent: _,
    } = old;
    *id == new.id
        && *cwd == new.cwd
        && *argv == new.argv
        && *state == new.state
        && *labels == new.labels
        && *cols == new.cols
        && *rows == new.rows
}

fn space_info(space: Space) -> SpaceInfo {
    SpaceInfo {
        id: space.id.0,
        kind: match space.kind {
            RootKind::Repository => SpaceKind::Repository,
            RootKind::Worktree => SpaceKind::Worktree,
            RootKind::Folder => SpaceKind::Folder,
        },
        terminals: space.terminals,
    }
}
