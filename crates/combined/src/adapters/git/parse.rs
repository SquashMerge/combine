//! What git writes: the names in its settings, its status and its diff. Read as bytes, and as a
//! stream where a repository decides the length.

use std::collections::HashMap;
use std::mem;

use crate::model::{ChangeStatus, ChangedFile};

/// The most files of one read.
pub(super) const FILES_MAX: usize = 2000;
/// The most new files of one read.
pub(super) const NEW_MAX: usize = 1000;
/// The most bytes the records of one read may be, as JSON.
const RECORDS_BYTES: usize = 12 * 1024 * 1024;
/// The most bytes of one record, and of its patch, as `plugins/github/diff.js` cuts them.
const RECORD_BYTES: usize = 262_144;
const PATCH_BYTES: usize = 196_608;
/// The longest line or field taken. A side over 2 MiB is binary, so no line of a file is.
const PIECE_MAX: usize = 8 * 1024 * 1024;

/// Git gave something that can't be read as what was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Malformed;

/// What the settings name that would start a program, and whether objects may be missing.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Settings {
    pub filters: Vec<Vec<u8>>,
    pub hooks: Vec<Vec<u8>>,
    pub partial: bool,
}

/// Reads `config --null --get-regexp`: a key, a newline and its value, or a key alone.
pub(super) fn settings(output: &[u8]) -> Result<Settings, Malformed> {
    let mut found = Settings::default();
    let Some(entries) = output.strip_suffix(b"\0") else {
        return if output.is_empty() {
            Ok(found)
        } else {
            Err(Malformed)
        };
    };
    for entry in entries.split(|byte| *byte == 0) {
        let key = entry
            .split(|byte| *byte == b'\n')
            .next()
            .unwrap_or_default();
        let (section, rest) = split_at_first(key, b'.').ok_or(Malformed)?;
        // A key without a subsection names nothing.
        let Some(dot) = rest.iter().rposition(|byte| *byte == b'.') else {
            found.partial |= section == b"extensions" && rest == b"partialclone";
            continue;
        };
        let (name, variable) = (&rest[..dot], &rest[dot + 1..]);
        match section {
            b"filter" => found.filters.push(name.to_vec()),
            b"hook" => found.hooks.push(name.to_vec()),
            b"remote" => {
                found.partial |= variable == b"promisor" || variable == b"partialclonefilter";
            }
            _ => {}
        }
    }
    for names in [&mut found.filters, &mut found.hooks] {
        names.sort();
        names.dedup();
    }
    Ok(found)
}

fn split_at_first(bytes: &[u8], at: u8) -> Option<(&[u8], &[u8])> {
    let index = bytes.iter().position(|byte| *byte == at)?;
    Some((&bytes[..index], &bytes[index + 1..]))
}

/// Whether `text` is an object ID of a SHA-1 or a SHA-256 repository.
pub(super) fn is_id(text: &[u8]) -> bool {
    (text.len() == 40 || text.len() == 64) && text.iter().all(u8::is_ascii_hexdigit)
}

/// Cuts a stream at `end`.
#[derive(Default)]
struct Pieces(Vec<u8>);

impl Pieces {
    /// The next whole piece of what `chunk` still holds, without its `end`.
    fn next(&mut self, chunk: &mut &[u8], end: u8) -> Result<Option<Vec<u8>>, Malformed> {
        let found = chunk.iter().position(|byte| *byte == end);
        let taken = found.unwrap_or(chunk.len());
        if self.0.len() + taken > PIECE_MAX {
            return Err(Malformed);
        }
        self.0.extend_from_slice(&chunk[..taken]);
        *chunk = &chunk[taken + usize::from(found.is_some())..];
        Ok(found.map(|_| mem::take(&mut self.0)))
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// What `status --porcelain=v2 -z --branch` says, with only so many paths kept.
#[derive(Default)]
pub(super) struct Status {
    pieces: Pieces,
    pub commit: Option<String>,
    pub branch: Option<String>,
    pub conflicts: u64,
    /// Tracked files that differ, from the top folder.
    pub changed: Vec<Vec<u8>>,
    /// Files git doesn't track or ignore, from the top folder.
    pub new: Vec<Vec<u8>>,
    pub new_found: u64,
}

impl Status {
    pub fn push(&mut self, mut chunk: &[u8]) -> Result<(), Malformed> {
        while let Some(piece) = self.pieces.next(&mut chunk, 0)? {
            self.entry(&piece)?;
        }
        Ok(())
    }

    pub fn finish(&self) -> Result<(), Malformed> {
        if self.pieces.is_empty() {
            Ok(())
        } else {
            Err(Malformed)
        }
    }

    fn entry(&mut self, entry: &[u8]) -> Result<(), Malformed> {
        let (kind, rest) = split_at_first(entry, b' ').ok_or(Malformed)?;
        match kind {
            b"#" => {
                if let Some(commit) = rest.strip_prefix(b"branch.oid ") {
                    self.commit = is_id(commit).then(|| lossy(commit));
                } else if let Some(branch) = rest.strip_prefix(b"branch.head ") {
                    self.branch = (branch != b"(detached)").then(|| lossy(branch));
                }
            }
            b"?" => self.untracked(rest),
            b"1" => self.tracked(rest, 7)?,
            b"u" => {
                self.conflicts += 1;
                self.tracked(rest, 9)?;
            }
            _ => return Err(Malformed),
        }
        Ok(())
    }

    fn tracked(&mut self, rest: &[u8], fields: usize) -> Result<(), Malformed> {
        let path = rest
            .splitn(fields + 1, |byte| *byte == b' ')
            .nth(fields)
            .ok_or(Malformed)?;
        if self.changed.len() < FILES_MAX {
            self.changed.push(path.to_vec());
        }
        Ok(())
    }

    fn untracked(&mut self, path: &[u8]) {
        // A repository inside the folder is listed as `name/`.
        if path.ends_with(b"/") || path.split(|byte| *byte == b'/').any(|p| p == b".workspace") {
            return;
        }
        self.new_found += 1;
        if self.new.len() < NEW_MAX {
            self.new.push(path.to_vec());
        }
    }
}

/// One entry of the raw list.
struct Entry {
    status: ChangeStatus,
    path: String,
    old_path: Option<String>,
    /// The patch has two sections for it: the file's kind changed.
    two_sections: bool,
}

/// The patch of one record, within [`PATCH_BYTES`] of JSON.
#[derive(Default)]
struct Patch {
    text: String,
    bytes: usize,
    cut: bool,
}

impl Patch {
    fn push(&mut self, line: &str) {
        if self.cut {
            return;
        }
        for c in line.chars().chain(['\n']) {
            let bytes = escaped_bytes(c);
            if self.bytes + bytes > PATCH_BYTES {
                self.cut = true;
                return;
            }
            self.bytes += bytes;
            self.text.push(c);
        }
    }

    fn cut_to(&mut self, limit: usize) {
        while self.bytes > limit {
            let Some(c) = self.text.pop() else { break };
            self.bytes -= escaped_bytes(c);
            self.cut = true;
        }
    }
}

/// The bytes `c` is counted as in a record, as `plugins/github/diff.js` counts them.
fn escaped_bytes(c: char) -> usize {
    match c {
        '\0'..='\x1f' => 6,
        '"' | '\\' => 2,
        _ => c.len_utf8(),
    }
}

#[derive(Default)]
struct Sections {
    /// Sections of the current entry seen so far.
    seen: usize,
    in_hunks: bool,
    binary: bool,
    additions: u64,
    deletions: u64,
    patch: Patch,
}

/// Reads `diff --raw -p -z`: the entries, an empty field, then their patches in the same order.
#[derive(Default)]
pub(super) struct Diff {
    pieces: Pieces,
    patches: bool,
    /// The first [`FILES_MAX`] entries, and the fields of the one being read.
    entries: Vec<Entry>,
    pending: Vec<Vec<u8>>,
    found: usize,
    current: Sections,
    records: Vec<ChangedFile>,
    /// The paths the records have, each with the last number given to one like it.
    paths: HashMap<String, u32>,
    bytes: usize,
    full: bool,
}

impl Diff {
    /// Takes the next of the output, and answers whether more is wanted.
    pub fn push(&mut self, mut chunk: &[u8]) -> Result<bool, Malformed> {
        while !self.full {
            let end = if self.patches { b'\n' } else { 0 };
            let Some(piece) = self.pieces.next(&mut chunk, end)? else {
                return Ok(true);
            };
            if self.patches {
                self.line(&piece)?;
            } else {
                self.field(piece)?;
            }
        }
        Ok(false)
    }

    /// The records, and whether there are more files than they are.
    pub fn finish(mut self) -> Result<(Vec<ChangedFile>, bool), Malformed> {
        if !self.full {
            if !self.pieces.is_empty() || !self.pending.is_empty() {
                return Err(Malformed);
            }
            self.complete()?;
            if self.records.len() != self.entries.len() && !self.full {
                return Err(Malformed);
            }
        }
        let truncated = self.full || self.found > self.records.len();
        Ok((self.records, truncated))
    }

    /// How many entries there are, of an output with no patches.
    pub fn count(self) -> Result<u64, Malformed> {
        if self.patches || !self.pieces.is_empty() || !self.pending.is_empty() {
            return Err(Malformed);
        }
        Ok(self.found as u64)
    }

    fn field(&mut self, field: Vec<u8>) -> Result<(), Malformed> {
        if self.pending.is_empty() {
            if field.is_empty() && self.found > 0 {
                self.patches = true;
                return Ok(());
            }
            if !field.starts_with(b":") {
                return Err(Malformed);
            }
        }
        self.pending.push(field);
        let header = &self.pending[0];
        let words: Vec<&[u8]> = header[1..].split(|byte| *byte == b' ').collect();
        let [old_mode, new_mode, _, _, status] = words[..] else {
            return Err(Malformed);
        };
        let (status, paths) = match status.first() {
            Some(b'A') => (ChangeStatus::Added, 1),
            Some(b'M' | b'T') => (ChangeStatus::Modified, 1),
            Some(b'D') => (ChangeStatus::Deleted, 1),
            Some(b'R') => (ChangeStatus::Renamed, 2),
            Some(b'C') => (ChangeStatus::Copied, 2),
            _ => return Err(Malformed),
        };
        if self.pending.len() <= paths {
            return Ok(());
        }
        let two_sections = header.ends_with(b"T") && kind(old_mode) != kind(new_mode);
        self.found += 1;
        if self.entries.len() < FILES_MAX {
            let path = lossy(&self.pending[paths]);
            let old_path = (paths == 2).then(|| lossy(&self.pending[1]));
            self.entries.push(Entry {
                status,
                path,
                old_path,
                two_sections,
            });
        }
        self.pending.clear();
        Ok(())
    }

    fn line(&mut self, line: &[u8]) -> Result<(), Malformed> {
        // Every line inside a hunk has a mark in front, so this is a header.
        if line.starts_with(b"diff --git ") {
            let sections = match self.entries.get(self.records.len()) {
                Some(entry) => 1 + usize::from(entry.two_sections),
                None if self.found > self.records.len() => {
                    self.full = true;
                    return Ok(());
                }
                None => return Err(Malformed),
            };
            if self.current.seen == sections {
                self.complete()?;
                if self.full {
                    return Ok(());
                }
                return self.line(line);
            }
            self.current.seen += 1;
            self.current.in_hunks = false;
        } else if self.current.seen == 0 {
            return Err(Malformed);
        } else if line.starts_with(b"@@ ") {
            self.current.in_hunks = true;
        } else if self.current.in_hunks {
            match line.first() {
                Some(b'+') => self.current.additions += 1,
                Some(b'-') => self.current.deletions += 1,
                _ => {}
            }
        } else if line.starts_with(b"Binary files ") {
            self.current.binary = true;
        }
        self.current.patch.push(&String::from_utf8_lossy(line));
        Ok(())
    }

    /// Makes the record of the entry whose sections have all been read.
    fn complete(&mut self) -> Result<(), Malformed> {
        let current = mem::take(&mut self.current);
        if current.seen == 0 {
            return Ok(());
        }
        let entry = self.entries.get(self.records.len()).ok_or(Malformed)?;
        if current.seen != 1 + usize::from(entry.two_sections) {
            return Err(Malformed);
        }
        let mut patch = current.patch;
        let mut record = ChangedFile {
            path: unused(&entry.path, &mut self.paths),
            old_path: entry.old_path.clone(),
            status: entry.status,
            binary: current.binary,
            additions: current.additions,
            deletions: current.deletions,
            patch: String::new(),
            truncated: false,
        };
        patch.cut_to(PATCH_BYTES.min(RECORD_BYTES.saturating_sub(json_bytes(&record)?)));
        record.patch = patch.text;
        record.truncated = patch.cut;
        let bytes = json_bytes(&record)?;
        if self.bytes + bytes > RECORDS_BYTES {
            self.full = true;
            return Ok(());
        }
        self.bytes += bytes;
        self.records.push(record);
        self.full = self.records.len() == FILES_MAX && self.found > FILES_MAX;
        Ok(())
    }
}

/// `path`, numbered if a record has it already, and taken: names that differ only in bytes that
/// aren't UTF-8 read the same, and a record's path is its key.
fn unused(path: &str, taken: &mut HashMap<String, u32>) -> String {
    let Some(mut number) = taken.get(path).copied() else {
        taken.insert(path.to_owned(), 1);
        return path.to_owned();
    };
    let name = loop {
        number += 1;
        let name = format!("{path} ({number})");
        if !taken.contains_key(&name) {
            break name;
        }
    };
    taken.insert(path.to_owned(), number);
    taken.insert(name.clone(), 1);
    name
}

/// The part of a mode that says what kind of file it is.
fn kind(mode: &[u8]) -> Option<&[u8]> {
    mode.len().checked_sub(3).map(|end| &mode[..end])
}

fn json_bytes(record: &ChangedFile) -> Result<usize, Malformed> {
    serde_json::to_vec(record)
        .map(|json| json.len())
        .map_err(|_| Malformed)
}

pub(super) fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_their_bytes_and_their_dots() {
        let output = b"filter.a.b=C \xff.clean\nx\0filter.a.b=C \xff.required\0\
            hook.h.command\ny\nz\0remote.origin.partialclonefilter\nblob:none\0";
        let settings = settings(output).expect("settings");
        assert_eq!(settings.filters, [b"a.b=C \xff".to_vec()]);
        assert_eq!(settings.hooks, [b"h".to_vec()]);
        assert!(settings.partial);
    }

    #[test]
    fn a_cut_list_of_settings_is_no_list() {
        assert_eq!(settings(b"filter.x.clean"), Err(Malformed));
    }

    #[test]
    fn a_patch_without_its_entry_is_refused() {
        let mut diff = Diff::default();
        let output = b":100644 100644 a b M\0f\0\0diff --git a/f b/f\ndiff --git a/g b/g\n";
        assert_eq!(diff.push(output), Err(Malformed));
    }

    #[test]
    fn an_entry_without_its_patch_fails_the_read() {
        let mut diff = Diff::default();
        let output = b":100644 100644 a b M\0f\0:100644 100644 a b M\0g\0\0diff --git a/f b/f\n";
        assert_eq!(diff.push(output), Ok(true));
        assert_eq!(diff.finish(), Err(Malformed));
    }
}
