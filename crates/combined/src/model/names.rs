//! What clients call terminals and spaces. The names come from labels and from the group a
//! terminal manager put the terminal in, which any program on the host can set, so every name
//! is untrusted text made one plain line and cut to a bound.

use std::path::Path;

use super::TermInfo;

/// The most characters of a terminal's or a space's name, the cut mark included.
pub const NAME_MAX_CHARS: usize = 64;
/// The longest `name` label read; a longer one counts as absent.
pub const NAME_LABEL_MAX_BYTES: usize = 1024;
/// A terminal's own name.
pub const NAME_LABEL: &str = "name";
const CUT_MARK: char = '…';

/// A terminal's name: its `name` label, else its name in its group, else the file name of
/// `argv[0]`, else its ID. Each is made a plain name, and a blank one is skipped.
pub fn terminal_name(info: &TermInfo) -> String {
    info.labels
        .get(NAME_LABEL)
        .filter(|value| value.len() <= NAME_LABEL_MAX_BYTES)
        .map(|value| plain_name(value))
        .and_then(non_empty)
        .or_else(|| {
            info.group
                .as_ref()
                .and_then(|group| group.tab_name.as_deref())
                .map(plain_name)
                .and_then(non_empty)
        })
        .or_else(|| {
            info.argv
                .first()
                .and_then(|program| Path::new(program).file_name())
                .map(|file| plain_name(&file.to_string_lossy()))
                .and_then(non_empty)
        })
        .unwrap_or_else(|| plain_name(&info.id.0))
}

/// The name a terminal's group gives its space, made a plain name; `None` when it has no group
/// or the name is blank.
pub fn group_space_name(info: &TermInfo) -> Option<String> {
    info.group
        .as_ref()
        .and_then(|group| group.space_name.as_deref())
        .map(plain_name)
        .and_then(non_empty)
}

/// The last part of a folder path, made a plain name: `/` for a path with no part.
pub fn folder_name(path: &str) -> String {
    path.split('/')
        .rfind(|part| !part.is_empty())
        .map(plain_name)
        .and_then(non_empty)
        .unwrap_or_else(|| "/".to_string())
}

/// `text` as one plain line: control and bidirectional formatting characters made spaces, each
/// run of whitespace one space, both ends trimmed, and cut to [`NAME_MAX_CHARS`] characters,
/// the last of them `…` when it was cut.
pub fn plain_name(text: &str) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut pending_space = false;
    let mut cut = false;
    // Stops at the bound, so a long label costs at most a bound's worth of work past it.
    for c in text.chars() {
        if c.is_whitespace() || c.is_control() || is_bidi(c) {
            pending_space = count > 0;
            continue;
        }
        let needed = 1 + usize::from(pending_space);
        if count + needed > NAME_MAX_CHARS {
            cut = true;
            break;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(c);
        count += needed;
    }
    if cut {
        if let Some((end, _)) = out.char_indices().nth(NAME_MAX_CHARS - 1) {
            out.truncate(end);
        }
        out.truncate(out.trim_end().len());
        out.push(CUT_MARK);
    }
    out
}

fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// The bidirectional formatting characters a client turns into spaces before it shows daemon
/// text (Handshake).
pub(crate) fn is_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// A name as it is seen: without the characters that draw nothing. Two that are equal so can't be
/// told apart by a reader, whatever their text.
pub fn seen_name(name: &str) -> String {
    let drawn: String = name.chars().filter(|c| !draws_nothing(*c)).collect();
    plain_name(&drawn)
}

/// Unicode's default ignorable characters, and the braille pattern with no dots.
pub(crate) fn draws_nothing(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFF8}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}
