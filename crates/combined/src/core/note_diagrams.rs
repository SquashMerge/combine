//! The Mermaid blocks of a Markdown document, for the hints the panel tools answer with (SPEC.md,
//! Feedback): where they are, what the app draws of them, and Pele's message in one line. A line
//! scanner, not a Markdown parser: a rare mistake costs one wrong hint.

use crate::ports::BlockLimits;

/// What the app draws of one document. The app has the same numbers; both are checked against
/// `app/web/test/fixtures/note-diagram-limits.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoteDiagramLimits {
    pub block: BlockLimits,
    /// Blocks per document.
    pub diagrams: usize,
    /// Source of all blocks together, in bytes of UTF-8.
    pub source_bytes: usize,
    /// SVG of all drawings together, in UTF-16 code units.
    pub svg_chars: usize,
}

pub const NOTE_DIAGRAM_LIMITS: NoteDiagramLimits = NoteDiagramLimits {
    block: BlockLimits {
        source_bytes: 20_000,
        edges: 500,
        svg_chars: 500_000,
    },
    diagrams: 50,
    source_bytes: 100_000,
    svg_chars: 4_000_000,
};

pub const BLOCK_SOURCE_REFUSED: &str = "Not drawn: its source is more than 20,000 bytes";
pub const DIAGRAMS_REFUSED: &str = "Not drawn: this document has more than 50 diagrams";
pub const NOTE_SOURCE_REFUSED: &str =
    "Not drawn: this document's diagrams have more than 100,000 bytes of source";
pub const NOTE_SVG_REFUSED: &str =
    "Not drawn: this document's diagrams are more than 4,000,000 characters of SVG";

/// One fenced `mermaid` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MermaidBlock {
    /// The document's 1-based line of the opening fence. The source starts on the next one.
    pub line: usize,
    /// The block's text, without the marks of the lists and quotes around it.
    pub source: String,
}

/// The quotes and list items the scanner opens inside one another, as many as markdown-it nests.
/// A mark past it is text.
const NESTING_MAX: usize = 100;
/// The lines between two looks at whether the scan goes on.
const LINES_PER_LOOK: usize = 1024;

/// What a scan found, and what it took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MermaidScan {
    pub blocks: Vec<MermaidBlock>,
    /// The quotes and lists entered or opened and the characters of white space looked at, which
    /// stay in proportion to the document's length.
    pub steps: u64,
}

/// The fenced blocks of `text` whose language is `mermaid`, in any case. `None` when `go_on`,
/// asked now and then, said to stop.
pub fn mermaid_blocks(text: &str, mut go_on: impl FnMut() -> bool) -> Option<MermaidScan> {
    let mut steps = 0;
    let named = text
        .as_bytes()
        .windows(b"mermaid".len())
        .any(|word| word.eq_ignore_ascii_case(b"mermaid"));
    if !named {
        return Some(MermaidScan {
            blocks: Vec::new(),
            steps,
        });
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut blocks = Vec::new();
    let mut containers: Vec<Container> = Vec::new();
    let mut open: Option<Fence> = None;
    // The break at the end of the last line starts no line of its own.
    for (index, line) in text
        .strip_suffix('\n')
        .unwrap_or(&text)
        .split('\n')
        .enumerate()
    {
        if index % LINES_PER_LOOK == LINES_PER_LOOK - 1 && !go_on() {
            return None;
        }
        let mut rest = Cursor::new(line);
        let inside = containers
            .iter()
            .take_while(|container| rest.enter(container))
            .count();
        steps += inside as u64;
        if inside == containers.len() {
            if let Some(fence) = &mut open {
                if fence.closed_by(&mut rest) {
                    blocks.extend(open.take().and_then(|fence| fence.block));
                } else if let Some(block) = &mut fence.block {
                    rest.skip(fence.indent);
                    block.source.push_str(&rest.text());
                    block.source.push('\n');
                }
                steps += rest.looked;
                continue;
            }
        }
        // A line outside the list or quote a fence is in ends the fence.
        blocks.extend(open.take().and_then(|fence| fence.block));
        containers.truncate(inside);
        while containers.len() < NESTING_MAX {
            let Some(container) = rest.open_container() else {
                break;
            };
            containers.push(container);
            steps += 1;
        }
        open = Fence::opened_by(&mut rest, index + 1);
        steps += rest.looked;
    }
    blocks.extend(open.and_then(|fence| fence.block));
    Some(MermaidScan { blocks, steps })
}

/// What `message` of Pele says, without the line it counts from the block's start and the source
/// it quotes: both would disagree with the document's line.
pub fn one_line_message(message: &str) -> String {
    let lines: Vec<&str> = message.lines().map(str::trim).collect();
    let pointer = lines.iter().rposition(|line| {
        line.strip_suffix('^')
            .is_some_and(|dashes| dashes.chars().all(|c| c == '-'))
    });
    let words = |lines: &[&str]| {
        let filled: Vec<&str> = lines.iter().copied().filter(|l| !l.is_empty()).collect();
        filled.join(" ")
    };
    let Some(pointer) = pointer else {
        return words(&lines);
    };
    let after = words(&lines[pointer + 1..]);
    if !after.is_empty() {
        return after;
    }
    // `Lexical error on line 3. Unrecognized text.`
    let first = lines[0];
    match first.split_once(" on line ").and_then(|(_, rest)| {
        let said = rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ':');
        Some(said.trim()).filter(|said| !said.is_empty())
    }) {
        Some(said) => said.to_owned(),
        None => first.to_owned(),
    }
}

/// A quote or a list item that is open.
enum Container {
    Quote,
    /// Its text starts this many columns in.
    Item(usize),
}

struct Fence {
    mark: char,
    length: usize,
    indent: usize,
    /// `None` for another language, which only has to be skipped.
    block: Option<MermaidBlock>,
}

impl Fence {
    fn opened_by(rest: &mut Cursor<'_>, line: usize) -> Option<Fence> {
        let indent = rest.indent();
        let text = rest.text_start();
        let mark = text.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        let info = text.trim_start_matches(mark);
        let length = text.len() - info.len();
        if indent > 3 || length < 3 || (mark == '`' && info.contains('`')) {
            return None;
        }
        let language = info.split_whitespace().next().unwrap_or_default();
        Some(Fence {
            mark,
            length,
            indent,
            block: language
                .eq_ignore_ascii_case("mermaid")
                .then(|| MermaidBlock {
                    line,
                    source: String::new(),
                }),
        })
    }

    fn closed_by(&self, rest: &mut Cursor<'_>) -> bool {
        if rest.indent() > 3 {
            return false;
        }
        let text = rest.text_start().trim_end_matches([' ', '\t']);
        text.len() >= self.length && text.chars().all(|c| c == self.mark)
    }
}

/// The run of spaces and tabs at the cursor.
#[derive(Clone, Copy)]
struct White {
    /// The column it ends at.
    end: usize,
    bytes: usize,
}

/// What is left of a line. Columns count from the line's start, with a tab stop at every fourth.
struct Cursor<'a> {
    left: &'a str,
    column: usize,
    /// Columns still to use of a tab that is partly behind.
    spare: usize,
    /// The white space here, once it was looked for: every list and quote around a line asks, and
    /// a long run is read once.
    white: Option<White>,
    /// The characters of white space read.
    looked: u64,
}

impl<'a> Cursor<'a> {
    fn new(left: &'a str) -> Cursor<'a> {
        Cursor {
            left,
            column: 0,
            spare: 0,
            white: None,
            looked: 0,
        }
    }

    fn white(&mut self) -> White {
        if let Some(white) = self.white {
            return white;
        }
        let mut white = White {
            end: self.column + self.spare,
            bytes: 0,
        };
        for c in self.left.bytes() {
            match c {
                b' ' => white.end += 1,
                b'\t' => white.end += 4 - white.end % 4,
                _ => break,
            }
            white.bytes += 1;
        }
        self.looked += white.bytes as u64;
        self.white = Some(white);
        white
    }

    /// The columns of white space here.
    fn indent(&mut self) -> usize {
        self.white().end - self.column
    }

    /// What follows the white space.
    fn text_start(&mut self) -> &'a str {
        &self.left[self.white().bytes..]
    }

    fn is_blank(&mut self) -> bool {
        self.text_start().is_empty()
    }

    /// Goes on by at most `columns` of white space.
    fn skip(&mut self, columns: usize) {
        let end = self.column + columns.min(self.indent());
        while self.column < end {
            if self.spare == 0 {
                self.spare = match self.left.as_bytes()[0] {
                    b'\t' => 4 - self.column % 4,
                    _ => 1,
                };
                self.left = &self.left[1..];
                if let Some(white) = &mut self.white {
                    white.bytes -= 1;
                }
            }
            let used = self.spare.min(end - self.column);
            self.spare -= used;
            self.column += used;
        }
    }

    /// Goes on past `mark`, which is here behind white space.
    fn pass(&mut self, mark: usize) {
        let white = self.indent();
        self.skip(white);
        self.left = &self.left[mark..];
        self.column += mark;
        self.white = None;
    }

    fn text(&self) -> String {
        format!("{}{}", " ".repeat(self.spare), self.left)
    }

    fn at_quote(&mut self) -> bool {
        self.indent() <= 3 && self.text_start().starts_with('>')
    }

    /// Whether the line goes on in `container`; goes past its mark or its indent.
    fn enter(&mut self, container: &Container) -> bool {
        match container {
            Container::Quote => {
                let here = self.at_quote();
                if here {
                    self.pass(1);
                    self.skip(1);
                }
                here
            }
            Container::Item(columns) => {
                let here = self.is_blank() || self.indent() >= *columns;
                if here {
                    self.skip(*columns);
                }
                here
            }
        }
    }

    /// The quote or list item that starts here, past its mark.
    fn open_container(&mut self) -> Option<Container> {
        if self.at_quote() {
            self.enter(&Container::Quote);
            return Some(Container::Quote);
        }
        let before = self.indent();
        let text = self.text_start();
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        let mark = match (digits, text.as_bytes().get(digits)) {
            (0, Some(b'-' | b'+' | b'*')) => 1,
            (1..=9, Some(b'.' | b')')) => digits + 1,
            _ => return None,
        };
        if before > 3 || !matches!(text.as_bytes().get(mark), None | Some(b' ' | b'\t')) {
            return None;
        }
        self.pass(mark);
        // Text five or more columns after the mark is code in the item.
        let gap = match self.indent() {
            gap @ 1..=4 if !self.is_blank() => gap,
            _ => 1,
        };
        self.skip(gap);
        Some(Container::Item(before + mark + gap))
    }
}
