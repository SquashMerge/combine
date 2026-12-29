//! What a page said: its console, its errors and what was refused to it. A page can write
//! anything here, and any amount, so both are bounded before anything else of Combine sees it.
//!
//! A script put in before the page's own passes on what the page logs. The page can call its handler
//! too.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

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

/// The name of the message handler the script speaks to.
pub const HANDLER: &str = "combinePageConsole";
/// The most UTF-16 units of a message. The script's own are far shorter.
pub const MESSAGE_MAX: usize = 32 * 1024;

pub const CONSOLE_SCRIPT: &str = r#"(() => {
  const bridge = window.webkit.messageHandlers.combinePageConsole;
  const post = bridge.postMessage.bind(bridge);
  const { stringify } = JSON;
  // JSON writes half a character in a way that isn't read back.
  const whole = Function.prototype.call.bind(String.prototype.toWellFormed);
  const say = (level, text, source, line) => {
    try {
      post(stringify({
        level,
        text: whole(String(text).slice(0, 4096)),
        source: source ? whole(String(source).slice(0, 512)) : null,
        line: line > 0 ? line : null,
      }));
    } catch {}
  };
  const shown = (value) => {
    if (typeof value === "string") return value;
    if (value instanceof Error) {
      return value.stack ? `${value}\n${value.stack}` : String(value);
    }
    if (typeof value === "object" && value !== null) {
      try {
        const text = stringify(value);
        if (text !== undefined) return text;
      } catch {}
    }
    return String(value);
  };
  const levels = { debug: "debug", log: "log", info: "info", warn: "warn", error: "error" };
  for (const [name, level] of Object.entries(levels)) {
    const own = console[name].bind(console);
    console[name] = (...values) => {
      own(...values);
      let text = "";
      try {
        text = values.slice(0, 50).map(shown).join(" ");
      } catch {}
      say(level, text);
    };
  }
  addEventListener("error", (event) => {
    if (event.message) say("error", event.message, event.filename, event.lineno);
  });
  addEventListener("unhandledrejection", (event) => {
    let text = "";
    try {
      text = shown(event.reason);
    } catch {}
    say("error", `Unhandled rejection: ${text}`);
  });
  addEventListener("securitypolicyviolation", (event) => {
    const what = event.blockedURI || "something";
    say("refused", `The page may not reach ${what} (${event.effectiveDirective}).`,
      event.sourceFile, event.lineNumber);
  });
})();"#;

#[derive(Deserialize)]
struct Line {
    level: String,
    text: String,
    source: Option<String>,
    line: Option<u32>,
}

/// The line a message holds, or none for one the script didn't make.
pub fn line(message: &str) -> Option<ConsoleLine> {
    let line: Line = serde_json::from_str(message).ok()?;
    let level = match line.level.as_str() {
        "debug" => Level::Debug,
        "log" => Level::Log,
        "info" => Level::Info,
        "warn" => Level::Warn,
        "error" => Level::Error,
        "refused" => Level::Refused,
        _ => return None,
    };
    Some(ConsoleLine::new(level, line.text, line.source, line.line))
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
    #[test]
    fn only_the_scripts_own_messages_are_lines() {
        let said = r#"{"level":"warn","text":"a","source":"x.js","line":3}"#;
        let kept = ConsoleLine::new(
            Level::Warn,
            "a".to_owned(),
            Some("x.js".to_owned()),
            Some(3),
        );
        assert_eq!(super::line(said), Some(kept));
        let bare = r#"{"level":"refused","text":"a","source":null,"line":null}"#;
        assert_eq!(super::line(bare), Some(ConsoleLine::refused("a")));
        for odd in [
            "",
            "[]",
            r#"{"level":"shout","text":"a"}"#,
            r#"{"level":"log"}"#,
            r#"{"level":"log","text":7}"#,
            r#"{"level":"log","text":"a","line":-1}"#,
        ] {
            assert_eq!(super::line(odd), None, "{odd}");
        }
        assert!(CONSOLE_SCRIPT.contains(HANDLER));
    }
}
