//! `cursor_row`: where the cursor is, from the first paint of a viewer that only watches.
//!
//! No call of the core gives the cursor. A paint does (herdr-core 0.1.23): `CAN`, a soft reset, the
//! modes, home, the screen's rows separated by CR LF (each row of a wrapped line too), the cursor's
//! position, what the program has set besides, and the title. Then `ESC [ ? 9001 h` or `l`, which
//! the core writes once per paint, so it ends what is read here. A full-screen program's screen
//! comes after the main one, which a second soft reset ends.
//!
//! Only what the core is known to write is read. Anything else could move the cursor or the rows,
//! so a paint with it is refused.

use std::time::Duration;

use combine_protocol::{Display, TermId};

use super::frame::{self, Kind};
use super::pair::{self, Halves, OpenError, OpenParams};
use super::Env;
use crate::ports::{BackendError, BackendResult, CursorRow};

/// The longest a look takes, connecting included.
const LOOK_TIMEOUT: Duration = Duration::from_secs(2);

/// The most of a paint that is kept: two screens of 300 by 100 cells, each cell in colours of its
/// own, take less.
const MAX_PAINT: usize = 4 << 20;

const PAINT_ENDS: [&[u8]; 2] = [b"\x1b[?9001h", b"\x1b[?9001l"];

/// The row the cursor of `address` is on, or `None` when it is hidden.
pub(super) async fn cursor_row(
    env: &Env,
    address: &str,
    id: &TermId,
) -> BackendResult<Option<CursorRow>> {
    let failed = |why: &str| BackendError::Failed(why.to_string());
    let paint = tokio::time::timeout(LOOK_TIMEOUT, first_paint(env, address, id))
        .await
        .map_err(|_| failed("the core sent no whole paint in time"))??;
    parse(&paint).ok_or_else(|| failed("the core sent a paint Combine can't read"))
}

async fn first_paint(env: &Env, address: &str, id: &TermId) -> BackendResult<Vec<u8>> {
    // A viewer that only watches sizes nothing and answers no colour query.
    let display = Display {
        foreground: String::new(),
        background: String::new(),
        cursor_color: String::new(),
        cell_width: 0,
        cell_height: 0,
    };
    let params = OpenParams {
        address,
        size: (80, 24),
        display: &display,
        history: 0,
        resumed: false,
        watch_only: true,
    };
    let mut halves = pair::open(env, &params)
        .await
        .map_err(|error| match error {
            OpenError::Finished | OpenError::NotFound => BackendError::UnknownTerminal(id.clone()),
            OpenError::Failed(error) => error,
        })?;
    let paint = read_paint(&mut halves).await;
    halves.close();
    paint.ok_or_else(|| BackendError::Failed("the core sent no whole paint".to_string()))
}

async fn read_paint(halves: &mut Halves) -> Option<Vec<u8>> {
    let mut prefetched = std::mem::take(&mut halves.prefetched).into_iter();
    let display = &mut halves.display;
    let mut paint = Vec::new();
    loop {
        let next = match prefetched.next() {
            Some(frame) => frame,
            None => display.frames.recv().await?,
        };
        if next.channel != display.channel {
            continue;
        }
        match next.kind {
            Kind::Data => {
                if add(&mut paint, &next.payload)? {
                    return Some(paint);
                }
                // A paint of a large screen is longer than a stream's first allowance.
                let bytes = u32::try_from(next.payload.len()).unwrap_or(u32::MAX);
                let writer = display.connection.sender()?;
                writer
                    .send(frame::credit(display.channel, bytes))
                    .await
                    .ok()?;
            }
            Kind::Close => return None,
            _ => {}
        }
    }
}

/// Adds what came to a paint. Whether the paint is whole, or `None` when it is too long: only the
/// bytes up to its end count, as live output can follow in the same frame.
fn add(paint: &mut Vec<u8>, bytes: &[u8]) -> Option<bool> {
    let len = PAINT_ENDS[0].len();
    let from = paint.len().saturating_sub(len - 1);
    paint.extend_from_slice(bytes);
    let end = paint[from..]
        .windows(len)
        .position(|at| PAINT_ENDS.contains(&at))
        .map(|at| from + at + len);
    (end.unwrap_or(paint.len()) <= MAX_PAINT).then_some(end.is_some())
}

/// The cursor's row in a paint, `Some(None)` when the cursor is hidden, or `None` when these
/// bytes aren't a whole paint as the core writes it.
fn parse(paint: &[u8]) -> Option<Option<CursorRow>> {
    let mut rest = paint;
    let mut screen = Screen::default();
    while let Some(&first) = rest.first() {
        if first == 0x1b {
            let (sequence, after) = rest.split_at(sequence_len(rest)?);
            if PAINT_ENDS.contains(&sequence) {
                return screen.cursor_row();
            }
            screen.sequence(sequence)?;
            rest = after;
            continue;
        }
        let end = rest.iter().position(|b| *b == 0x1b).unwrap_or(rest.len());
        let (text, after) = rest.split_at(end);
        screen.text(std::str::from_utf8(text).ok()?)?;
        rest = after;
    }
    None
}

/// The screen a paint has drawn so far.
#[derive(Default)]
struct Screen {
    /// A soft reset came first.
    reset: bool,
    /// The cursor is at the top left, where the rows start.
    homed: bool,
    /// The characters of each row, and whether each is dim.
    rows: Vec<Vec<(char, bool)>>,
    dim: bool,
    hidden: bool,
    /// The cursor's row and column, from 0, once the rows are written.
    cursor: Option<(u16, u16)>,
    /// Positions count from a scrolling region, not from the top left.
    confined: bool,
}

impl Screen {
    fn text(&mut self, text: &str) -> Option<()> {
        let mut chars = text.chars();
        while let Some(char) = chars.next() {
            match char {
                // Before a paint, and a charset at its end.
                '\x18' | '\x0e' => {}
                '\r' if chars.next() == Some('\n') && self.cursor.is_none() && self.homed => {
                    if self.rows.is_empty() {
                        self.rows.push(Vec::new());
                    }
                    self.rows.push(Vec::new());
                }
                _ if char.is_control() || !self.homed => return None,
                // A cursor waiting at the right edge is set by writing its cell again.
                _ if self.cursor.is_some() => {}
                _ => {
                    if self.rows.is_empty() {
                        self.rows.push(Vec::new());
                    }
                    self.rows.last_mut()?.push((char, self.dim));
                }
            }
        }
        Some(())
    }

    /// Takes a whole escape sequence, or `None` for one a paint isn't known to have there.
    fn sequence(&mut self, sequence: &[u8]) -> Option<()> {
        let untouched = self.rows.is_empty() && self.cursor.is_none();
        match sequence.get(1)? {
            b'[' => {}
            // Titles, colours, links and images.
            b']' | b'P' | b'_' | b'^' | b'X' => return Some(()),
            // A tab stop, and the charsets.
            b'H' | b'(' | b')' | b'*' | b'+' | b'n' | b'o' | b'~' | b'|' => return Some(()),
            _ => return None,
        }
        let (last, body) = sequence[2..].split_last()?;
        let body = std::str::from_utf8(body).ok()?;
        match (last, body) {
            (b'p', "!") => {
                *self = Screen {
                    reset: true,
                    ..Screen::default()
                }
            }
            (b'm', _) if !body.starts_with('>') => self.dim = dim_after(body, self.dim),
            (b'm', _) => {}
            (b'h' | b'l', _) => {
                let on = *last == b'h';
                for mode in body.strip_prefix('?').unwrap_or_default().split(';') {
                    match mode {
                        "25" => self.hidden = !on,
                        "6" | "69" => self.confined |= on,
                        _ => {}
                    }
                }
            }
            (b'r' | b's', _) => self.confined = true,
            (b'H', "") if untouched => self.homed = self.reset,
            (b'H', _) if self.homed && self.cursor.is_none() => {
                let (row, column) = body.split_once(';')?;
                let from_zero = |n: &str| n.parse::<u16>().ok()?.checked_sub(1);
                self.cursor = Some((from_zero(row)?, from_zero(column)?));
            }
            // To set a tab stop.
            (b'G', _) if untouched => self.homed = false,
            (b'J', _) if untouched => {}
            // Tab stops cleared, the keyboard's mode and protected cells.
            (b'g', _) | (b'q', "1\"") => {}
            (b'u', _) if body.starts_with('=') => {}
            _ => return None,
        }
        Some(())
    }

    fn cursor_row(&self) -> Option<Option<CursorRow>> {
        let (row, column) = self.cursor?;
        if self.hidden {
            return Some(None);
        }
        if self.confined {
            return None;
        }
        let row = usize::from(row);
        let text = |row: &Vec<(char, bool)>| row.iter().map(|(char, _)| *char).collect::<String>();
        // Blank rows at the end may be missing.
        let own = self.rows.get(row).cloned().unwrap_or_default();
        let dim: String = own.iter().filter(|at| at.1).map(|at| at.0).collect();
        let above = self.rows[..row.min(self.rows.len())]
            .iter()
            .rev()
            .map(text)
            .find(|text| !text.trim().is_empty())
            .unwrap_or_default();
        Some(Some(CursorRow {
            column,
            text: text(&own).trim_end().to_string(),
            dim: dim.trim_end().to_string(),
            above: above.trim().to_string(),
        }))
    }
}

/// Whether text is dim after `ESC [ <attributes> m`.
fn dim_after(attributes: &str, mut dim: bool) -> bool {
    let mut attributes = attributes.split(';');
    while let Some(attribute) = attributes.next() {
        match attribute {
            "" | "0" | "22" => dim = false,
            "2" => dim = true,
            // A colour's own numbers are no attributes.
            "38" | "48" | "58" => {
                let numbers = match attributes.next() {
                    Some("2") => 3,
                    Some("5") => 1,
                    _ => 0,
                };
                for _ in 0..numbers {
                    attributes.next();
                }
            }
            _ => {}
        }
    }
    dim
}

/// The length of the escape sequence `bytes` starts with, or `None` when it isn't whole.
fn sequence_len(bytes: &[u8]) -> Option<usize> {
    match bytes.get(1)? {
        b'[' => {
            let last = bytes[2..].iter().position(|b| (0x40..=0x7e).contains(b))?;
            Some(last + 3)
        }
        b']' | b'P' | b'_' | b'^' | b'X' => {
            let last = 2 + bytes[2..].iter().position(|b| matches!(b, 0x07 | 0x1b))?;
            if bytes[last] == 0x07 {
                return Some(last + 1);
            }
            (bytes.get(last + 1) == Some(&b'\\')).then_some(last + 2)
        }
        // A charset is named in one more byte.
        b'(' | b')' | b'*' | b'+' => bytes.get(2).map(|_| 3),
        _ => Some(2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: &str = "\x18\x1b[!p\x1b[?2004l\x1b[?1049l\x1b[H\x1b[2J";
    const END: &str = "\x1b[0m\x1b[=5;1u\x1b]2;a title\x1b\\\x1b[?9001l\x1b]7501;state=idle\x1b\\";

    fn seen(column: u16, text: &str, dim: &str, above: &str) -> Option<Option<CursorRow>> {
        Some(Some(CursorRow {
            column,
            text: text.to_string(),
            dim: dim.to_string(),
            above: above.to_string(),
        }))
    }

    fn row(column: u16, text: &str) -> Option<Option<CursorRow>> {
        seen(column, text, "", "")
    }

    #[test]
    fn the_cursor_row_is_read_from_a_paint() {
        let screen = "\x1b[1G\x1bH\x1b[Hone\r\n\r\n\x1b[1m› \x1b[0m\x1b[2mtype here\x1b[0m   \r\nfoot\x1b[3;3H";
        let paint = format!("{START}{screen}{END}");
        assert_eq!(
            parse(paint.as_bytes()),
            seen(2, "› type here", "type here", "one")
        );
    }

    #[test]
    fn a_full_screen_program_is_read_from_its_own_screen() {
        let main = "\x1b[Hshell\x1b[1;2H\x1b[0m\x1b]2;a title\x1b\\";
        let own = "\x1b[?1049h\x1b[!p\x1b[H› own\r\nfoot\x1b[1;3H";
        let paint = format!("{START}{main}{own}{END}");
        assert_eq!(parse(paint.as_bytes()), row(2, "› own"));
        // The main screen's hidden cursor says nothing about the program's.
        let paint = format!("{START}\x1b[?25l{main}{own}{END}");
        assert_eq!(parse(paint.as_bytes()), row(2, "› own"));
    }

    #[test]
    fn a_hidden_cursor_has_no_row() {
        let paint = format!("{START}\x1b[?25l\x1b[H› type here\x1b[1;3H{END}");
        assert_eq!(parse(paint.as_bytes()), Some(None));
    }

    #[test]
    fn the_pending_cell_after_the_position_is_no_part_of_the_row() {
        let paint = format!("{START}\x1b[Hab\x1b[1;2H\x1b[2mb\x1b[0m{END}");
        assert_eq!(parse(paint.as_bytes()), row(1, "ab"));
    }

    #[test]
    fn a_row_that_was_not_painted_is_empty() {
        let paint = format!("{START}\x1b[Hone\x1b[9;1H{END}");
        assert_eq!(parse(paint.as_bytes()), seen(0, "", "", "one"));
    }

    #[test]
    fn bytes_that_are_no_whole_paint_are_refused() {
        for paint in [
            String::new(),
            format!("{START}\x1b[Hone\x1b[1;1H"),
            format!("{START}\x1b[Hone{END}"),
            format!("\x1b[Hone\x1b[1;1H{END}"),
        ] {
            assert_eq!(parse(paint.as_bytes()), None, "{paint:?}");
        }
    }

    /// Codex 0.179.0's empty box as a paint of herdr-core 0.1.23 has it, then a draft of the same
    /// words, and an image attached above the empty box.
    #[test]
    fn what_is_dim_and_what_is_above_are_told() {
        let colour = "\x1b[38;2;255;255;255m\x1b[48;2;65;69;76m";
        let words = "Ask Codex to do anything";
        let start = format!("{START}\x1b[H\x1b[0m  \x1b[36m[Image #1]\x1b[0m  \r\n   \r\n");
        let prompt = format!("\x1b[0m\x1b[1m{colour}›\x1b[0m{colour} \x1b[0m");
        let text = format!("› {words}");
        for (style, dim) in [
            (format!("\x1b[2m{colour}"), words),
            ("\x1b[1;2;38;5;0m".to_string(), words),
            (colour.to_string(), ""),
            ("\x1b[2m\x1b[22m".to_string(), ""),
            ("\x1b[38;5;2m\x1b[48;2;2;2;2m\x1b[4:2m".to_string(), ""),
        ] {
            let paint = format!("{start}{prompt}{style}{words}\x1b[0m   \r\n\x1b[3;3H{END}");
            assert_eq!(
                parse(paint.as_bytes()),
                seen(2, &text, dim, "[Image #1]"),
                "{style:?}"
            );
        }
    }

    /// A position counts from the region's top left then, and the rows don't.
    #[test]
    fn a_confined_cursor_is_refused() {
        let screen = "\x1b[H› type here\r\nother";
        for paint in [
            format!("{START}\x1b[?6h{screen}\x1b[1;3H\x1b[2;9r{END}"),
            format!("{START}{screen}\x1b[1;3H\x1b[2;9r{END}"),
            format!("{START}\x1b[?69h{screen}\x1b[1;3H\x1b[4;15s{END}"),
        ] {
            assert_eq!(parse(paint.as_bytes()), None, "{paint:?}");
        }
        // The main screen's says nothing about the program's own.
        let main = "\x1b[?6h\x1b[Hshell\x1b[1;2H\x1b[2;9r";
        let own = "\x1b[?1049h\x1b[!p\x1b[H› own\x1b[1;3H";
        let paint = format!("{START}{main}{own}{END}");
        assert_eq!(parse(paint.as_bytes()), row(2, "› own"));
    }

    #[test]
    fn what_a_paint_is_not_known_to_have_is_refused() {
        for odd in [
            "\x1b[A",
            "\x1b[2B",
            "\x1b[3G",
            "\x1b[5d",
            "\x1b[2;2f",
            "\x1b[1;1H",
            "\x1b[H",
            "\x1b[2J",
            "\x1b[K",
            "\x1b[u",
            "\x1b7",
            "\x1b8",
            "\x1bM",
            "\x1bc",
            "\x08",
            "\t",
            "\n",
            "\rx",
            "\u{85}",
        ] {
            let paint = format!("{START}\x1b[Hone{odd}\x1b[1;2H{END}");
            assert_eq!(parse(paint.as_bytes()), None, "{odd:?}");
        }
        // All that the core's formatter can write after the position.
        let after =
            "\x1b[0m\x1b]8;;a\x1b\\\x1b[1\"q\x1b[=5;1u\x1b(0\x0e\x1b~\x1b[>4;2m\x1b]7;a\x1b\\";
        let paint = format!("{START}\x1b[Hone\x1b[1;2H{after}{END}");
        assert_eq!(parse(paint.as_bytes()), row(1, "one"));
    }

    #[test]
    fn only_a_whole_end_ends_a_paint() {
        let paint = format!("{START}\x1b[Hone\x1b[1;1H");
        for cut in ["\x1b[?9001", "\x1b[?9001;1h", "\x1b[?900", "\x1b]2;a title"] {
            let paint = format!("{paint}{cut}");
            assert_eq!(add(&mut Vec::new(), paint.as_bytes()), Some(false));
            assert_eq!(parse(paint.as_bytes()), None, "{cut:?}");
        }
        for end in PAINT_ENDS {
            let paint = [paint.as_bytes(), end].concat();
            assert_eq!(add(&mut Vec::new(), &paint), Some(true));
            assert_eq!(parse(&paint), row(0, "one"));
        }
    }

    #[test]
    fn a_paint_is_counted_up_to_its_end() {
        let end = PAINT_ENDS[1];
        for (before, whole) in [
            (MAX_PAINT - end.len(), Some(true)),
            (MAX_PAINT - end.len() + 1, None),
        ] {
            // The end comes in two parts, and live output after it doesn't count.
            let mut paint = vec![b' '; before];
            assert_eq!(add(&mut paint, &end[..4]), Some(false));
            assert_eq!(
                add(&mut paint, &[&end[4..], b"live output"].concat()),
                whole
            );
        }
        assert_eq!(add(&mut vec![b' '; MAX_PAINT], b" "), None);
    }
}
