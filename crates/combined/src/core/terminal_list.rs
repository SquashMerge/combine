//! The host's terminals and their spaces, as `terminals` snapshots report them.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use combine_protocol::{
    AgentInfo, AgentKind as WireKind, AgentState as WireState, BackendInfo, RequestId, SessionInfo,
    SpaceInfo, SpaceKind, SubscriptionDelivery, TermId, TerminalInfo, TerminalState, Terminals,
};

use super::event_bus::{BuiltIn, BuiltInNote, StatusChange};
use super::names::{seen_name, terminal_name};
use super::spaces::Spaces;
use crate::model::{
    AgentKind, AgentState, AgentStatus, RootKind, Space, SpaceId, TermEvent, TermGroup, TermInfo,
    TermState,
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
    /// Anything else: terminals came, went or exited, another field changed, or a terminal
    /// moved to another space.
    Terminals,
}

/// A listed terminal that was placed in `space` and now is in another: a terminal of a group
/// whose folder changed, by its own move or by its group's vote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Departure {
    pub space: SpaceId,
    pub terminal: TermId,
}

/// What the backend last told the daemon about its terminals, and whether that
/// changed since [`take_change`](Self::take_change) last said so.
pub struct TerminalList {
    spaces: Spaces,
    terminals: Vec<TermInfo>,
    backend: BackendInfo,
    changed: ListChange,
    agent_state: bool,
    notes: Vec<BuiltInNote>,
    departures: Vec<Departure>,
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
            notes: Vec::new(),
            departures: Vec::new(),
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

    /// The version the backend says its program has now.
    pub fn set_backend_version(&mut self, version: Option<String>) {
        if self.backend.version != version {
            self.backend.version = version;
            self.mark(ListChange::Terminals);
        }
    }

    fn mark(&mut self, change: ListChange) {
        self.changed = self.changed.max(change);
    }

    /// Replaces the table with the backend's list, in its order. The first of any duplicate IDs wins.
    /// It notes nothing: what the list held at start is not an event.
    pub fn apply_list(&mut self, list: &[TermInfo]) {
        self.terminals.clear();
        for info in list {
            if !self.terminals.iter().any(|known| known.id == info.id) {
                let stored = self.stored(info);
                self.terminals.push(stored);
            }
        }
        self.place();
        self.mark(ListChange::Terminals);
    }

    /// Places the list again and notes each terminal still listed that moved to another space.
    fn place(&mut self) {
        let before: BTreeMap<&str, SpaceId> = self
            .terminals
            .iter()
            .filter_map(|info| Some((info.id.0.as_str(), self.spaces.space_of(&info.id)?.clone())))
            .collect();
        let mut departures = Vec::new();
        self.spaces.apply_list(&self.terminals);
        for info in &self.terminals {
            let (Some(was), Some(now)) = (
                before.get(info.id.0.as_str()),
                self.spaces.space_of(&info.id),
            ) else {
                continue;
            };
            if was != now {
                departures.push(Departure {
                    space: was.clone(),
                    terminal: info.id.clone(),
                });
            }
        }
        self.departures.extend(departures);
    }

    /// The terminals that left a space for another since the last call, in list order.
    pub fn take_departures(&mut self) -> Vec<Departure> {
        std::mem::take(&mut self.departures)
    }

    /// `Created` and `Changed` replace a known terminal in place and append an unknown one,
    /// `Exited` keeps it with its exit code and no agent status and `Lost` removes it, whether
    /// it ran or had exited (the backend removed it, so a pinned tab reads as gone).
    /// `Restarted` and `OtherRelease` change nothing. A `Changed` that touches only `agent` or `title` of a
    /// known terminal is [`ListChange::StatusOnly`], and one that touches only its foreground
    /// folder is [`ListChange::None`]; everything else is [`ListChange::Terminals`]. Spaces are
    /// worked out again after each event, and an event that changes them, moving a terminal or
    /// renaming a space, is [`ListChange::Terminals`] whatever it touched.
    ///
    /// Each event also notes what it means for the space the terminal was placed in (see
    /// [`take_notes`](Self::take_notes)).
    pub fn apply_event(&mut self, event: &TermEvent) {
        let Some(id) = event_terminal(event) else {
            return;
        };
        let before_space = self.spaces.space_of(id).cloned();
        let before = self
            .terminals
            .iter()
            .find(|known| known.id == *id)
            .map(|known| (known.state.clone(), known.agent.clone()));
        let spaces_before = self.spaces.spaces().to_vec();
        let change = match event {
            TermEvent::Created(info) => {
                self.replace_or_push(info);
                ListChange::Terminals
            }
            TermEvent::Changed(info) => {
                let stored = self.stored(info);
                match self.terminals.iter_mut().find(|known| known.id == info.id) {
                    Some(known) => {
                        let change = if foreground_only(known, &stored) {
                            ListChange::None
                        } else if status_only(known, &stored) {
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
                    info.normalize();
                }
                ListChange::Terminals
            }
            TermEvent::Lost { id } => {
                self.terminals.retain(|known| known.id != *id);
                ListChange::Terminals
            }
            TermEvent::OtherRelease => return,
            TermEvent::Restarted { id } => {
                if before.is_some() {
                    let space = self.spaces.space_of(id).cloned();
                    if let Some(space) = space {
                        self.notes.push(BuiltInNote {
                            space,
                            event: BuiltIn::TerminalRestarted {
                                terminal: id.clone(),
                            },
                        });
                    }
                }
                return;
            }
        };
        self.place();
        let change = if self.spaces.spaces() == spaces_before {
            change
        } else {
            change.max(ListChange::Terminals)
        };
        let space = self.spaces.space_of(id).cloned().or(before_space);
        if let Some(space) = space {
            let lost = matches!(event, TermEvent::Lost { .. });
            self.note_changes(&space, id, before, lost);
        }
        self.mark(change);
    }

    /// Notes what the event changed about terminal `id`, in the order created, status, turn,
    /// finished, lost.
    fn note_changes(
        &mut self,
        space: &SpaceId,
        id: &TermId,
        before: Option<(TermState, Option<AgentStatus>)>,
        lost: bool,
    ) {
        let after = self.terminals.iter().find(|known| known.id == *id);
        let mut events = Vec::new();
        if before.is_none() {
            if let Some(info) = after {
                events.push(BuiltIn::TerminalCreated {
                    terminal: id.clone(),
                    argv: info.argv.clone(),
                    cwd: info.cwd.clone(),
                });
            }
        }
        let old_agent = before.as_ref().and_then(|(_, agent)| agent.clone());
        let new_agent = after.and_then(|info| info.agent.clone());
        let was_running = matches!(&before, Some((TermState::Running, _)));
        let exited = match after.map(|info| &info.state) {
            Some(TermState::Exited { exit_code }) if was_running => Some(*exit_code),
            _ => None,
        };
        if old_agent != new_agent {
            events.push(BuiltIn::AgentStatusChanged(Box::new(StatusChange {
                terminal: id.clone(),
                previous: old_agent.clone(),
                status: new_agent.clone(),
                ending: lost || exited.is_some(),
            })));
        }
        if let (Some(old), Some(new)) = (&old_agent, &new_agent) {
            if new.turn > old.turn {
                events.push(BuiltIn::AgentTurn {
                    terminal: id.clone(),
                    turn: new.turn,
                    state: new.state,
                });
            }
        }
        if let Some(exit_code) = exited {
            events.push(BuiltIn::TerminalFinished {
                terminal: id.clone(),
                exit_code,
            });
        }
        if before.is_some() && after.is_none() {
            events.push(BuiltIn::TerminalLost {
                terminal: id.clone(),
            });
        }
        self.notes
            .extend(events.into_iter().map(|event| BuiltInNote {
                space: space.clone(),
                event,
            }));
    }

    /// The built-in notes the events since the last call produced, in order. Each names the
    /// space its terminal was placed in; a terminal with no space gives none.
    pub fn take_notes(&mut self) -> Vec<BuiltInNote> {
        std::mem::take(&mut self.notes)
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

    /// The group a terminal started in `space` joins, if the space's terminals are in one
    /// (`Spaces::spawn_group`).
    pub fn space_group(&self, space: &SpaceId) -> Option<TermGroup> {
        self.spaces.spawn_group(space).cloned()
    }

    /// The IDs of the listed spaces, sorted.
    pub fn space_ids(&self) -> Vec<SpaceId> {
        self.spaces
            .spaces()
            .iter()
            .map(|space| space.id.clone())
            .collect()
    }

    /// The space a listed terminal was placed in.
    pub fn space_of_terminal(&self, terminal: &TermId) -> Option<SpaceId> {
        self.spaces.space_of(terminal).cloned()
    }

    /// The terminals' names as an event's line has them: as the rail shows them, with the ID after
    /// one that reads like another terminal's of the space, and the ID alone for one that draws
    /// nothing. No two of a space read the same.
    pub fn event_names(&self) -> Vec<(TermId, String)> {
        struct Shown<'a> {
            info: &'a TermInfo,
            space: Option<&'a SpaceId>,
            label: String,
            plain: bool,
        }
        let mut names: Vec<Shown<'_>> = self
            .terminals
            .iter()
            .map(|info| {
                let name = terminal_name(info);
                let plain = !seen_name(&name).is_empty();
                Shown {
                    info,
                    space: self.spaces.space_of(&info.id),
                    label: if plain { name } else { info.id.0.clone() },
                    plain,
                }
            })
            .collect();
        // An ID put after a name can make it read like a third one, so this looks again until
        // nothing changes. Each round marks at least one more name, and a name with its own ID
        // can't read like another with its own.
        loop {
            let mut taken: BTreeMap<(Option<&SpaceId>, String), usize> = BTreeMap::new();
            for name in &names {
                *taken
                    .entry((name.space, seen_name(&name.label)))
                    .or_default() += 1;
            }
            let mut changed = false;
            for name in names.iter_mut().filter(|name| name.plain) {
                if taken.get(&(name.space, seen_name(&name.label))) > Some(&1) {
                    name.label = format!("{} \u{b7} {}", name.label, name.info.id.0);
                    name.plain = false;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        names
            .into_iter()
            .map(|name| (name.info.id.clone(), name.label))
            .collect()
    }

    /// The name of a listed terminal, as the user sees it.
    pub fn name_of(&self, terminal: &TermId) -> Option<String> {
        let known = self.terminals.iter().find(|known| known.id == *terminal);
        known.map(terminal_name)
    }

    /// The state of a listed terminal, running or exited; `None` for one the list doesn't hold.
    pub fn terminal_state(&self, terminal: &TermId) -> Option<TermState> {
        self.terminals
            .iter()
            .find(|known| known.id == *terminal)
            .map(|known| known.state.clone())
    }

    /// The agent status of a listed terminal, or `None` for one the list doesn't hold or one
    /// without a status.
    pub fn terminal_agent(&self, terminal: &TermId) -> Option<&AgentStatus> {
        self.terminals
            .iter()
            .find(|known| known.id == *terminal)
            .and_then(|known| known.agent.as_ref())
    }

    /// The running terminals whose agent reports `app`, each with its title.
    pub fn titled<'a>(&'a self, app: &'a str) -> impl Iterator<Item = (&'a TermId, &'a str)> {
        self.terminals
            .iter()
            .filter(move |info| {
                info.state == TermState::Running
                    && info.agent.as_ref().and_then(|agent| agent.app.as_deref()) == Some(app)
            })
            .filter_map(|info| Some((&info.id, info.title.as_deref()?)))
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

    /// A full snapshot with no terminal subscribed and no prompt refused: terminals in the
    /// backend's list order, and the spaces that hold them sorted by ID. It is for reading
    /// spaces and for tests; what the server sends goes through
    /// [`snapshot_subscribed`](Self::snapshot_subscribed).
    pub fn snapshot(&self, request: Option<RequestId>) -> Terminals {
        self.snapshot_subscribed(request, |_| None, |_| None, |_| Vec::new())
    }

    /// A full snapshot like [`snapshot`](Self::snapshot), each terminal carrying the delivery
    /// `subscribed` names for it, and one with an agent status the refusal `prompt_refusal` gives
    /// for the `app` it reports. Each space carries the rows `sessions` names for it.
    pub fn snapshot_subscribed(
        &self,
        request: Option<RequestId>,
        subscribed: impl Fn(&TermId) -> Option<SubscriptionDelivery>,
        prompt_refusal: impl Fn(Option<&str>) -> Option<String>,
        sessions: impl Fn(&SpaceId) -> Vec<SessionInfo>,
    ) -> Terminals {
        Terminals {
            request,
            terminals: self
                .terminals
                .iter()
                .map(|info| {
                    let refusal = info
                        .agent
                        .as_ref()
                        .and_then(|agent| prompt_refusal(agent.app.as_deref()));
                    terminal_info(info, subscribed(&info.id), refusal)
                })
                .collect(),
            spaces: self
                .spaces
                .spaces()
                .iter()
                .map(|space| space_info(space, sessions(&space.id)))
                .collect(),
            backend: self.backend.clone(),
            daemon_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        }
    }
}

/// The terminal the event is of, if it is of one.
fn event_terminal(event: &TermEvent) -> Option<&TermId> {
    match event {
        TermEvent::Created(info) | TermEvent::Changed(info) => Some(&info.id),
        TermEvent::Exited { id, .. } | TermEvent::Lost { id } | TermEvent::Restarted { id } => {
            Some(id)
        }
        TermEvent::OtherRelease => None,
    }
}

fn terminal_info(
    info: &TermInfo,
    subscribed: Option<SubscriptionDelivery>,
    prompt_refusal: Option<String>,
) -> TerminalInfo {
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
        subscribed,
        prompt_refusal,
        name: terminal_name(info),
    }
}

pub(super) fn agent_info(status: &AgentStatus) -> AgentInfo {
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

/// Whether `old` and `new` differ in nothing but `title`, `agent` and `foreground_cwd`. Each
/// field is named, so a field added to `TermInfo` fails to compile here until it is placed.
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
        foreground_cwd: _,
        group,
    } = old;
    *id == new.id
        && *cwd == new.cwd
        && *argv == new.argv
        && *state == new.state
        && *labels == new.labels
        && *cols == new.cols
        && *rows == new.rows
        && *group == new.group
}

/// Whether `old` and `new` differ in `foreground_cwd`, which no client is sent, and nothing else.
fn foreground_only(old: &TermInfo, new: &TermInfo) -> bool {
    old.foreground_cwd != new.foreground_cwd
        && status_only(old, new)
        && old.title == new.title
        && old.agent == new.agent
}

fn space_info(space: &Space, sessions: Vec<SessionInfo>) -> SpaceInfo {
    SpaceInfo {
        id: space.id.0.clone(),
        kind: match space.kind {
            RootKind::Repository => SpaceKind::Repository,
            RootKind::Worktree => SpaceKind::Worktree,
            RootKind::Folder => SpaceKind::Folder,
        },
        terminals: space.terminals.clone(),
        name: space.name.clone(),
        sessions,
    }
}
