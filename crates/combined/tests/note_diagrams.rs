//! The Mermaid blocks of a Markdown document, their limits and their messages. The limits and the
//! messages are shared with the app, in `app/web/test/fixtures/note-diagram-limits.json`.

use combined::core::{
    mermaid_blocks, one_line_message, BLOCK_SOURCE_REFUSED, DIAGRAMS_REFUSED, NOTE_DIAGRAM_LIMITS,
    NOTE_SOURCE_REFUSED, NOTE_SVG_REFUSED,
};
use serde_json::Value;

fn shared() -> Value {
    serde_json::from_str(include_str!(
        "../../../app/web/test/fixtures/note-diagram-limits.json"
    ))
    .unwrap()
}

fn found(text: &str) -> Vec<(usize, String)> {
    mermaid_blocks(text, || true)
        .unwrap()
        .blocks
        .into_iter()
        .map(|block| (block.line, block.source))
        .collect()
}

fn block(line: usize, source: &str) -> (usize, String) {
    (line, source.to_owned())
}

#[test]
fn the_limits_are_the_apps() {
    let shared = shared();
    let ours = NOTE_DIAGRAM_LIMITS;
    assert_eq!(
        shared["limits"],
        serde_json::json!({
            "sourceBytes": ours.block.source_bytes,
            "edges": ours.block.edges,
            "svgCharacters": ours.block.svg_chars,
            "diagrams": ours.diagrams,
            "documentSourceBytes": ours.source_bytes,
            "documentSvgCharacters": ours.svg_chars,
        })
    );
    assert_eq!(
        shared["notDrawn"],
        serde_json::json!({
            "sourceBytes": BLOCK_SOURCE_REFUSED,
            "diagrams": DIAGRAMS_REFUSED,
            "documentSourceBytes": NOTE_SOURCE_REFUSED,
            "documentSvgCharacters": NOTE_SVG_REFUSED,
        })
    );
}

#[test]
fn a_message_is_one_line_without_the_blocks_own() {
    for case in shared()["messages"].as_array().unwrap() {
        let shown = one_line_message(case["message"].as_str().unwrap());
        assert_eq!(shown, case["shown"].as_str().unwrap(), "{}", case["name"]);
    }
}

#[test]
fn a_block_is_found_by_its_language() {
    let text =
        "# Plan\n\n```mermaid\npie\n```\n~~~ Mermaid x\na\n~~~\n```mermaids\nb\n```\n```\nc\n```\n";
    assert_eq!(found(text), [block(3, "pie\n"), block(6, "a\n")]);
    assert_eq!(found("no diagram"), []);
    assert_eq!(found(""), []);
}

#[test]
fn a_fence_ends_only_at_one_of_its_kind_and_length() {
    let text = "````mermaid\na\n```\n~~~~\n```` x\n  `````  \n```mermaid\nb\n    ```\n```";
    assert_eq!(
        found(text),
        [block(1, "a\n```\n~~~~\n```` x\n"), block(7, "b\n    ```\n")]
    );
}

#[test]
fn a_fence_in_another_fence_or_in_indented_code_is_text() {
    let text = "````markdown\n```mermaid\na\n```\n````\n\n    ```mermaid\n    b\n    ```\n``` mermaid `x`\n";
    assert_eq!(found(text), []);
    assert_eq!(
        found("~~~\n```mermaid\n~~~\n```mermaid\nc\n```"),
        [block(4, "c\n")]
    );
}

#[test]
fn an_unclosed_block_runs_to_the_end() {
    assert_eq!(found("x\n```mermaid\na\n\n b"), [block(2, "a\n\n b\n")]);
    assert_eq!(found("```mermaid"), [block(1, "")]);
}

#[test]
fn line_breaks_of_every_kind_count_once() {
    assert_eq!(
        found("one\r\n\r\n```mermaid\r\na\r\nb\r\n```\r\n"),
        [block(3, "a\nb\n")]
    );
    assert_eq!(found("one\r```mermaid\ra\r```"), [block(2, "a\n")]);
}

#[test]
fn a_block_in_a_list_or_a_quote_loses_their_marks() {
    let text = "- one\n\n  ```mermaid\n  a\n    b\n\n  c\n  ```\n10. ```mermaid\n    d\n    ```\n> > ```mermaid\n> > e\n>>  f\n> > ```\n> - ```mermaid\n>   g\n>   ```\n";
    assert_eq!(
        found(text),
        [
            block(3, "a\n  b\n\nc\n"),
            block(9, "d\n"),
            block(12, "e\n f\n"),
            block(16, "g\n")
        ]
    );
}

#[test]
fn a_block_ends_with_the_list_or_quote_it_is_in() {
    let text = "> ```mermaid\n> a\n```mermaid\nb\n```\n- ```mermaid\n  c\nout\n```mermaid\nd\n```";
    assert_eq!(
        found(text),
        [
            block(1, "a\n"),
            block(3, "b\n"),
            block(6, "c\n"),
            block(9, "d\n")
        ]
    );
}

#[test]
fn tabs_and_the_fences_own_indent_are_taken_off() {
    assert_eq!(
        found("-\t```mermaid\n\ta\n\t\tb\n\t```\n  ```mermaid\n   c\n d\n  ```"),
        [block(1, "a\n\tb\n"), block(5, " c\nd\n")]
    );
    // Half a tab is left as spaces.
    assert_eq!(found("> ```mermaid\n>\ta\n> ```"), [block(1, "  a\n")]);
}

fn filled(size: usize, head: &str, unit: &str) -> String {
    let mut text = format!("mermaid\n{head}");
    text.push_str(&unit.repeat(size.saturating_sub(text.len()) / unit.len()));
    text
}

/// The documents that cost the scanner most, each of about `size` bytes.
fn worst(size: usize) -> Vec<(&'static str, String)> {
    let items = "- ".repeat(100);
    let quoted_items = "> - ".repeat(50);
    let half = size / 2;
    let marks = "- ".repeat(half / 2);
    let spaces = " ".repeat(half);
    let of = |head: &str, unit: &str| filled(size, head, unit);
    vec![
        // Every blank line goes into every open list, and here both grow with the document.
        ("marks, then blank lines", of(&format!("{marks}x\n"), "\n")),
        ("marks, then spaces", of(&format!("{marks}x\n"), " ")),
        ("blank lines under lists", of(&format!("{items}x\n"), "\n")),
        (
            "blank lines under lists and quotes",
            of(&format!("{quoted_items}x\n"), ">\n"),
        ),
        // A long run of white space that every open list asks about.
        (
            "spaces under lists",
            of(&format!("{items}x\n"), &" ".repeat(512)),
        ),
        ("one long line of spaces", of(&items, " ")),
        ("one long line of tabs", of(&items, "\t")),
        (
            "spaces before the text",
            of(&format!("{items}x\n{spaces}"), "y"),
        ),
        ("marks without end", of("", "- ")),
        ("quotes without end", of("", ">")),
        ("numbers without end", of("", "1. ")),
        ("digits", of("", "1")),
        ("every line a list", of("", &format!("{items}\n"))),
        ("fences", of("", "```mermaid\n```\n")),
        (
            "an unclosed fence in lists",
            of(&format!("{items}```mermaid\n"), "\n"),
        ),
        ("backticks", of("", "`")),
        ("line breaks", of("", "\r\n")),
    ]
}

#[test]
fn the_scan_of_the_worst_documents_takes_steps_in_proportion_to_their_length() {
    let steps = |text: &str| mermaid_blocks(text, || true).unwrap().steps;
    let size = 8 * 1024;
    for ((name, small), (_, large)) in worst(size).into_iter().zip(worst(2 * size)) {
        let (once, twice) = (steps(&small), steps(&large));
        // Twice as long is about twice the steps; quadratic would be four times.
        assert!(twice * 10 <= once * 22, "{name}: {once} then {twice} steps");
        // A line of one byte can go into all of the 100 it may be nested in.
        assert!(twice <= 101 * large.len() as u64, "{name}: {twice} steps");
    }
}

#[test]
fn past_the_nesting_limit_a_mark_is_text() {
    let fence = |marks: usize| {
        let text = format!("{}```mermaid\n", "> ".repeat(marks));
        found(&text).len()
    };
    assert_eq!((fence(100), fence(101)), (1, 0));
}

#[test]
fn a_document_without_the_word_is_not_scanned() {
    let text = "- - - x\n".repeat(10_000);
    let scan = mermaid_blocks(&text, || panic!("not scanned")).unwrap();
    assert_eq!((scan.blocks.len(), scan.steps), (0, 0));
}

#[test]
fn a_scan_stops_when_told_to() {
    let text = "```mermaid\n```\n".repeat(2_000);
    let mut looks = 0;
    let scan = mermaid_blocks(&text, || {
        looks += 1;
        looks < 2
    });
    assert_eq!((scan, looks), (None, 2));
}
