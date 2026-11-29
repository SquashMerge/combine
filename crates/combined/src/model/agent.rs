//! A terminal program's own report of what it is doing.

/// The most bytes of a status message, measured as its JSON encoding.
pub const MSG_MAX_BYTES: usize = 1024;
/// The most bytes of a status title.
pub const STATUS_TITLE_MAX_BYTES: usize = 256;
/// The most bytes of a terminal's title.
pub const TERMINAL_TITLE_MAX_BYTES: usize = 256;
/// The most bytes of a program's name.
pub const APP_MAX_BYTES: usize = 64;
/// The most bytes of a state word the program made up.
pub const WORD_MAX_BYTES: usize = 64;

/// What the program says it is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
    /// A word outside the five; the program's own word is in `AgentStatus::word`.
    Unknown,
}

/// Why a blocked program waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentKind {
    Permission,
    Question,
    Auth,
}

/// A program's self-reported status. Combine never infers it from output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentStatus {
    pub state: AgentState,
    /// The program's own word when `state` is `Unknown`, else `None`.
    pub word: Option<String>,
    pub kind: Option<AgentKind>,
    /// 0 to 100.
    pub progress: Option<u8>,
    pub msg: Option<String>,
    pub title: Option<String>,
    pub app: Option<String>,
    /// How many times the status has left `working`, as the backend counts.
    pub turn: u64,
    /// When the state word last changed, as the backend says, or `None`.
    pub changed_ms: Option<u64>,
}

/// The bytes between the quotes of `text` as a JSON string: U+0000 to U+001F cost 6 each, `"`
/// and `\` cost 2, any other character its UTF-8 length. An upper bound on what a JSON encoder
/// writes.
pub fn json_len(text: &str) -> usize {
    text.chars().map(char_json_len).sum()
}

fn char_json_len(c: char) -> usize {
    match c {
        '\u{0}'..='\u{1f}' => 6,
        '"' | '\\' => 2,
        other => other.len_utf8(),
    }
}

/// The longest prefix of `text`, whole characters only, whose `json_len` is within `max`.
pub fn cut_json(text: &str, max: usize) -> String {
    let mut used = 0;
    let mut end = 0;
    for (at, c) in text.char_indices() {
        used += char_json_len(c);
        if used > max {
            break;
        }
        end = at + c.len_utf8();
    }
    text[..end].to_string()
}

fn cut_field(field: &mut Option<String>, max: usize) {
    if let Some(text) = field.take() {
        let cut = cut_json(&text, max);
        *field = (!cut.is_empty()).then_some(cut);
    }
}

impl AgentStatus {
    /// A status with only its state.
    pub fn new(state: AgentState) -> AgentStatus {
        AgentStatus {
            state,
            word: None,
            kind: None,
            progress: None,
            msg: None,
            title: None,
            app: None,
            turn: 0,
            changed_ms: None,
        }
    }

    /// Cuts the program's text to its caps, keeps `word` only for `Unknown` and drops a
    /// progress above 100.
    pub fn normalize(&mut self) {
        if self.state != AgentState::Unknown {
            self.word = None;
        }
        if self.progress.is_some_and(|progress| progress > 100) {
            self.progress = None;
        }
        cut_field(&mut self.word, WORD_MAX_BYTES);
        cut_field(&mut self.msg, MSG_MAX_BYTES);
        cut_field(&mut self.title, STATUS_TITLE_MAX_BYTES);
        cut_field(&mut self.app, APP_MAX_BYTES);
    }
}
