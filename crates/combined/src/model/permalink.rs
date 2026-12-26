//! A GitHub permalink to lines of a file at a full commit ID, as a Markdown panel holds it
//! (SPEC.md, Snippets). Pure.

use super::names_git;

const PREFIX: &str = "https://github.com/";
const PATH_MAX_BYTES: usize = 1_024;
/// The longest URL that can be one: the longest path, each byte percent-encoded, and the rest.
pub(super) const URL_MAX_BYTES: usize = 4_096;
const COMMIT_DIGITS: usize = 40;

/// What a permalink names. The commit's ID names the content, so the project's own commits are
/// searched without the owner and repository; GitHub is asked by them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Permalink {
    owner: String,
    name: String,
    /// In lower case.
    pub commit: String,
    /// In the repository, with its percent-encoding taken off.
    pub path: String,
    pub first: u32,
    pub last: u32,
}

impl Permalink {
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// The repository's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The link `url` is, the whole of it.
    pub fn parse(url: &str) -> Option<Permalink> {
        if url.len() > URL_MAX_BYTES {
            return None;
        }
        let rest = url.strip_prefix(PREFIX)?;
        let (owner, rest) = rest.split_once('/')?;
        let (name, rest) = rest.split_once("/blob/")?;
        let owner_ok = owner.len() <= 39
            && owner.starts_with(|first: char| first.is_ascii_alphanumeric())
            && owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-');
        let name_ok = !matches!(name, "" | "." | "..")
            && name.len() <= 100
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
        if !owner_ok || !name_ok {
            return None;
        }
        let (commit, rest) = rest.split_once('/')?;
        if commit.len() != COMMIT_DIGITS || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let ends = |c: char| c.is_whitespace() || c.is_control() || "#?<>\"`".contains(c);
        let (path, rest) = rest.split_at(rest.find(ends)?);
        let path = decoded(path)?;
        let rest = rest.strip_prefix("?plain=1").unwrap_or(rest);
        let (first, rest) = line(rest.strip_prefix('#')?)?;
        let (last, rest) = match rest.strip_prefix('-').and_then(line) {
            Some(found) => found,
            None => (first, rest),
        };
        (first <= last && rest.is_empty()).then(|| Permalink {
            owner: owner.to_owned(),
            name: name.to_owned(),
            commit: commit.to_ascii_lowercase(),
            path,
            first,
            last,
        })
    }
}

/// `L12` or `L12C3` at the start of `text`: the line, and what follows.
fn line(text: &str) -> Option<(u32, &str)> {
    let (line, rest) = number(text.strip_prefix('L')?)?;
    let rest = match rest.strip_prefix('C').and_then(number) {
        Some((_, rest)) => rest,
        None => rest,
    };
    Some((line, rest))
}

/// A number from 1, of at most 7 digits.
fn number(text: &str) -> Option<(u32, &str)> {
    let digits = text.len() - text.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let (number, rest) = text.split_at(digits);
    let number = (digits <= 7).then(|| number.parse().ok()).flatten()?;
    (number > 0).then_some((number, rest))
}

/// The path a URL's path part stands for, if it is one a commit can hold and `.git` can't.
fn decoded(path: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        if byte == b'%' {
            let (hex, after) = rest.split_at_checked(2)?;
            let hex = std::str::from_utf8(hex).ok()?;
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = after;
        } else {
            bytes.push(byte);
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    let plain = path.len() <= PATH_MAX_BYTES
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !names_git(part.as_bytes()));
    plain.then_some(path)
}
