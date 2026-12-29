//! What an agent program could read in a prompt as a mention, and how it is written so that it
//! doesn't. The daemon writes the text it types so, and the app what a page puts in the user's
//! request box.

/// How an agent program reads `$name` in the text of a prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dollar {
    /// As a call of the skill of that name, or it isn't known that it doesn't.
    CallsSkill,
    /// As any other text.
    Plain,
}

const AT_ESCAPE: &str = "\\u0040";
pub const DOLLAR_ESCAPE: &str = "\\u0024";

/// How `c`, between `before` and `rest`, is written where it could read to an agent program as a
/// mention: of a file, any `@` but one that goes on a word, as in an address; of a skill, a `$`
/// before a name with a letter in it, where the program calls skills so. Codex takes one in the
/// middle of a word too. `before` is a space at the start of a text.
pub fn mention(before: char, c: char, rest: &str, dollar: Dollar) -> Option<&'static str> {
    match c {
        '@' if !before.is_ascii_alphanumeric() => Some(AT_ESCAPE),
        '$' if dollar == Dollar::CallsSkill
            && rest
                .trim_start_matches(in_skill_name)
                .starts_with(|c: char| c.is_ascii_alphabetic()) =>
        {
            Some(DOLLAR_ESCAPE)
        }
        _ => None,
    }
}

/// What the name of a skill can hold besides letters.
pub fn in_skill_name(c: char) -> bool {
    c.is_ascii_digit() || matches!(c, '_' | '-' | ':')
}
