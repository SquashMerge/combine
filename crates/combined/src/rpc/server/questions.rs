//! The questions that wait for the user, of every space, as each client that watches terminals is
//! sent them.

use combine_protocol::{self as wire, DaemonMessage, WireMessage as _};

use super::tracker::{presence, wire_owner};
use super::{ConnState, Server};
use crate::core::{open_questions, question_title, started_item, QUESTIONS_MAX};
use crate::model::PanelPresence;

/// The questions as the last pass found them.
#[derive(Default)]
pub(super) struct KeptQuestions {
    total: u64,
    listed: Vec<wire::Question>,
    /// Raised at each change. `0` while there never was a question, and then nothing is sent.
    revision: u64,
}

impl KeptQuestions {
    /// Whether the connection is owed the list.
    pub(super) fn owed(&self, state: &ConnState) -> bool {
        state.watching && state.questions_sent != self.revision
    }

    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    /// As many of them as one frame carries.
    pub(super) fn message(&self) -> DaemonMessage {
        fitted(self.total, self.listed.clone())
    }
}

fn fitted(total: u64, mut questions: Vec<wire::Question>) -> DaemonMessage {
    loop {
        let message = DaemonMessage::Questions(wire::Questions { total, questions });
        if message.encode().is_ok() {
            return message;
        }
        let DaemonMessage::Questions(list) = message else {
            unreachable!("built above");
        };
        questions = list.questions;
        questions.truncate(questions.len() / 2);
    }
}

impl Server {
    /// Lists the questions anew, once in each settle pass. A thread of a hidden panel or of a
    /// space the terminal list lacks is left out: nobody could answer it. So is the thread of a
    /// Tracker item's Start, which is no panel's.
    pub(super) fn pump_questions(&mut self) {
        let instance = self.backend_instance();
        let mut waiting: Vec<_> = self
            .threads
            .all()
            .filter(|(key, thread)| {
                thread.hidden_ms.is_none()
                    && started_item(&key.1).is_none()
                    && self.terminals.space_listed(&key.0)
                    && self.panels.presence(&key.0, &key.1) != PanelPresence::Gone
            })
            .flat_map(|(key, thread)| open_questions(thread).map(move |asked| (asked, key, thread)))
            .collect();
        waiting.sort_by_key(|(asked, ..)| (asked.asked_ms, asked.request));
        let total = waiting.len() as u64;
        let listed: Vec<wire::Question> = waiting
            .into_iter()
            .take(QUESTIONS_MAX)
            .map(|(asked, (space, panel), thread)| {
                // The title as the panel has it now, else as it had when the agent asked.
                let title = match self.panels.get(space, panel) {
                    Ok((view, _)) => view.file.title,
                    Err(_) => thread.title.clone(),
                };
                wire::Question {
                    space: space.0.clone(),
                    panel: panel.clone(),
                    request: asked.request,
                    title: title.as_deref().and_then(question_title),
                    text: asked.text,
                    asked_ms: asked.asked_ms,
                    agent: thread.agent.as_ref().map(|agent| {
                        let there = presence(&self.terminals, &instance, space, agent);
                        wire_owner(agent, there)
                    }),
                    closed: self.panels.is_closed(space, panel),
                }
            })
            .collect();
        let kept = &mut self.questions;
        if (kept.total, &kept.listed) != (total, &listed) {
            kept.total = total;
            kept.listed = listed;
            kept.revision += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{QUESTION_TEXT_BYTES, QUESTION_TITLE_BYTES};
    use combine_protocol::{TermId, MAX_FRAME_LEN};

    /// Paths that take twice their length on the wire: what doesn't fit is left out, and counted.
    #[test]
    fn the_longest_questions_still_fit_a_frame() {
        let question = |request| wire::Question {
            space: "\"".repeat(8_192),
            panel: "\"".repeat(255),
            request,
            title: Some("\"".repeat(QUESTION_TITLE_BYTES)),
            text: "\"".repeat(QUESTION_TEXT_BYTES),
            asked_ms: u64::MAX,
            agent: Some(wire::ItemOwner {
                terminal: TermId("t".repeat(128)),
                app: "a".repeat(128),
                presence: wire::OwnerPresence::OtherProgram,
            }),
            closed: false,
        };
        let all = (0..QUESTIONS_MAX as u64).map(question).collect();

        let message = fitted(101, all);

        let size = message.encode().expect("fits").len();
        assert!(size <= MAX_FRAME_LEN as usize);
        let DaemonMessage::Questions(list) = message else {
            panic!("{message:?}");
        };
        assert_eq!(list.total, 101);
        assert_eq!(list.questions.len(), QUESTIONS_MAX / 2);
        assert_eq!(list.questions[0].request, 0);
    }
}
