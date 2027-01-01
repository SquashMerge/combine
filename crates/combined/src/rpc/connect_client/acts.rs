//! What a client does to the Tracker (SPEC.md, "The interface for outside clients"): its `act`
//! lines become the daemon's own calls, each for what the client saw and no other state.
//! Nothing is known of earlier conversations, so an act that is repeated after one that broke off
//! is judged by how things stand.

use combine_protocol::{
    self as wire, ActOnItem, AnswerQuestion, ClientMessage, ErrorCode, ErrorMessage, ItemAction,
    ItemStatus, OwnerPresence, PanelThread, RequestId, TermId,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::lines::{sent, Lists};
use crate::core::{check_prompt_text, REQUEST_TEXT_MAX_BYTES};

const ID_MAX: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// It isn't as the client saw it.
    Changed,
    /// The agent can't be told anything now.
    Agent,
    Text,
    /// Nothing can be done now, or too much is under way.
    Busy,
    /// A later release may know what it asks for.
    Unknown,
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Refused(Why, String),
    /// Nothing was done now, but it may have been the first time.
    Unsure,
}

fn refused<T>(why: Why, say: &str) -> Result<T, Outcome> {
    Err(Outcome::Refused(why, say.to_owned()))
}

/// What a client asks for, once it is known to be whole.
#[derive(Debug)]
pub struct Act {
    pub id: String,
    repeat: bool,
    target: Target,
}

#[derive(Debug)]
enum Target {
    Item { id: u64, seen: Seen, what: Do },
    Question { asked: Asked, answer: Words },
    Unknown,
}

/// The item as the client showed it.
#[derive(Debug, Deserialize)]
struct Seen {
    status_since: u64,
    wait: Option<u64>,
    postponed_until: Option<u64>,
}

impl Seen {
    fn is(&self, item: &wire::TrackerItem) -> bool {
        item.status_ms == self.status_since
            && item.wait == self.wait
            && item.postponed_until_ms == self.postponed_until
    }
}

#[derive(Debug, Deserialize)]
struct Asked {
    space: String,
    panel: String,
    request: u64,
    asking: u64,
}

#[derive(Debug, Deserialize)]
struct Words {
    terminal: String,
    text: String,
}

/// Which Start or answer, and which press on it.
#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Pressed {
    id: u64,
    pressed: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Do {
    Answer(Words),
    SendAgain {
        terminal: String,
        answer: Pressed,
    },
    DropAnswer {
        id: u64,
    },
    Start {
        terminal: String,
        start: Option<Pressed>,
    },
    DropStart {
        id: u64,
    },
    Done {},
    Reopen {},
    Postpone {
        until: u64,
    },
    BringBack {},
}

const KNOWN: [&str; 9] = [
    "answer",
    "send_again",
    "drop_answer",
    "start",
    "drop_start",
    "done",
    "reopen",
    "postpone",
    "bring_back",
];

#[derive(Deserialize)]
struct Line {
    id: String,
    #[serde(default)]
    repeat: bool,
    item: Option<u64>,
    seen: Option<Seen>,
    question: Option<Asked>,
    #[serde(rename = "do")]
    what: Map<String, Value>,
}

impl Act {
    /// Reads what stands under `act`. `None` for one that isn't made as the interface says.
    pub fn read(act: Value) -> Option<Act> {
        let line: Line = serde_json::from_value(act).ok()?;
        if line.id.is_empty() || line.id.len() > ID_MAX || line.what.len() != 1 {
            return None;
        }
        let name = line.what.keys().next()?;
        let of_question = line.question.is_some();
        let target = if !KNOWN.contains(&name.as_str()) || of_question && name != "answer" {
            Target::Unknown
        } else {
            let what = serde_json::from_value(Value::Object(line.what)).ok()?;
            match (line.question, line.item, what) {
                (Some(asked), None, Do::Answer(answer)) => Target::Question { asked, answer },
                (None, Some(id), what) => {
                    let seen = line.seen?;
                    Target::Item { id, seen, what }
                }
                _ => return None,
            }
        };
        Some(Act {
            id: line.id,
            repeat: line.repeat,
            target,
        })
    }

    /// The daemon's call for this, or what comes of it without one.
    pub fn call(&self, lists: &Lists, request: RequestId) -> Result<ClientMessage, Outcome> {
        match &self.target {
            Target::Unknown => refused(Why::Unknown, "This Combine doesn't know how to do that"),
            Target::Question { asked, answer } => {
                check_text(&answer.text)?;
                let question = find_question(lists, asked).ok_or_else(|| self.not_as_seen())?;
                if !is_of(question.agent.as_ref(), &answer.terminal) {
                    return Err(self.not_as_seen());
                }
                Ok(ClientMessage::AnswerQuestion(AnswerQuestion {
                    request,
                    space: asked.space.clone(),
                    panel: asked.panel.clone(),
                    question: asked.request,
                    asking: asked.asking,
                    terminal: TermId(answer.terminal.clone()),
                    text: answer.text.clone(),
                }))
            }
            Target::Item { id, seen, what } => {
                let Some(items) = lists.items() else {
                    return Err(self.busy("Combine can't list its items now"));
                };
                let item = items.iter().find(|item| item.id == *id);
                let item = item.ok_or_else(|| self.not_as_seen())?;
                let action = self.action(item, seen, what)?;
                Ok(ClientMessage::ActOnItem(ActOnItem {
                    request,
                    item: *id,
                    action,
                }))
            }
        }
    }

    fn action(
        &self,
        item: &wire::TrackerItem,
        seen: &Seen,
        what: &Do,
    ) -> Result<ItemAction, Outcome> {
        let is_done = item.status == ItemStatus::Done;
        let is_as_seen = seen.is(item);
        // What the client wants is so already.
        let is_so = match what {
            Do::Done {} => is_done,
            Do::Reopen {} => !is_done,
            Do::Postpone { until } => !is_done && item.postponed_until_ms == Some(*until),
            Do::BringBack {} => item.postponed_until_ms.is_none(),
            // Pressed since, by this client's first try or by another one.
            Do::Start { start, .. } => {
                let now = pressed(item.start.as_ref());
                self.repeat && now.is_some() && now != *start
            }
            Do::SendAgain { answer, .. } => {
                let now = pressed(item.answer.as_ref());
                self.repeat && now.is_some_and(|now| now.id == answer.id && now != *answer)
            }
            Do::Answer(_) | Do::DropAnswer { .. } | Do::DropStart { .. } => false,
        };
        if is_so {
            return Err(Outcome::Ok);
        }
        let changed = || Err(self.not_as_seen());
        if let Do::Answer(Words { text, .. }) = what {
            check_text(text)?;
            // The daemon knows an answer it has by its words, however the item stands now.
            if !is_as_seen && !self.repeat {
                return changed();
            }
        } else if !is_as_seen {
            return changed();
        }
        let postponed_until_ms = item.postponed_until_ms;
        let told = |terminal: &String| match is_of(item.owner.as_ref(), terminal) {
            true => Ok(TermId(terminal.clone())),
            false => Err(self.not_as_seen()),
        };
        Ok(match what {
            Do::Done {} => ItemAction::Done,
            Do::Reopen {} => ItemAction::Reopen,
            Do::Postpone { until } if *until > wire::MAX_TIME_MS => {
                return refused(Why::Failed, "That time is out of range");
            }
            Do::Postpone { until } => ItemAction::Postpone { until_ms: *until },
            Do::BringBack {} => ItemAction::BringBack,
            Do::Start { terminal, start } if pressed(item.start.as_ref()) == *start => {
                ItemAction::Start {
                    terminal: told(terminal)?,
                    postponed_until_ms,
                }
            }
            Do::SendAgain { terminal, answer }
                if pressed(item.answer.as_ref()).as_ref() == Some(answer) =>
            {
                ItemAction::SendAnswerAgain {
                    terminal: told(terminal)?,
                    answer: answer.id,
                    postponed_until_ms,
                }
            }
            Do::DropStart { id } if can_be_dropped(item.start.as_ref(), *id) => {
                ItemAction::DropStart
            }
            Do::DropAnswer { id } if can_be_dropped(item.answer.as_ref(), *id) => {
                ItemAction::DropAnswer { answer: *id }
            }
            Do::Answer(Words { terminal, text }) => match seen.wait {
                Some(wait) => ItemAction::Answer {
                    terminal: match self.repeat {
                        true => TermId(terminal.clone()),
                        false => told(terminal)?,
                    },
                    wait,
                    text: text.clone(),
                    // As the client saw it: for a repeat the item may have been put off since.
                    postponed_until_ms: seen
                        .postponed_until
                        .filter(|until| *until <= wire::MAX_TIME_MS),
                },
                None => return changed(),
            },
            Do::Start { .. }
            | Do::SendAgain { .. }
            | Do::DropStart { .. }
            | Do::DropAnswer { .. } => return changed(),
        })
    }

    /// What the daemon's refusal means, by the lists it sent before that.
    pub fn refusal(&self, lists: &Lists, error: &ErrorMessage) -> Outcome {
        if let Err(outcome) = self.call(lists, RequestId(0)) {
            return outcome;
        }
        let cannot = matches!(
            error.code,
            ErrorCode::UnknownTerminal | ErrorCode::NoAgentStatus | ErrorCode::NotSupported
        );
        let say = error.trimmed_message().to_owned();
        if cannot || self.agent_is_away(lists) {
            return Outcome::Refused(Why::Agent, say);
        }
        if self.repeat {
            return Outcome::Unsure;
        }
        Outcome::Refused(Why::Failed, say)
    }

    /// Whether the agent to be told isn't there, for what stands as the client saw it.
    fn agent_is_away(&self, lists: &Lists) -> bool {
        let owner = match &self.target {
            Target::Question { asked, .. } => {
                find_question(lists, asked).and_then(|question| question.agent.as_ref())
            }
            Target::Item { id, seen, what } => {
                let is_told = matches!(
                    what,
                    Do::Answer(_) | Do::SendAgain { .. } | Do::Start { .. }
                );
                let mut items = lists.items().into_iter().flatten();
                let item = items.find(|item| item.id == *id && is_told && seen.is(item));
                item.and_then(|item| item.owner.as_ref())
            }
            Target::Unknown => None,
        };
        owner.is_some_and(|owner| owner.presence != OwnerPresence::Here)
    }

    pub fn busy(&self, say: &str) -> Outcome {
        match self.repeat {
            true => Outcome::Unsure,
            false => Outcome::Refused(Why::Busy, say.to_owned()),
        }
    }

    fn not_as_seen(&self) -> Outcome {
        if self.repeat {
            return Outcome::Unsure;
        }
        let say = "It has changed meanwhile, or is gone. Read it again first.";
        Outcome::Refused(Why::Changed, say.to_owned())
    }
}

fn check_text(text: &str) -> Result<(), Outcome> {
    check_prompt_text(text, REQUEST_TEXT_MAX_BYTES).or_else(|_| {
        let say = format!(
            "A text has 1 to {REQUEST_TEXT_MAX_BYTES} bytes, and no control character but a line \
             feed or a tab"
        );
        refused(Why::Text, &say)
    })
}

fn find_question<'a>(lists: &'a Lists, asked: &Asked) -> Option<&'a wire::Question> {
    lists.questions().iter().find(|question| {
        question.space == asked.space
            && question.panel == asked.panel
            && question.request == asked.request
            && question.asking == asked.asking
    })
}

fn is_of(owner: Option<&wire::ItemOwner>, terminal: &str) -> bool {
    owner.is_some_and(|owner| owner.terminal.0 == terminal)
}

fn pressed(thread: Option<&PanelThread>) -> Option<Pressed> {
    let (sent, _) = sent(thread?)?;
    Some(Pressed {
        id: sent.id,
        pressed: sent.pressed,
    })
}

/// As on the desktop: while it waits, or when it may not have been sent.
fn can_be_dropped(thread: Option<&PanelThread>, id: u64) -> bool {
    let sent = thread.and_then(sent);
    sent.is_some_and(|(sent, _)| sent.id == id && matches!(sent.state, "queued" | "unsure"))
}

#[cfg(test)]
mod tests {
    use combine_protocol::DaemonMessage;
    use serde_json::{from_value, json};

    use super::*;

    const TEXT: &str = "Yes,\n\t20 kg";

    fn thread(id: u64, pressed: u64, delivery: &str) -> Value {
        json!({
            "agent": null, "hold": null, "other_app": null, "drafts": [],
            "requests": [{
                "id": id, "origin": "user", "reached": false, "phase": "open", "progress": null,
                "messages": [{"from": "user", "text": "It", "at_ms": 5, "queued_ms": pressed,
                    "delivery": delivery}],
                "created_ms": 5, "updated_ms": 5, "anchor": null,
            }],
        })
    }

    /// Item 1, which waits for the user since 7 with wait 3, but for `fields`. Question 9 of the
    /// panel `p`, asked for the second time. Both are of the agent in `t1`.
    fn lists(fields: &Value) -> Lists {
        let owner = json!({"terminal": "t1", "app": "claude", "presence": "here"});
        let mut item = json!({
            "id": 1, "space": "/a", "title": "It", "status": "waiting_on_operator",
            "detail": null, "links": [], "owner": owner, "written_ms": 5, "checked_ms": 5,
            "status_ms": 7, "wait": 3, "done_by": null, "postponed_until_ms": null,
            "start": null, "answer": null, "answer_to": null,
        });
        let fields = fields.as_object().unwrap().clone();
        item.as_object_mut().unwrap().extend(fields);
        let question = json!({
            "space": "/a", "panel": "p", "title": null, "closed": false, "request": 9,
            "asking": 2, "text": "?", "cut": false, "asked_ms": 5, "agent": owner,
        });
        let mut lists = Lists::default();
        let items = from_value(json!({"items": [item]})).unwrap();
        lists.take(DaemonMessage::Tracker(items));
        let asked = from_value(json!({"total": 1, "questions": [question]})).unwrap();
        lists.take(DaemonMessage::Questions(asked));
        lists
    }

    fn act(what: &Value, repeat: bool) -> Act {
        let seen = json!({"status_since": 7, "wait": 3, "postponed_until": null});
        let line = json!({"id": "a", "repeat": repeat, "item": 1, "seen": seen, "do": what});
        Act::read(line).unwrap()
    }

    fn answer_to(asked: &Value, text: &str, repeat: bool) -> Act {
        let what = json!({"answer": {"terminal": "t1", "text": text}});
        let line = json!({"id": "a", "repeat": repeat, "question": asked, "do": what});
        Act::read(line).unwrap()
    }

    /// `ask`, or what comes of it without a call.
    fn comes(act: &Act, lists: &Lists) -> &'static str {
        match act.call(lists, RequestId(2)) {
            Ok(_) => "ask",
            Err(outcome) => word(&outcome),
        }
    }

    fn word(outcome: &Outcome) -> &'static str {
        match outcome {
            Outcome::Ok => "ok",
            Outcome::Unsure => "unsure",
            Outcome::Refused(why, say) => {
                assert!(!say.is_empty());
                match why {
                    Why::Changed => "changed",
                    Why::Agent => "agent",
                    Why::Text => "text",
                    Why::Busy => "busy",
                    Why::Unknown => "unknown",
                    Why::Failed => "failed",
                }
            }
        }
    }

    /// Each act on an item as the client saw it is the desktop's own call.
    #[test]
    fn an_act_is_the_daemons_call() {
        let to_do = json!({"status": "todo"});
        let to_start = json!({"status": "todo", "start": thread(4, 6, "queued")});
        let answered = json!({"answer": thread(4, 6, "queued")});
        let done = json!({"status": "done"});
        let pressed = json!({"id": 4, "pressed": 6});
        for (item, what, action) in [
            (
                json!({}),
                json!({"answer": {"terminal": "t1", "text": TEXT}}),
                json!({"type": "answer", "terminal": "t1", "wait": 3, "text": TEXT,
                    "postponed_until_ms": null}),
            ),
            (
                answered.clone(),
                json!({"send_again": {"terminal": "t1", "answer": pressed}}),
                json!({"type": "send_answer_again", "terminal": "t1", "answer": 4,
                    "postponed_until_ms": null}),
            ),
            (
                answered,
                json!({"drop_answer": {"id": 4}}),
                json!({"type": "drop_answer", "answer": 4}),
            ),
            (
                to_do,
                json!({"start": {"terminal": "t1", "start": null}}),
                json!({"type": "start", "terminal": "t1", "postponed_until_ms": null}),
            ),
            (
                to_start.clone(),
                json!({"start": {"terminal": "t1", "start": pressed}}),
                json!({"type": "start", "terminal": "t1", "postponed_until_ms": null}),
            ),
            (
                to_start,
                json!({"drop_start": {"id": 4}}),
                json!({"type": "drop_start"}),
            ),
            (json!({}), json!({"done": {}}), json!({"type": "done"})),
            (done, json!({"reopen": {}}), json!({"type": "reopen"})),
            (
                json!({}),
                json!({"postpone": {"until": 99}}),
                json!({"type": "postpone", "until_ms": 99}),
            ),
        ] {
            let called = act(&what, false).call(&lists(&item), RequestId(2));
            let Ok(ClientMessage::ActOnItem(called)) = called else {
                panic!("{what}: {called:?}");
            };
            assert_eq!((called.request, called.item), (RequestId(2), 1));
            let wanted = from_value::<ItemAction>(action).unwrap();
            assert_eq!(called.action, wanted, "{what}");
        }
        let asked = json!({"space": "/a", "panel": "p", "request": 9, "asking": 2});
        let called = answer_to(&asked, TEXT, false).call(&lists(&json!({})), RequestId(2));
        let Ok(ClientMessage::AnswerQuestion(called)) = called else {
            panic!("{called:?}");
        };
        let named = (called.question, called.asking, called.terminal.0.as_str());
        assert_eq!(named, (9, 2, "t1"));
        assert_eq!(called.text, TEXT);
    }

    /// For each state of the item: what comes of the act, and of the same as a repeat.
    #[test]
    fn what_has_changed_is_refused_and_a_repeat_does_nothing_twice() {
        let answer = json!({"answer": {"terminal": "t1", "text": "Yes"}});
        let again = json!({"send_again": {"terminal": "t1", "answer": {"id": 4, "pressed": 6}}});
        let drop_answer = json!({"drop_answer": {"id": 4}});
        let start = json!({"start": {"terminal": "t1", "start": null}});
        let start_again = json!({"start": {"terminal": "t1", "start": {"id": 4, "pressed": 6}}});
        let drop_start = json!({"drop_start": {"id": 4}});
        let done = json!({"done": {}});
        let reopen = json!({"reopen": {}});
        let postpone = json!({"postpone": {"until": 99}});
        let back = json!({"bring_back": {}});
        let later = json!({"status_ms": 8, "status": "in_progress", "wait": null});
        let finished = json!({"status_ms": 8, "status": "done", "wait": null});
        let put_off = json!({"postponed_until_ms": 99});
        let other = json!({"owner": {"terminal": "t2", "app": "claude", "presence": "here"}});
        let answered = |pressed, delivery| json!({"answer": thread(4, pressed, delivery)});
        let started = |pressed| json!({"status": "todo", "start": thread(4, pressed, "sent")});
        for (item, what, first, repeated) in [
            // The daemon knows an answer it has by its words.
            (&later, &answer, "changed", "ask"),
            (&put_off, &answer, "changed", "ask"),
            (&other, &answer, "changed", "ask"),
            (&other, &start, "changed", "unsure"),
            (&later, &start, "changed", "unsure"),
            (&started(6), &start, "changed", "ok"),
            (&started(6), &start_again, "ask", "ask"),
            (&started(8), &start_again, "changed", "ok"),
            (&answered(6, "unsure"), &again, "ask", "ask"),
            (&answered(8, "queued"), &again, "changed", "ok"),
            (&json!({}), &again, "changed", "unsure"),
            (&answered(6, "sending"), &drop_answer, "changed", "unsure"),
            (&answered(6, "sent"), &drop_answer, "changed", "unsure"),
            (&json!({}), &drop_answer, "changed", "unsure"),
            (&json!({}), &drop_start, "changed", "unsure"),
            (&later, &done, "changed", "unsure"),
            (&finished, &done, "ok", "ok"),
            (&later, &reopen, "ok", "ok"),
            (&later, &postpone, "changed", "unsure"),
            (&put_off, &postpone, "ok", "ok"),
            (&put_off, &back, "changed", "unsure"),
            (&json!({}), &back, "ok", "ok"),
            (&json!({"id": 2}), &answer, "changed", "unsure"),
            (&json!({"id": 2}), &done, "changed", "unsure"),
        ] {
            let lists = lists(item);
            let got = [false, true].map(|repeat| comes(&act(what, repeat), &lists));
            assert_eq!(got, [first, repeated], "{what} on {item}");
        }
        let mut nothing = lists(&json!({}));
        nothing.take(DaemonMessage::Tracker(wire::Tracker { items: None }));
        assert_eq!(comes(&act(&done, false), &nothing), "busy");
        assert_eq!(comes(&act(&done, true), &nothing), "unsure");

        let lists = lists(&json!({}));
        let asked = json!({"space": "/a", "panel": "p", "request": 9, "asking": 1});
        assert_eq!(comes(&answer_to(&asked, "x", false), &lists), "changed");
        assert_eq!(comes(&answer_to(&asked, "x", true), &lists), "unsure");
    }

    #[test]
    fn a_text_has_the_desktops_limits() {
        let lists = lists(&json!({}));
        let asked = json!({"space": "/a", "panel": "p", "request": 9, "asking": 2});
        let longest = "é".repeat(REQUEST_TEXT_MAX_BYTES / 2);
        for (text, comes_of) in [
            (TEXT, "ask"),
            (longest.as_str(), "ask"),
            (&format!("{longest}x"), "text"),
            ("", "text"),
            ("a\rb", "text"),
            ("\u{1b}[2J", "text"),
            ("\u{9b}2J", "text"),
        ] {
            let what = json!({"answer": {"terminal": "t1", "text": text}});
            assert_eq!(comes(&act(&what, false), &lists), comes_of, "{text:?}");
            assert_eq!(comes(&answer_to(&asked, text, false), &lists), comes_of);
        }
        let far = json!({"postpone": {"until": wire::MAX_TIME_MS + 1}});
        assert_eq!(comes(&act(&far, false), &lists), "failed");
    }

    #[test]
    fn a_refusal_of_the_daemon_is_told_by_how_things_stand() {
        let answer = json!({"answer": {"terminal": "t1", "text": "Yes"}});
        let refusal = |code| ErrorMessage {
            code,
            message: "Why not".to_owned(),
            request: Some(RequestId(2)),
            attachment: None,
        };
        let gone = json!({"owner": {"terminal": "t1", "app": "claude", "presence": "gone"}});
        let later = json!({"status_ms": 8, "wait": 4});
        for (item, code, first, repeated) in [
            (&json!({}), ErrorCode::InvalidRequest, "failed", "unsure"),
            (&json!({}), ErrorCode::NoAgentStatus, "agent", "agent"),
            (&gone, ErrorCode::InvalidRequest, "agent", "agent"),
            (&later, ErrorCode::InvalidRequest, "changed", "unsure"),
        ] {
            let lists = lists(item);
            let got = [false, true]
                .map(|repeat| word(&act(&answer, repeat).refusal(&lists, &refusal(code))));
            assert_eq!(got, [first, repeated], "{item} {code:?}");
        }
    }

    #[test]
    fn an_act_must_be_whole_and_may_be_of_a_later_release() {
        let seen = json!({"status_since": 7, "wait": null, "postponed_until": null});
        let asked = json!({"space": "/a", "panel": "p", "request": 9, "asking": 2});
        let long = "x".repeat(ID_MAX + 1);
        for bad in [
            json!(1),
            json!({"item": 1, "seen": seen, "do": {"done": {}}}),
            json!({"id": "", "item": 1, "seen": seen, "do": {"done": {}}}),
            json!({"id": long, "item": 1, "seen": seen, "do": {"done": {}}}),
            json!({"id": "a", "item": 1, "seen": seen, "do": {}}),
            json!({"id": "a", "item": 1, "seen": seen, "do": {"done": {}, "reopen": {}}}),
            json!({"id": "a", "item": 1, "do": {"done": {}}}),
            json!({"id": "a", "item": 1, "seen": seen, "do": {"postpone": {"until": "soon"}}}),
            json!({"id": "a", "item": 1, "seen": seen, "question": asked,
                "do": {"answer": {"terminal": "t1", "text": "x"}}}),
        ] {
            assert!(Act::read(bad.clone()).is_none(), "{bad}");
        }
        let lists = lists(&json!({}));
        for later in [
            json!({"id": "a", "item": 1, "do": {"sing": {"song": "loud"}}}),
            json!({"id": "a", "question": asked, "do": {"done": {}}}),
            json!({"id": "a", "choir": 5, "do": {"sing": 1}}),
        ] {
            assert_eq!(comes(&Act::read(later).unwrap(), &lists), "unknown");
        }
    }
}
