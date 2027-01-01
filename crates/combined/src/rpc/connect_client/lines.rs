//! Version 1 of the interface for outside clients (SPEC.md): the host's lines, made from the
//! daemon's own messages. Every word a client reads is spelled here, so that a change of the
//! daemon's protocol doesn't change it. Within a version fields and words are only added.

use std::collections::BTreeMap;

use combine_protocol::{self as wire, DaemonMessage, ThreadDelivery, ThreadHold};
use serde::Serialize;

use super::acts::{Outcome, Why};
use crate::core::{cut_text, short_line, QUESTION_CUTS};

/// The versions this program speaks, the newest two at most.
pub const VERSIONS: [u64; 1] = [1];
const FEATURES: [&str; 3] = ["tracker", "tracker_acts", "alive"];
/// The most bytes of a line from the host, without its line feed.
pub const LINE_MAX: usize = 1 << 20;
const SAY_MAX: usize = 300;
/// The daemon cuts an answer to 128 bytes at the least, and up to three less where a character
/// would be split.
const ANSWER_CUT_MIN: usize = 125;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Version,
    NotRunning,
    Updating,
    Closed,
    BadRequest,
    Silent,
    Failed,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Line<'a> {
    Welcome {
        version: u64,
        host_id: &'a str,
        combine: &'a str,
        features: [&'a str; 3],
    },
    Error {
        code: Code,
        say: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        versions: Option<[u64; 1]>,
    },
    Tracker {
        items: Option<Vec<Item<'a>>>,
        questions: Vec<Question<'a>>,
        questions_total: u64,
    },
    Result {
        id: &'a str,
        outcome: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        why: Option<Why>,
        #[serde(skip_serializing_if = "Option::is_none")]
        say: Option<String>,
    },
    Alive {},
}

#[derive(Serialize)]
struct Space<'a> {
    id: &'a str,
    name: &'a str,
}

#[derive(Serialize)]
struct Item<'a> {
    id: u64,
    space: Space<'a>,
    title: &'a str,
    status: &'static str,
    detail: Option<&'a str>,
    links: Vec<Link<'a>>,
    agent: Option<Agent<'a>>,
    written: u64,
    checked: u64,
    status_since: u64,
    wait: Option<u64>,
    counts: bool,
    postponed_until: Option<u64>,
    done_by: Option<&'static str>,
    start: Option<Sent>,
    answer: Option<Answer<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Link<'a> {
    Url(&'a str),
    Panel { id: &'a str, title: Option<&'a str> },
    File(&'a str),
}

#[derive(Serialize)]
struct Agent<'a> {
    name: &'a str,
    terminal: &'a str,
    presence: &'static str,
}

/// How a message of the user to an item's agent stands.
#[derive(Serialize)]
struct Sent {
    id: u64,
    state: &'static str,
    held: Option<&'static str>,
    at: u64,
    /// Which press it was last sent with, where `id` stays.
    press: Option<u64>,
}

#[derive(Serialize)]
struct Answer<'a> {
    #[serde(flatten)]
    sent: Sent,
    text: &'a str,
    /// The daemon doesn't say so, and this may be wrong for a text that ends in `…` itself.
    cut: bool,
    to_wait: Option<u64>,
}

#[derive(Serialize)]
struct Question<'a> {
    space: Space<'a>,
    panel: Panel<'a>,
    request: u64,
    asking: u64,
    text: &'a str,
    cut: bool,
    asked: u64,
    agent: Option<Agent<'a>>,
}

#[derive(Serialize)]
struct Panel<'a> {
    id: &'a str,
    title: Option<&'a str>,
    closed: bool,
}

fn text(line: &Line<'_>) -> String {
    serde_json::to_string(line).expect("plain data is JSON")
}

pub fn welcome(version: u64, host_id: &str) -> String {
    text(&Line::Welcome {
        version,
        host_id,
        combine: env!("CARGO_PKG_VERSION"),
        features: FEATURES,
    })
}

pub fn error(code: Code, say: &str) -> String {
    text(&Line::Error {
        code,
        say: short_line(say, SAY_MAX),
        versions: (code == Code::Version).then_some(VERSIONS),
    })
}

pub fn result(id: &str, outcome: Outcome) -> String {
    let (outcome, why, say) = match outcome {
        Outcome::Ok => ("ok", None, None),
        Outcome::Refused(why, say) => ("refused", Some(why), Some(short_line(&say, SAY_MAX))),
        Outcome::Unsure => {
            let say = "It may have been done the first time. Nothing was done now.";
            ("unsure", None, Some(say.to_owned()))
        }
    };
    text(&Line::Result {
        id,
        outcome,
        why,
        say,
    })
}

pub fn alive() -> String {
    text(&Line::Alive {})
}

/// What the daemon said of its Tracker so far.
pub struct Lists {
    /// What the desktop calls each space that is listed.
    names: BTreeMap<String, String>,
    items: Option<Vec<wire::TrackerItem>>,
    questions: wire::Questions,
    /// The first `terminals` is there: what wasn't sent before it is empty.
    begun: bool,
}

impl Default for Lists {
    fn default() -> Lists {
        Lists {
            names: BTreeMap::new(),
            items: Some(Vec::new()),
            questions: wire::Questions::default(),
            begun: false,
        }
    }
}

impl Lists {
    /// Whether the client has been sent them.
    pub fn is_begun(&self) -> bool {
        self.begun
    }

    /// `None` when the daemon couldn't list them.
    pub fn items(&self) -> Option<&[wire::TrackerItem]> {
        self.items.as_deref()
    }

    pub fn questions(&self) -> &[wire::Question] {
        &self.questions.questions
    }

    /// Takes a message of the daemon, and gives the new `tracker` line if it changes that.
    pub fn take(&mut self, message: DaemonMessage) -> Option<String> {
        match message {
            DaemonMessage::Tracker(list) => self.items = list.items,
            DaemonMessage::Questions(list) => self.questions = list,
            DaemonMessage::Terminals(list) => {
                let spaces = list.spaces.into_iter();
                let names = spaces.map(|space| (space.id, space.name)).collect();
                if self.begun && self.names == names {
                    return None;
                }
                self.names = names;
                self.begun = true;
            }
            _ => return None,
        }
        self.begun.then(|| self.line())
    }

    /// The daemon can't name its spaces now, so they are called by their folders. Gives the new
    /// `tracker` line if that changes it, or if it is the first.
    pub fn unname(&mut self) -> Option<String> {
        let changes = !self.begun || !self.names.is_empty();
        self.names.clear();
        self.begun = true;
        changes.then(|| self.line())
    }

    /// The questions give way first: their texts, then the newest of them. Items that don't fit
    /// even so are `null`.
    fn line(&self) -> String {
        for items in [self.items.as_deref(), None] {
            let mut questions = self.questions.questions.clone();
            let mut cuts = QUESTION_CUTS.into_iter();
            loop {
                let line = text(&Line::Tracker {
                    items: items.map(|items| items.iter().map(|item| self.item(item)).collect()),
                    questions: questions.iter().map(|asked| self.question(asked)).collect(),
                    questions_total: self.questions.total,
                });
                if line.len() <= LINE_MAX {
                    return line;
                }
                match cuts.next() {
                    Some(max) => questions.iter_mut().for_each(|asked| cut(asked, max)),
                    None if questions.is_empty() => break,
                    None => questions.truncate(questions.len() / 2),
                }
            }
        }
        unreachable!("a line with neither items nor questions fits")
    }

    fn space<'a>(&'a self, id: &'a str) -> Space<'a> {
        let name = self.names.get(id).map(String::as_str);
        // One that isn't listed now is called by its folder, as on the desktop.
        let folder = || id.rsplit('/').find(|part| !part.is_empty());
        let name = name.or_else(folder).unwrap_or("/");
        Space { id, name }
    }

    fn item<'a>(&'a self, item: &'a wire::TrackerItem) -> Item<'a> {
        use wire::ItemStatus::{Blocked, Done, InProgress, Todo, WaitingOnOperator};
        // As on the desktop: what was sent before the item moved on is no longer of interest.
        let start = item.start.as_ref().filter(|_| item.status == Todo);
        let answer = item.answer.as_ref();
        let answer = answer.filter(|_| !matches!(item.status, Todo | Done));
        let answer = answer.and_then(|answer| sent(answer, item.answer_press));
        let counts = item.status == WaitingOnOperator
            && !answer.as_ref().is_some_and(|(sent, _)| sent.is_underway());
        Item {
            id: item.id,
            space: self.space(&item.space),
            title: &item.title,
            status: match item.status {
                Todo => "todo",
                InProgress => "in_progress",
                WaitingOnOperator => "waiting",
                Blocked => "blocked",
                Done => "done",
            },
            detail: item.detail.as_deref(),
            links: item.links.iter().map(link).collect(),
            agent: item.owner.as_ref().map(agent),
            written: item.written_ms,
            checked: item.checked_ms,
            status_since: item.status_ms,
            wait: item.wait,
            counts,
            postponed_until: item.postponed_until_ms,
            done_by: item.done_by.map(|by| match by {
                wire::ItemDoneBy::Agent => "agent",
                wire::ItemDoneBy::User => "user",
            }),
            start: start.and_then(|start| Some(sent(start, item.start_press)?.0)),
            answer: answer.map(|(sent, text)| Answer {
                sent,
                text,
                cut: text.ends_with('…') && text.len() >= ANSWER_CUT_MIN,
                to_wait: item.answer_to,
            }),
        }
    }

    fn question<'a>(&'a self, asked: &'a wire::Question) -> Question<'a> {
        Question {
            space: self.space(&asked.space),
            panel: Panel {
                id: &asked.panel,
                title: asked.title.as_deref(),
                closed: asked.closed,
            },
            request: asked.request,
            asking: asked.asking,
            text: &asked.text,
            cut: asked.cut,
            asked: asked.asked_ms,
            agent: asked.agent.as_ref().map(agent),
        }
    }
}

fn cut(asked: &mut wire::Question, max: usize) {
    if let Some(start) = cut_text(&asked.text, max) {
        asked.text = start;
        asked.cut = true;
    }
}

fn link(link: &wire::ItemLink) -> Link<'_> {
    match link {
        wire::ItemLink::Url(url) => Link::Url(url),
        wire::ItemLink::Panel { id, title } => Link::Panel {
            id,
            title: title.as_deref(),
        },
        wire::ItemLink::File(path) => Link::File(path),
    }
}

fn agent(owner: &wire::ItemOwner) -> Agent<'_> {
    Agent {
        name: &owner.app,
        terminal: &owner.terminal.0,
        presence: match owner.presence {
            wire::OwnerPresence::Here => "here",
            wire::OwnerPresence::Moved => "moved",
            wire::OwnerPresence::OtherProgram => "other_program",
            wire::OwnerPresence::Gone => "gone",
        },
    }
}

/// An item's thread has one request with one message, the user's. Gives that and its words.
fn sent(thread: &wire::PanelThread, press: Option<u64>) -> Option<(Sent, &str)> {
    let request = thread.requests.last()?;
    let wire::ThreadMessage::User {
        text,
        at_ms,
        delivery,
        ..
    } = request.messages.last()?
    else {
        return None;
    };
    let state = match delivery {
        ThreadDelivery::Queued => "queued",
        ThreadDelivery::Sending => "sending",
        ThreadDelivery::Sent => "sent",
        ThreadDelivery::Unsure => "unsure",
    };
    let held = thread.hold.map(|hold| match hold {
        ThreadHold::PanelUnavailable => "unavailable",
        ThreadHold::NoAgent => "no_agent",
        ThreadHold::Gone => "gone",
        ThreadHold::OtherProgram => "other_program",
        ThreadHold::Old => "old",
        ThreadHold::Blocked => "blocked",
        ThreadHold::Busy => "busy",
        ThreadHold::NotSaved => "not_saved",
    });
    let other = thread.other_app.as_ref().map(|_| "other_program");
    let sent = Sent {
        id: request.id,
        state,
        held: other.or(held).filter(|_| state == "queued"),
        at: *at_ms,
        press,
    };
    Some((sent, text))
}

impl Sent {
    /// It was sent, or will be without the user: the desktop's rule for what doesn't count as
    /// waiting (SPEC.md, Tracker, "Counting").
    fn is_underway(&self) -> bool {
        match self.state {
            "queued" => !matches!(
                self.held,
                Some("no_agent" | "gone" | "other_program" | "old")
            ),
            state => state != "unsure",
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{from_value, json, Value};

    use super::*;

    fn items(items: &Value) -> DaemonMessage {
        DaemonMessage::Tracker(from_value(json!({ "items": items })).unwrap())
    }

    fn item(title: &str, answer: &Value) -> Value {
        json!({
            "id": 1, "space": "/", "title": title, "status": "waiting_on_operator", "detail": null,
            "links": [], "owner": null, "written_ms": 1, "checked_ms": 1, "status_ms": 1,
            "wait": 1, "done_by": null, "postponed_until_ms": null, "start": null,
            "answer": answer, "answer_to": 1, "start_press": null, "answer_press": 1,
        })
    }

    fn answer(text: &str, delivery: &str, hold: Option<&str>, other: Option<&str>) -> Value {
        json!({
            "agent": null, "hold": hold, "other_app": other, "drafts": [],
            "requests": [{
                "id": 1, "origin": "user", "reached": false, "phase": "open", "progress": null,
                "messages": [{"from": "user", "text": text, "at_ms": 1, "queued_ms": 1,
                    "delivery": delivery}],
                "created_ms": 1, "updated_ms": 1, "anchor": null,
            }],
        })
    }

    fn told(lists: &mut Lists, message: DaemonMessage) -> Value {
        let line = lists.take(message).unwrap();
        assert!(line.len() <= LINE_MAX);
        serde_json::from_str::<Value>(&line).unwrap()["tracker"].take()
    }

    fn begun() -> Lists {
        Lists {
            begun: true,
            ..Lists::default()
        }
    }

    /// The same cases as the desktop's `underway`.
    #[test]
    fn an_answer_on_its_way_does_not_count() {
        for (delivery, hold, other, counts) in [
            ("sending", None, None, false),
            ("sent", Some("gone"), None, false),
            ("unsure", None, None, true),
            ("queued", None, None, false),
            ("queued", Some("busy"), None, false),
            ("queued", Some("blocked"), None, false),
            ("queued", Some("not_saved"), None, false),
            ("queued", Some("panel_unavailable"), None, false),
            ("queued", Some("no_agent"), None, true),
            ("queued", Some("gone"), None, true),
            ("queued", Some("other_program"), None, true),
            ("queued", Some("old"), None, true),
            ("queued", Some("busy"), Some("vim"), true),
        ] {
            let answer = answer("Yes", delivery, hold, other);
            let told = told(&mut begun(), items(&json!([item("It", &answer)])));
            let item = &told["items"][0];
            assert_eq!(item["counts"], counts, "{delivery} {hold:?} {other:?}");
            assert_eq!(
                item["answer"]["held"].is_null(),
                delivery != "queued" || hold.is_none()
            );
            assert_eq!(item["space"], json!({"id": "/", "name": "/"}));
        }
    }

    #[test]
    fn an_answer_the_daemon_cut_says_so() {
        let of = |text: &str| {
            let answer = answer(text, "sent", None, None);
            let told = told(&mut begun(), items(&json!([item("It", &answer)])));
            told["items"][0]["answer"]["cut"].clone()
        };
        assert_eq!(of("Well…"), false);
        assert_eq!(of(&format!("{}…", "x".repeat(125))), true);
        assert_eq!(of(&"x".repeat(200)), false);
    }

    #[test]
    fn questions_give_way_before_items_and_no_line_is_too_long() {
        let question = |id: u64| {
            json!({
                "space": "/a", "panel": "p", "title": null, "closed": false, "request": id,
                "asking": 1, "text": "?".repeat(8_000), "cut": false, "asked_ms": id, "agent": null,
            })
        };
        let asked: Vec<_> = (0..100).map(question).collect();
        let asked = json!({"total": 120, "questions": asked});
        let asked = || DaemonMessage::Questions(from_value(asked.clone()).unwrap());
        let of = |bytes: usize| items(&json!([item(&"x".repeat(bytes), &Value::Null)]));
        let count = |told: &Value| told["questions"].as_array().unwrap().len();

        let mut lists = begun();
        assert_eq!(told(&mut lists, asked())["questions"][0]["cut"], false);
        // The texts are shorter.
        let first = told(&mut lists, of(600_000));
        assert_eq!(
            (count(&first), &first["questions"][0]["cut"]),
            (100, &json!(true))
        );
        // The newest are left out.
        let second = told(&mut lists, of(LINE_MAX - 10_000));
        assert!((1..100).contains(&count(&second)), "{}", count(&second));
        assert_eq!(second["questions"][0]["request"], 0);
        assert_eq!(second["questions_total"], 120);
        assert!(second["items"].is_array());
        // Items that don't fit are unknown, and there is room for the questions again.
        let third = told(&mut lists, of(LINE_MAX));
        assert!(third["items"].is_null());
        assert_eq!(
            (count(&third), &third["questions"][0]["cut"]),
            (100, &json!(false))
        );
    }

    #[test]
    fn nothing_is_told_before_the_first_terminals() {
        let mut lists = Lists::default();
        assert!(lists.take(items(&json!([]))).is_none());
    }
}
