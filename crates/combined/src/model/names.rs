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
fn is_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use combine_protocol::TermId;

    use super::*;
    use crate::model::{TermGroup, TermState};

    #[test]
    fn terminal_name_uses_the_first_usable_source() {
        let mut info = TermInfo {
            id: TermId("hc:t7".into()),
            cwd: String::new(),
            argv: vec!["/bin/zsh".into()],
            state: TermState::Running,
            labels: BTreeMap::from([(NAME_LABEL.into(), "  Build \u{202e}\n here ".into())]),
            cols: 80,
            rows: 24,
            title: Some("transient title".into()),
            agent: None,
            foreground_cwd: None,
            group: Some(TermGroup {
                key: "space".into(),
                space_name: Some("project".into()),
                tab_name: Some("Group tab".into()),
            }),
        };
        assert_eq!(terminal_name(&info), "Build here");
        info.labels
            .insert(NAME_LABEL.into(), "a".repeat(NAME_LABEL_MAX_BYTES + 1));
        assert_eq!(terminal_name(&info), "Group tab");
        info.labels.insert(NAME_LABEL.into(), "\t\u{2066}".into());
        info.group.as_mut().unwrap().tab_name = Some(" \n ".into());
        assert_eq!(terminal_name(&info), "zsh");
        info.labels.clear();
        info.argv.clear();
        assert_eq!(terminal_name(&info), "hc:t7");
    }
}
