//! Display trim for daemon text and ssh stderr.
//!
//! Only external text goes through [`display_text`]; Combine's own messages are published whole.

pub const DISPLAY_TEXT_MAX_CHARS: usize = 256;
/// The most chars of a panel error's message, the mark included, as the web's header shows: a
/// message of at most 400 chars crosses whole, and a longer one is cut to 399 and the mark. A
/// plugin panel's message carries the daemon's summary with the loader's first error, at most
/// about 335 chars, which crosses whole.
pub const PANEL_ERROR_MAX_CHARS: usize = 400;
pub const TRUNCATION_MARK: char = '\u{2026}';
pub const EMPTY_TEXT: &str = "(no message)";

fn is_separator(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// True when every char is a separator, so the text shows as nothing.
pub fn is_blank(s: &str) -> bool {
    s.chars().all(is_separator)
}

/// Makes external text safe to show on one line.
///
/// Streams over the input and stops as soon as the limit is reached, so a huge input costs
/// at most `DISPLAY_TEXT_MAX_CHARS` chars of work after the cut. Each run of separators
/// becomes one space, leading and trailing runs vanish, and a cut ends in
/// [`TRUNCATION_MARK`], so the result is at most 257 chars. An empty result is
/// [`EMPTY_TEXT`]. Applying it to its own output changes nothing.
///
/// ```text
/// display_text("ab\n\n\tcd")  ==  "ab cd"
/// ```
pub fn display_text(raw: &str) -> String {
    display_text_within(raw, DISPLAY_TEXT_MAX_CHARS, DISPLAY_TEXT_MAX_CHARS)
}

/// [`display_text`] for a panel error's message: the same separators and [`EMPTY_TEXT`] for
/// nothing, but [`PANEL_ERROR_MAX_CHARS`] bounds the result with its mark. Room for the mark is
/// taken only when the text is longer than that, so a message of exactly 400 chars stays whole.
pub fn panel_error_text(raw: &str) -> String {
    display_text_within(raw, PANEL_ERROR_MAX_CHARS, PANEL_ERROR_MAX_CHARS - 1)
}

/// [`display_text`] without a cut, for text whose sender already bounds it.
pub fn whole_text(raw: &str) -> String {
    display_text_within(raw, usize::MAX, usize::MAX)
}

/// Text of several lines, with its line breaks, tabs and spaces: every other separator is a space.
pub fn lines_text(raw: &str) -> String {
    let safe = |c| match c {
        '\n' | '\t' => c,
        c if is_separator(c) => ' ',
        c => c,
    };
    raw.chars().map(safe).collect()
}

/// Text of at most `max_chars` is kept whole; longer text is cut to `cut_chars`, any trailing
/// space dropped, and ends in [`TRUNCATION_MARK`].
fn display_text_within(raw: &str, max_chars: usize, cut_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut pending_space = false;
    let mut truncated = false;
    for c in raw.chars() {
        if is_separator(c) {
            pending_space = count > 0;
            continue;
        }
        let needed = 1 + usize::from(pending_space);
        if count + needed > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(c);
        count += needed;
    }
    if truncated {
        if let Some((end, _)) = out.char_indices().nth(cut_chars) {
            out.truncate(end);
        }
        out.truncate(out.trim_end_matches(' ').len());
        out.push(TRUNCATION_MARK);
    }
    if out.is_empty() {
        EMPTY_TEXT.to_string()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_one_mebibyte_text_to_limit_with_mark() {
        let out = display_text(&"x".repeat(1 << 20));
        assert_eq!(out, format!("{}\u{2026}", "x".repeat(256)));
        assert_eq!(out.chars().count(), 257);
    }

    #[test]
    fn strips_controls_and_collapses_whitespace() {
        assert_eq!(display_text("ab\n\n\tcd\u{1b}[0m  "), "ab cd [0m");
    }

    #[test]
    fn strips_bidi_controls() {
        let raw = "a\u{061C}b\u{200E}c\u{200F}d\u{202A}e\u{202E}f\u{2066}g\u{2069}h";
        assert_eq!(display_text(raw), "a b c d e f g h");
        assert_eq!(display_text("\u{202D}\u{2067}"), EMPTY_TEXT);
    }

    #[test]
    fn short_text_unchanged() {
        assert_eq!(display_text("connection closed"), "connection closed");
    }

    #[test]
    fn empty_becomes_placeholder() {
        assert_eq!(display_text(""), EMPTY_TEXT);
        assert_eq!(display_text(" \n\t\u{1b}"), EMPTY_TEXT);
    }

    #[test]
    fn is_idempotent() {
        let inputs = [
            "x".repeat(1 << 20),
            format!("{} {}", "y".repeat(255), "z".repeat(10)),
            "ab\n\n\tcd\u{1b}[0m  ".to_string(),
            String::new(),
        ];
        for raw in &inputs {
            let once = display_text(raw);
            assert_eq!(display_text(&once), once);
        }
    }

    #[test]
    fn panel_error_of_exactly_400_chars_stays_whole() {
        let raw = "x".repeat(PANEL_ERROR_MAX_CHARS);
        assert_eq!(panel_error_text(&raw), raw);
        let spaced = format!("{} {}", "a".repeat(200), "b".repeat(199));
        assert_eq!(panel_error_text(&format!("  {spaced}\n")), spaced);
    }

    #[test]
    fn panel_error_of_401_chars_is_cut_to_399_and_the_mark() {
        let out = panel_error_text(&"x".repeat(PANEL_ERROR_MAX_CHARS + 1));
        assert_eq!(out, format!("{}\u{2026}", "x".repeat(399)));
        assert_eq!(out.chars().count(), 400);
        // A cut that lands on a collapsed space drops it before the mark, as the web does.
        let out = panel_error_text(&format!("{} {}", "a".repeat(398), "b".repeat(10)));
        assert_eq!(out, format!("{}\u{2026}", "a".repeat(398)));
        assert_eq!(panel_error_text(&out), out);
    }

    #[test]
    fn whole_text_is_cleaned_and_never_cut() {
        let long = "x".repeat(DISPLAY_TEXT_MAX_CHARS + 1);
        assert_eq!(
            whole_text(&format!(" {long}\n\u{202E}y")),
            format!("{long} y")
        );
        assert_eq!(whole_text("\u{2067}\n"), EMPTY_TEXT);
    }

    #[test]
    fn lines_text_keeps_lines_and_cleans_the_rest() {
        assert_eq!(
            lines_text("One?\n\n\t- a  b\r\n\u{202E}c\u{1b}[0m\u{2028}"),
            "One?\n\n\t- a  b \n c [0m "
        );
    }

    #[test]
    fn is_blank_cases() {
        assert!(is_blank(""));
        assert!(is_blank(" \n\t\u{1b}\u{200E}"));
        assert!(!is_blank(" a "));
        assert!(!is_blank(EMPTY_TEXT));
    }
}
