//! The questions that wait for the user: the requests an agent answered with `needs-reply` and the
//! user hasn't answered (SPEC.md, "Questions").

use super::threads::last_question;
use super::tracker::shows;
use crate::model::{is_bidi, RequestPhase, Thread, ThreadMessage};

/// The questions one message carries at most.
pub const QUESTIONS_MAX: usize = 100;
/// What is kept of a panel's title, in bytes.
pub const QUESTION_TITLE_BYTES: usize = 200;
/// The most of each question's text, tried in turn while the questions don't fit one message.
pub const QUESTION_CUTS: [usize; 5] = [4_096, 2_048, 1_024, 512, 300];

/// One request that waits for the user's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenQuestion {
    pub request: u64,
    /// Which of the request's questions, by `last_question`.
    pub asking: u64,
    /// What the agent asked, all of it.
    pub text: String,
    pub asked_ms: u64,
}

pub fn open_questions(thread: &Thread) -> impl Iterator<Item = OpenQuestion> + '_ {
    thread
        .requests
        .iter()
        .filter(|request| request.phase == RequestPhase::Waiting)
        .filter_map(|request| {
            let at = last_question(request)?;
            let ThreadMessage::Agent { text, at_ms, .. } = &request.messages[at] else {
                return None;
            };
            Some(OpenQuestion {
                request: request.id,
                asking: at as u64,
                text: text.clone(),
                asked_ms: *at_ms,
            })
        })
}

/// A panel's title as it is kept and listed: one line of at most `QUESTION_TITLE_BYTES`, or
/// `None` when it has nothing one can see.
pub fn question_title(title: &str) -> Option<String> {
    let line = short_line(&title.replace(is_bidi, " "), QUESTION_TITLE_BYTES);
    shows(&line).then_some(line)
}

/// The start of `text` with `…`, at most `max` bytes together; `None` when all of it fits.
pub fn cut_text(text: &str, max: usize) -> Option<String> {
    if text.len() <= max {
        return None;
    }
    let mut end = max.saturating_sub('…'.len_utf8());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Some(format!("{}…", &text[..end]))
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
