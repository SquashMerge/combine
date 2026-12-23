//! Sessions and the terminals they run in: which session's subscription is linked to which
//! terminal, the rows of the sessions linked to none, and whose an event is. A link says who an
//! event is from and lets a user see and stop a subscription. It never decides where a batch goes.

use std::collections::{BTreeMap, BTreeSet};

use combine_protocol::{SessionInfo, TermId};
use serde::Deserialize;

use super::{event_from, EventDelivery, SubKey};
use crate::core::agent_programs::agent_program;
use crate::core::terminal_list::TerminalList;
use crate::model::{
    cut_json, plain_name, AgentSession, BusEvent, SpaceId, TermState, TERMINAL_TITLE_MAX_BYTES,
};

/// The most characters of a session's title a terminal's title shows in full.
const TITLE_SHOWN_MAX_CHARS: usize = 40;
/// The characters a longer title is cut to, before the mark of the cut.
const TITLE_CUT_CHARS: usize = 37;

/// The terminal titles that show a session titled `title`: OpenCode's `OC | <title>`, a long
/// title cut and marked, cleaned as a terminal's own title is.
fn shown_titles(title: &str) -> Vec<String> {
    let shown = |text: String| cut_json(&format!("OC | {text}"), TERMINAL_TITLE_MAX_BYTES);
    if title.chars().count() <= TITLE_SHOWN_MAX_CHARS {
        return vec![shown(title.to_owned())];
    }
    let cut: String = title.chars().take(TITLE_CUT_CHARS).collect();
    vec![shown(format!("{cut}…")), shown(format!("{cut}..."))]
}

/// Who an event may be from.
#[derive(Debug, Default)]
pub(super) struct Parties {
    pub keys: Vec<SubKey>,
    /// The event may be from any one of `keys`, so it may also be from another agent.
    pub unsure: bool,
}

impl Parties {
    fn one(key: SubKey) -> Parties {
        Parties {
            keys: vec![key],
            unsure: false,
        }
    }
}

/// What [`parties`] needs of the subscriptions, as of one moment.
#[derive(Default)]
pub(super) struct Roster {
    /// The sessions linked to a terminal, by the terminal's ID.
    linked: BTreeMap<String, AgentSession>,
    /// The sessions linked to none, each with the space it subscribed in.
    unlinked: Vec<(SpaceId, AgentSession)>,
    /// The terminals with a subscription of their own.
    own: BTreeSet<String>,
}

#[derive(Deserialize)]
struct StatusPayload {
    status: Option<StatusApp>,
}

#[derive(Deserialize)]
struct StatusApp {
    app: Option<String>,
}

/// Who `event` is from, which is what self-exclusion and the pair cool-down go by. The first
/// that applies: the session stamped on the call that emitted it; the session linked to its
/// terminal; for the daemon's news of a terminal no subscription is known to run in, every
/// unlinked session in `space`, the event's, of that terminal's program, any of which may run
/// there; the terminal.
pub(super) fn parties(
    event: &BusEvent,
    space: &SpaceId,
    roster: &Roster,
    terminals: &TerminalList,
) -> Parties {
    if let Some(session) = &event.emitter {
        return Parties::one(SubKey::Session(session.clone()));
    }
    let Some(from) = event_from(event) else {
        return Parties::default();
    };
    if let Some(session) = roster.linked.get(&from) {
        return Parties::one(SubKey::Session(session.clone()));
    }
    let daemon_news = event.topic.starts_with("agent.") || event.topic.starts_with("terminal.");
    if daemon_news && !roster.own.contains(&from) && !roster.unlinked.is_empty() {
        let terminal = TermId(from.clone());
        // The status an `agent.status` carries, else the program the daemon last saw there,
        // which a closed terminal no longer reports, else the terminal's of this moment.
        let app = serde_json::from_str::<StatusPayload>(&event.payload)
            .ok()
            .and_then(|payload| payload.status?.app)
            .or_else(|| event.program.clone())
            .or_else(|| terminals.terminal_agent(&terminal)?.app.clone());
        let keys: Vec<SubKey> = roster
            .unlinked
            .iter()
            .filter(|(of, session)| of == space && app.as_deref() == Some(session.app()))
            .map(|(_, session)| SubKey::Session(session.clone()))
            .collect();
        if !keys.is_empty() {
            return Parties { keys, unsure: true };
        }
    }
    Parties::one(SubKey::Terminal(from))
}

impl EventDelivery {
    pub(super) fn roster(&self) -> Roster {
        let mut roster = Roster::default();
        for (key, sub) in &self.subs {
            match (key, &sub.terminal) {
                (SubKey::Terminal(terminal), _) => {
                    roster.own.insert(terminal.clone());
                }
                (SubKey::Session(session), Some(terminal)) => {
                    roster.linked.insert(terminal.0.clone(), session.clone());
                }
                (SubKey::Session(session), None) => {
                    roster.unlinked.push((sub.space.clone(), session.clone()));
                }
            }
        }
        roster
    }

    /// Links each session to the one running terminal of its program, in the space it
    /// subscribed in, whose title shows the session's. No such terminal, several, one with a
    /// subscription of its own, or one that another session's title shows too, leaves the
    /// session unlinked.
    pub(super) fn relink(&mut self, terminals: &TerminalList) {
        let mut links: Vec<(SubKey, Option<TermId>)> = Vec::new();
        let mut claims: BTreeMap<String, usize> = BTreeMap::new();
        for (key, sub) in &self.subs {
            let SubKey::Session(session) = key else {
                continue;
            };
            let titles = sub.title.as_deref().map(shown_titles).unwrap_or_default();
            let mut matches = terminals.titled(session.app()).filter(|(id, title)| {
                terminals.space_of_terminal(id).as_ref() == Some(&sub.space)
                    && !self.subs.contains_key(&SubKey::Terminal(id.0.clone()))
                    && titles.iter().any(|shown| shown == title)
            });
            let first = matches.next().map(|(id, _)| id.clone());
            let second = matches.next().map(|(id, _)| id.clone());
            for id in first.iter().chain(&second).chain(matches.map(|(id, _)| id)) {
                *claims.entry(id.0.clone()).or_default() += 1;
            }
            links.push((key.clone(), first.filter(|_| second.is_none())));
        }
        for (key, link) in links {
            if let Some(sub) = self.subs.get_mut(&key) {
                sub.terminal = link.filter(|id| claims.get(&id.0) == Some(&1));
            }
        }
    }

    /// The rows of the sessions linked to no terminal, each with the space it subscribed in, in
    /// the order the rows were first made.
    pub fn session_rows(&self) -> Vec<(SpaceId, SessionInfo)> {
        let mut unlinked: Vec<_> = self
            .subs
            .iter()
            .filter_map(|(key, sub)| match key {
                SubKey::Session(session) if sub.terminal.is_none() => Some((sub, session)),
                _ => None,
            })
            .collect();
        unlinked.sort_by_key(|(sub, _)| sub.row);
        unlinked
            .into_iter()
            .map(|(sub, session)| {
                let title = sub.title.as_deref().map(plain_name);
                let info = SessionInfo {
                    id: row_id(sub.row),
                    agent: agent_program(Some(session.app()))
                        .map_or_else(String::new, |program| program.name.to_owned()),
                    title: title.filter(|title| !title.is_empty()),
                };
                (sub.space.clone(), info)
            })
            .collect()
    }

    /// Ends the session's subscription, whichever channel made it. Whether it had one.
    pub fn end_session(&mut self, session: &AgentSession) -> bool {
        self.end_sub(&SubKey::Session(session.clone()))
    }

    /// Ends what a user stops on a terminal: its own subscription, or the session linked to it.
    pub fn stop_terminal(&mut self, terminal: &TermId) -> bool {
        let linked = self
            .subs
            .iter()
            .find(|(_, sub)| sub.terminal.as_ref() == Some(terminal))
            .map(|(key, _)| key.clone());
        linked.is_some_and(|key| self.end_sub(&key))
    }

    /// Ends the session subscription of the row `id`, if it was made in `space`.
    pub fn stop_session(&mut self, id: &str, space: &SpaceId) -> bool {
        let found = self
            .subs
            .iter()
            .find(|(key, sub)| {
                matches!(key, SubKey::Session(_)) && sub.space == *space && row_id(sub.row) == id
            })
            .map(|(key, _)| key.clone());
        found.is_some_and(|key| self.end_sub(&key))
    }

    /// Whether some session subscription was made by the channel.
    pub fn has_session_from(&self, conn: crate::core::effects::ConnectionId) -> bool {
        self.subs
            .iter()
            .any(|(key, sub)| sub.conn == conn && matches!(key, SubKey::Session(_)))
    }
}

/// The daemon's own name for a session row: never the harness's session ID.
fn row_id(row: u64) -> String {
    format!("s{row}")
}

impl super::Sub {
    /// Whether the subscription is of a session whose terminal closed, or whose space left the
    /// list. A title that changed only unlinks, in [`EventDelivery::relink`].
    pub(super) fn session_is_over(&self, session: &AgentSession, terminals: &TerminalList) -> bool {
        !terminals.space_listed(&self.space)
            || self.terminal.as_ref().is_some_and(|terminal| {
                matches!(
                    terminals.terminal_state(terminal),
                    None | Some(TermState::Exited { .. })
                ) || !terminals
                    .terminal_agent(terminal)
                    .is_some_and(|status| status.app.as_deref() == Some(session.app()))
            })
    }
}
