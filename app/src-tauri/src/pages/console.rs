//! What a page said: its console, its errors and what was refused to it. A page can write
//! anything here, and any amount, so both are bounded before anything else of Combine sees it.

use std::collections::VecDeque;

use serde::Serialize;

/// The lines kept of a page, and their bytes.
pub const LINES_MAX: usize = 200;
pub const BYTES_MAX: usize = 64 * 1024;
/// The most bytes of one line's text, and of the file it names.
pub const LINE_MAX_BYTES: usize = 4096;
const SOURCE_MAX_BYTES: usize = 512;
/// The most lines passed on in a second, the last of which says that there were more.
pub const PER_SECOND: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Debug,
    Log,
    Info,
    Warn,
    /// `console.error`, or an error nothing caught.
    Error,
    /// Combine or the engine refused the page something.
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConsoleLine {
    pub level: Level,
    pub text: String,
    /// The file and line it came from, when known.
    pub source: Option<String>,
    pub line: Option<u32>,
}

/// `text`, cut at a character's start so that it takes at most `max` bytes.
pub fn cut(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut end = max.saturating_sub('…'.len_utf8());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('…');
    }
    text
}

impl ConsoleLine {
    pub fn new(level: Level, text: String, source: Option<String>, line: Option<u32>) -> Self {
        ConsoleLine {
            level,
            text: cut(text, LINE_MAX_BYTES),
            source: source.map(|source| cut(source, SOURCE_MAX_BYTES)),
            line,
        }
    }

    /// Stands for the lines past [`PER_SECOND`].
    pub fn too_much() -> ConsoleLine {
        let text = "The page writes too much; the rest of this second is left out.".to_owned();
        ConsoleLine::new(Level::Warn, text, None, None)
    }

    /// What a test copy did with a link.
    pub fn unopened(address: &str) -> ConsoleLine {
        ConsoleLine::refused(format!(
            "A link was pressed. A test copy opens none: {address}"
        ))
    }

    pub fn refused(what: impl Into<String>) -> ConsoleLine {
        ConsoleLine::new(Level::Refused, what.into(), None, None)
    }

    fn bytes(&self) -> usize {
        self.text.len() + self.source.as_ref().map_or(0, String::len)
    }
}

/// Counts what a page causes within each second.
#[derive(Debug, Default)]
pub struct Rate {
    second: u64,
    count: u32,
}

impl Rate {
    /// How many there were in this second, this one included.
    pub fn count(&mut self, second: u64) -> u32 {
        if second != self.second {
            (self.second, self.count) = (second, 0);
        }
        self.count = self.count.saturating_add(1);
        self.count
    }
}

/// The last lines of one page.
#[derive(Debug, Default)]
pub struct Console {
    lines: VecDeque<ConsoleLine>,
    bytes: usize,
    /// How many lines went before the ones kept.
    left_out: u64,
}

impl Console {
    pub fn keep(&mut self, line: ConsoleLine) {
        self.bytes += line.bytes();
        self.lines.push_back(line);
        while self.lines.len() > LINES_MAX || self.bytes > BYTES_MAX {
            let Some(old) = self.lines.pop_front() else {
                break;
            };
            self.bytes -= old.bytes();
            self.left_out += 1;
        }
    }

    pub fn lines(&self) -> impl Iterator<Item = &ConsoleLine> {
        self.lines.iter()
    }

    pub fn left_out(&self) -> u64 {
        self.left_out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: String) -> ConsoleLine {
        ConsoleLine::new(Level::Log, text, None, None)
    }

    #[test]
    fn the_last_two_hundred_lines_are_kept() {
        let mut console = Console::default();
        for n in 0..300 {
            console.keep(line(n.to_string()));
        }
        assert_eq!(console.lines().count(), LINES_MAX);
        assert_eq!(console.lines().last().unwrap().text, "299");
    }

    #[test]
    fn long_lines_are_cut_and_the_oldest_go() {
        let mut console = Console::default();
        for _ in 0..40 {
            console.keep(line("ü".repeat(5_000)));
        }
        let texts: Vec<usize> = console.lines().map(|l| l.text.len()).collect();
        assert!(texts.iter().all(|len| *len <= LINE_MAX_BYTES));
        assert!(texts.iter().sum::<usize>() <= BYTES_MAX);
        assert_eq!(cut("abc".to_owned(), 3), "abc");
        assert_eq!(cut("abcd".to_owned(), 4), "abcd");
        assert_eq!(cut("üüü".to_owned(), 5), "ü…");
        assert_eq!(cut("üüü".to_owned(), 4), "…");
    }
}
