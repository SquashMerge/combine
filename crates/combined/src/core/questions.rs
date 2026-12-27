//! The questions that wait for the user: the requests an agent answered with `needs-reply` and the
//! user hasn't answered (SPEC.md, "Questions").

use super::tracker::shows;
use crate::model::{is_bidi, ReplyKind, RequestPhase, Thread, ThreadMessage};

/// The questions one message carries at most.
pub const QUESTIONS_MAX: usize = 100;
/// What is kept of a panel's title and of a question's text, in bytes.
pub const QUESTION_TITLE_BYTES: usize = 200;
pub const QUESTION_TEXT_BYTES: usize = 300;

/// One request that waits for the user's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenQuestion {
    pub request: u64,
    /// What the agent asked, as one line.
    pub text: String,
    pub asked_ms: u64,
}

pub fn open_questions(thread: &Thread) -> impl Iterator<Item = OpenQuestion> + '_ {
    thread
        .requests
        .iter()
        .filter(|request| request.phase == RequestPhase::Waiting)
        .filter_map(|request| {
            let asked = request
                .messages
                .iter()
                .rev()
                .find_map(|message| match message {
                    ThreadMessage::Agent {
                        text,
                        at_ms,
                        kind: ReplyKind::Question,
                        ..
                    } => Some((text, *at_ms)),
                    _ => None,
                });
            asked.map(|(text, asked_ms)| OpenQuestion {
                request: request.id,
                text: short_line(text, QUESTION_TEXT_BYTES),
                asked_ms,
            })
        })
}

/// A panel's title as it is kept and listed: one line of at most `QUESTION_TITLE_BYTES`, or
/// `None` when it has nothing one can see.
pub fn question_title(title: &str) -> Option<String> {
    let line = short_line(&title.replace(is_bidi, " "), QUESTION_TITLE_BYTES);
    shows(&line).then_some(line)
}

/// `text` as one line of at most `max` bytes: each run of white space and control characters is
/// one space, and a longer one ends in `…`.
pub fn short_line(text: &str, max: usize) -> String {
    let mut line = String::new();
    let words = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty());
    for c in words.flat_map(|word| std::iter::once(' ').chain(word.chars())) {
        if line.is_empty() && c == ' ' {
            continue;
        }
        if line.len() + c.len_utf8() > max {
            while line.len() + '…'.len_utf8() > max {
                line.pop();
            }
            line.push('…');
            break;
        }
        line.push(c);
    }
    line
}
