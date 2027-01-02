//! What a client does to the Tracker (SPEC.md, "The interface for outside clients"): its `act`
//! lines become the daemon's own calls, each with what the client saw. The daemon compares that and
//! does it in one step. It keeps an act's ID with the Start or the answer, so that one that is
//! repeated after a conversation broke off isn't done twice.

use combine_protocol::{
    self as wire, ActOnItem, AnswerQuestion, ClientMessage, ErrorCode, ErrorMessage, ItemAction,
    ItemSeen, OwnerPresence, RequestId, SentPress, TermId, ThreadDelivery,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::lines::Lists;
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
    Question { asked: Asked, words: Words },
    Unknown,
}

/// The item as the client showed it.
#[derive(Debug, Deserialize)]
struct Seen {
    written: u64,
    status_since: u64,
    wait: Option<u64>,
    postponed_until: Option<u64>,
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

/// A Start or an answer as the client showed it.
#[derive(Debug, Deserialize)]
struct Shown {
    id: u64,
    press: u64,
    state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Queued,
    Sending,
    Sent,
    Unsure,
}

impl From<&Shown> for SentPress {
    fn from(shown: &Shown) -> SentPress {
        SentPress {
            request: shown.id,
            press: shown.press,
            delivery: match shown.state {
                State::Queued => ThreadDelivery::Queued,
                State::Sending => ThreadDelivery::Sending,
                State::Sent => ThreadDelivery::Sent,
                State::Unsure => ThreadDelivery::Unsure,
            },
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Do {
    Answer {
        #[serde(flatten)]
        words: Words,
        replaces: Option<Shown>,
    },
    SendAgain {
        terminal: String,
        answer: Shown,
    },
    DropAnswer(Shown),
    Start {
        terminal: String,
    },
    StartAgain {
        terminal: String,
        start: Shown,
    },
    DropStart(Shown),
    Done {},
    Reopen {},
    Postpone {
        until: u64,
    },
    BringBack {},
}

impl Do {
    /// Whether the agent is told something.
    fn tells(&self) -> bool {
        matches!(
            self,
            Do::Answer { .. } | Do::SendAgain { .. } | Do::Start { .. } | Do::StartAgain { .. }
        )
    }
}

/// How far off an item can be postponed: the same date a year on may be so far.
const YEAR_MS: u64 = 366 * 24 * 60 * 60 * 1_000;

const KNOWN: [&str; 10] = [
    "answer",
    "send_again",
    "drop_answer",
    "start",
    "start_again",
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
                (Some(asked), None, Do::Answer { words, .. }) => Target::Question { asked, words },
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

    /// The daemon's call for this, or why there is none: what the desktop app doesn't let its user
    /// do is refused here. The daemon compares what the user saw.
    pub fn call(&self, request: RequestId, now_ms: u64) -> Result<ClientMessage, Outcome> {
        match &self.target {
            Target::Unknown => refused(Why::Unknown, "This Combine doesn't know how to do that"),
            Target::Question { asked, words } => {
                check_text(&words.text)?;
                Ok(ClientMessage::AnswerQuestion(AnswerQuestion {
                    request,
                    space: asked.space.clone(),
                    panel: asked.panel.clone(),
                    question: asked.request,
                    asking: asked.asking,
                    terminal: TermId(words.terminal.clone()),
                    text: words.text.clone(),
                }))
            }
            Target::Item { id, seen, what } => Ok(ClientMessage::ActOnItem(ActOnItem {
                request,
                item: *id,
                seen: Some(ItemSeen {
                    written_ms: seen.written,
                    status_ms: seen.status_since,
                    wait: seen.wait,
                    postponed_until_ms: seen.postponed_until,
                }),
                name: Some(self.id.clone()),
                action: self.action(seen, what, now_ms)?,
            })),
        }
    }

    fn action(&self, seen: &Seen, what: &Do, now_ms: u64) -> Result<ItemAction, Outcome> {
        // A repeat may have been in time at first.
        let late = |say: &str| match self.repeat {
            true => Err(Outcome::Unsure),
            false => refused(Why::Failed, say),
        };
        if what.tells() && seen.postponed_until.is_some_and(|until| until > now_ms) {
            return late("The item is postponed. Bring it back first.");
        }
        let term = |terminal: &String| TermId(terminal.clone());
        // No item has a later one, and a message with one is none.
        let postponed_until_ms = seen
            .postponed_until
            .filter(|until| *until <= wire::MAX_TIME_MS);
        Ok(match what {
            Do::Done {} => ItemAction::Done,
            Do::Reopen {} => ItemAction::Reopen,
            Do::Postpone { until } if *until <= now_ms => return late("That time has passed"),
            Do::Postpone { until } if until - now_ms > YEAR_MS => {
                return refused(Why::Failed, "Choose a time within a year");
            }
            Do::Postpone { until } => ItemAction::Postpone { until_ms: *until },
            Do::BringBack {} => ItemAction::BringBack,
            Do::Start { terminal } => ItemAction::Start {
                terminal: term(terminal),
                app: None,
                postponed_until_ms,
            },
            Do::StartAgain { terminal, start } => ItemAction::StartAgain {
                terminal: term(terminal),
                sent: start.into(),
                postponed_until_ms,
            },
            Do::SendAgain { terminal, answer } => ItemAction::SendAnswerAgain {
                terminal: term(terminal),
                sent: answer.into(),
                postponed_until_ms,
            },
            Do::DropStart(shown) | Do::DropAnswer(shown)
                if !matches!(shown.state, State::Queued | State::Unsure) =>
            {
                let say = "Only what waits or may not have been sent can be withdrawn";
                return refused(Why::Failed, say);
            }
            Do::DropStart(shown) => ItemAction::DropStart { sent: shown.into() },
            Do::DropAnswer(shown) => ItemAction::DropAnswer { sent: shown.into() },
            Do::Answer { words, replaces } => {
                check_text(&words.text)?;
                let Some(wait) = seen.wait else {
                    return refused(Why::Failed, "The item doesn't wait for an answer");
                };
                ItemAction::Answer {
                    terminal: term(&words.terminal),
                    wait,
                    text: words.text.clone(),
                    replaces: replaces.as_ref().map(Into::into),
                    postponed_until_ms,
                }
            }
        })
    }

    /// What the daemon's refusal means. `lists` are the newest it sent before that.
    pub fn refusal(&self, lists: &Lists, error: &ErrorMessage) -> Outcome {
        let owner = match &self.target {
            Target::Question { asked, words } => {
                let asked = find_question(lists, asked);
                let agent = asked.and_then(|question| question.agent.as_ref());
                // The daemon has no code of its own for a question that isn't as the user saw it.
                let Some(agent) = agent.filter(|agent| agent.terminal.0 == words.terminal) else {
                    return self.not_as_seen();
                };
                Some(agent)
            }
            _ if error.code == ErrorCode::ItemChanged => return self.not_as_seen(),
            Target::Item { id, what, .. } => {
                let mut items = lists.items().into_iter().flatten();
                let item = items.find(|item| item.id == *id && what.tells());
                item.and_then(|item| item.owner.as_ref())
            }
            Target::Unknown => None,
        };
        // From here on all was as the user saw it, and nothing was done.
        let is_away = owner.is_some_and(|owner| owner.presence != OwnerPresence::Here);
        let cannot = matches!(
            error.code,
            ErrorCode::UnknownTerminal | ErrorCode::NoAgentStatus | ErrorCode::NotSupported
        );
        let why = if is_away || cannot {
            Why::Agent
        } else {
            Why::Failed
        };
        Outcome::Refused(why, error.trimmed_message().to_owned())
    }

    pub fn busy(&self) -> Outcome {
        let say = "Combine isn't ready for this now. Try again in a moment.";
        match self.repeat {
            true => Outcome::Unsure,
            false => Outcome::Refused(Why::Busy, say.to_owned()),
        }
    }

    fn not_as_seen(&self) -> Outcome {
        let say = "It has changed meanwhile, or is gone. Read it again first.";
        match self.repeat {
            true => Outcome::Unsure,
            false => Outcome::Refused(Why::Changed, say.to_owned()),
        }
    }
}

fn check_text(text: &str) -> Result<(), Outcome> {
    // As the app's web page sees blanks.
    if text
        .chars()
        .all(|char| char.is_whitespace() || char == '\u{feff}')
    {
        return refused(Why::Text, "A text can't be empty or only blanks");
    }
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

#[cfg(test)]
mod tests {
    use combine_protocol::DaemonMessage;
    use serde_json::{from_value, json};

    use super::*;

    const NOW: u64 = 8;
    const TEXT: &str = "Yes,\n\t20 kg";

    /// Item 1 and question 9 of the panel `p`, asked for the second time, both of the agent in `t1`.
    fn lists(presence: &str) -> Lists {
        let owner = json!({"terminal": "t1", "app": "claude", "presence": presence});
        let item = json!({
            "id": 1, "space": "/a", "title": "It", "status": "waiting_on_operator",
            "detail": null, "links": [], "owner": owner, "written_ms": 5, "checked_ms": 5,
            "status_ms": 7, "wait": 3, "done_by": null, "postponed_until_ms": null,
            "start": null, "answer": null, "answer_to": null, "start_press": null,
            "answer_press": null,
        });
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
        let seen = json!({"written": 5, "status_since": 7, "wait": 3, "postponed_until": 8});
        let line = json!({"id": "a", "repeat": repeat, "item": 1, "seen": seen, "do": what});
        Act::read(line).unwrap()
    }

    fn of_question(asking: u64, terminal: &str, text: &str, repeat: bool) -> Act {
        let asked = json!({"space": "/a", "panel": "p", "request": 9, "asking": asking});
        let what = json!({"answer": {"terminal": terminal, "text": text}});
        let line = json!({"id": "a", "repeat": repeat, "question": asked, "do": what});
        Act::read(line).unwrap()
    }

    /// `ask`, or why there is no call.
    fn comes(act: &Act) -> &'static str {
        act.call(RequestId(2), NOW)
            .map_or_else(|outcome| word(&outcome), |_| "ask")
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

    /// Each with all that the user saw, for the daemon to compare.
    #[test]
    fn an_act_is_the_daemons_call() {
        let shown = json!({"id": 4, "press": 6, "state": "unsure"});
        let sent = json!({"request": 4, "press": 6, "delivery": "unsure"});
        for (what, action) in [
            (
                json!({"answer": {"terminal": "t1", "text": TEXT}}),
                json!({"type": "answer", "terminal": "t1", "wait": 3, "text": TEXT,
                    "postponed_until_ms": 8}),
            ),
            (
                json!({"answer": {"terminal": "t1", "text": TEXT, "replaces": shown}}),
                json!({"type": "answer", "terminal": "t1", "wait": 3, "text": TEXT,
                    "replaces": sent, "postponed_until_ms": 8}),
            ),
            (
                json!({"send_again": {"terminal": "t1", "answer": shown}}),
                json!({"type": "send_answer_again", "terminal": "t1", "sent": sent,
                    "postponed_until_ms": 8}),
            ),
            (
                json!({"drop_answer": shown}),
                json!({"type": "drop_answer", "sent": sent}),
            ),
            (
                json!({"start": {"terminal": "t1"}}),
                json!({"type": "start", "terminal": "t1", "postponed_until_ms": 8}),
            ),
            (
                json!({"start_again": {"terminal": "t1", "start": shown}}),
                json!({"type": "start_again", "terminal": "t1", "sent": sent,
                    "postponed_until_ms": 8}),
            ),
            (
                json!({"drop_start": shown}),
                json!({"type": "drop_start", "sent": sent}),
            ),
            (json!({"done": {}}), json!({"type": "done"})),
            (json!({"reopen": {}}), json!({"type": "reopen"})),
            (
                json!({"postpone": {"until": 99}}),
                json!({"type": "postpone", "until_ms": 99}),
            ),
            (json!({"bring_back": {}}), json!({"type": "bring_back"})),
        ] {
            let called = act(&what, false).call(RequestId(2), NOW);
            let Ok(ClientMessage::ActOnItem(called)) = called else {
                panic!("{what}: {called:?}");
            };
            let wanted = ActOnItem {
                request: RequestId(2),
                item: 1,
                seen: Some(ItemSeen {
                    written_ms: 5,
                    status_ms: 7,
                    wait: Some(3),
                    postponed_until_ms: Some(8),
                }),
                name: Some("a".to_owned()),
                action: from_value(action).unwrap(),
            };
            assert_eq!(called, wanted, "{what}");
        }
        let called = of_question(2, "t1", TEXT, false).call(RequestId(2), NOW);
        let Ok(ClientMessage::AnswerQuestion(called)) = called else {
            panic!("{called:?}");
        };
        let named = (called.question, called.asking, called.terminal.0.as_str());
        assert_eq!(named, (9, 2, "t1"));
        assert_eq!(called.text, TEXT);
    }

    #[test]
    fn what_no_daemon_would_take_is_not_asked() {
        let longest = "é".repeat(REQUEST_TEXT_MAX_BYTES / 2);
        for (text, comes_of) in [
            (TEXT, "ask"),
            (longest.as_str(), "ask"),
            (&format!("{longest}x"), "text"),
            ("", "text"),
            (" \n\t\u{a0}\u{feff}", "text"),
            ("a\rb", "text"),
            ("\u{1b}[2J", "text"),
            ("\u{9b}2J", "text"),
        ] {
            let what = json!({"answer": {"terminal": "t1", "text": text}});
            assert_eq!(comes(&act(&what, false)), comes_of, "{text:?}");
            assert_eq!(comes(&of_question(2, "t1", text, false)), comes_of);
        }
        for (until, first, repeated) in [
            (NOW, "failed", "unsure"),
            (NOW + 1, "ask", "ask"),
            (NOW + YEAR_MS, "ask", "ask"),
            (NOW + YEAR_MS + 1, "failed", "failed"),
            (u64::MAX, "failed", "failed"),
        ] {
            let what = json!({"postpone": {"until": until}});
            let got = [false, true].map(|repeat| comes(&act(&what, repeat)));
            assert_eq!(got, [first, repeated], "{until}");
        }
        // Until 8, and it is 7.
        let shown = json!({"id": 4, "press": 6, "state": "unsure"});
        for (what, first, repeated) in [
            (json!({"start": {"terminal": "t1"}}), "failed", "unsure"),
            (
                json!({"start_again": {"terminal": "t1", "start": shown}}),
                "failed",
                "unsure",
            ),
            (
                json!({"answer": {"terminal": "t1", "text": "Yes"}}),
                "failed",
                "unsure",
            ),
            (
                json!({"send_again": {"terminal": "t1", "answer": shown}}),
                "failed",
                "unsure",
            ),
            (json!({"drop_answer": shown}), "ask", "ask"),
            (json!({"bring_back": {}}), "ask", "ask"),
            (json!({"done": {}}), "ask", "ask"),
        ] {
            let got = [false, true].map(|repeat| {
                let call = act(&what, repeat).call(RequestId(2), NOW - 1);
                call.map_or_else(|outcome| word(&outcome), |_| "ask")
            });
            assert_eq!(got, [first, repeated], "{what}");
        }
        for (state, comes_of) in [
            ("queued", "ask"),
            ("unsure", "ask"),
            ("sending", "failed"),
            ("sent", "failed"),
        ] {
            for name in ["drop_start", "drop_answer"] {
                let what = json!({name: {"id": 4, "press": 6, "state": state}});
                assert_eq!(comes(&act(&what, false)), comes_of, "{name} {state}");
            }
        }
    }

    #[test]
    fn a_refusal_of_the_daemon_is_told_by_what_was_so() {
        let refusal = |code| ErrorMessage {
            code,
            message: "Why not".to_owned(),
            request: Some(RequestId(2)),
            attachment: None,
        };
        let answer = json!({"answer": {"terminal": "t1", "text": "Yes"}});
        let on_item = |repeat| act(&answer, repeat);
        let to_question = |repeat| of_question(2, "t1", "Yes", repeat);
        let to_earlier = |repeat| of_question(1, "t1", "Yes", repeat);
        let to_other = |repeat| of_question(2, "t2", "Yes", repeat);
        type Made<'a> = &'a dyn Fn(bool) -> Act;
        for (made, presence, code, first, repeated) in [
            (
                &on_item as Made<'_>,
                "here",
                ErrorCode::ItemChanged,
                "changed",
                "unsure",
            ),
            // Nothing was done, and nothing had been.
            (
                &on_item,
                "here",
                ErrorCode::InvalidRequest,
                "failed",
                "failed",
            ),
            (
                &on_item,
                "gone",
                ErrorCode::InvalidRequest,
                "agent",
                "agent",
            ),
            (&on_item, "here", ErrorCode::NoAgentStatus, "agent", "agent"),
            (
                &to_question,
                "here",
                ErrorCode::InvalidRequest,
                "failed",
                "failed",
            ),
            (
                &to_question,
                "gone",
                ErrorCode::UnknownTerminal,
                "agent",
                "agent",
            ),
            (
                &to_earlier,
                "here",
                ErrorCode::InvalidRequest,
                "changed",
                "unsure",
            ),
            (
                &to_other,
                "here",
                ErrorCode::InvalidRequest,
                "changed",
                "unsure",
            ),
        ] {
            let lists = lists(presence);
            let got =
                [false, true].map(|repeat| word(&made(repeat).refusal(&lists, &refusal(code))));
            assert_eq!(got, [first, repeated], "{presence} {code:?}");
        }
        assert_eq!(word(&on_item(false).busy()), "busy");
        assert_eq!(word(&on_item(true).busy()), "unsure");
    }

    #[test]
    fn an_act_must_be_whole_and_may_be_of_a_later_release() {
        let seen = json!({"written": 5, "status_since": 7, "wait": null, "postponed_until": null});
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
            json!({"id": "a", "item": 1, "seen": {"status_since": 7}, "do": {"done": {}}}),
            json!({"id": "a", "item": 1, "seen": seen, "do": {"postpone": {"until": "soon"}}}),
            json!({"id": "a", "item": 1, "seen": seen, "do": {"drop_start": {"id": 4}}}),
            json!({"id": "a", "item": 1, "seen": seen, "question": asked,
                "do": {"answer": {"terminal": "t1", "text": "x"}}}),
        ] {
            assert!(Act::read(bad.clone()).is_none(), "{bad}");
        }
        for later in [
            json!({"id": "a", "item": 1, "do": {"sing": {"song": "loud"}}}),
            json!({"id": "a", "question": asked, "do": {"done": {}}}),
            json!({"id": "a", "choir": 5, "do": {"sing": 1}}),
        ] {
            assert_eq!(comes(&Act::read(later).unwrap()), "unknown");
        }
    }
}
