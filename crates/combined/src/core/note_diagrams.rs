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

/// The fenced blocks of `text` whose language is `mermaid`, in any case.
pub fn mermaid_blocks(text: &str) -> Vec<MermaidBlock> {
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
        let mut rest = Cursor::new(line);
        let inside = containers
            .iter()
            .take_while(|container| rest.enter(container))
            .count();
        if inside == containers.len() {
            if let Some(fence) = &mut open {
                if fence.closed_by(&rest) {
                    blocks.extend(open.take().and_then(|fence| fence.block));
                } else if let Some(block) = &mut fence.block {
                    rest.skip(fence.indent);
                    block.source.push_str(&rest.text());
                    block.source.push('\n');
                }
                continue;
            }
        }
        // A line outside the list or quote a fence is in ends the fence.
        blocks.extend(open.take().and_then(|fence| fence.block));
        containers.truncate(inside);
        while let Some(container) = rest.open_container() {
            containers.push(container);
        }
        open = Fence::opened_by(&rest, index + 1);
    }
    blocks.extend(open.and_then(|fence| fence.block));
    blocks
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
    fn opened_by(rest: &Cursor<'_>, line: usize) -> Option<Fence> {
        let indent = rest.indent();
        let text = rest.left.trim_start_matches([' ', '\t']);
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

    fn closed_by(&self, rest: &Cursor<'_>) -> bool {
        let text = rest.left.trim_matches([' ', '\t']);
        rest.indent() <= 3 && text.len() >= self.length && text.chars().all(|c| c == self.mark)
    }
}

/// What is left of a line. Columns count from the line's start, with a tab stop at every fourth.
struct Cursor<'a> {
    left: &'a str,
    column: usize,
    /// Columns still to use of a tab that is partly behind.
    spare: usize,
}

impl<'a> Cursor<'a> {
    fn new(left: &'a str) -> Cursor<'a> {
        Cursor {
            left,
            column: 0,
            spare: 0,
        }
    }

    /// The columns of white space here.
    fn indent(&self) -> usize {
        let mut column = self.column + self.spare;
        for c in self.left.chars() {
            match c {
                ' ' => column += 1,
                '\t' => column += 4 - column % 4,
                _ => break,
            }
        }
        column - self.column
    }

    fn is_blank(&self) -> bool {
        self.left.chars().all(|c| matches!(c, ' ' | '\t'))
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
            }
            let used = self.spare.min(end - self.column);
            self.spare -= used;
            self.column += used;
        }
    }

    /// Goes on past `mark`, which is here behind white space.
    fn pass(&mut self, mark: usize) {
        self.skip(self.indent());
        self.left = &self.left[mark..];
        self.column += mark;
    }

    fn text(&self) -> String {
        format!("{}{}", " ".repeat(self.spare), self.left)
    }

    fn at_quote(&self) -> bool {
        self.indent() <= 3 && self.left.trim_start_matches([' ', '\t']).starts_with('>')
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
        let text = self.left.trim_start_matches([' ', '\t']);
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
