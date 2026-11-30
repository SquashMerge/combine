//! `combine approvals`: lists the CLI allowlist in settings.json, and records or removes the
//! user's approval of an entry's definition. The user approves in their own terminal, after
//! seeing the definition. Only this module writes settings.json.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::settings::{self, ArgWord, Entry, EntryState, Settings, Slot, SETTINGS_MAX_BYTES};

/// What `combine approvals` was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalsAction {
    List,
    Approve(String),
    Revoke(String),
}

/// Why a question to the user got no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmError {
    /// Stdin isn't a terminal, or `/dev/tty` can't be opened.
    NoTerminal,
    Io(String),
}

/// Shows `shown` to the user and asks whether to approve it.
pub trait Confirm {
    fn confirm(&mut self, shown: &str) -> Result<bool, ConfirmError>;
}

/// Asks on `/dev/tty`. Piped input never counts: stdin must be a terminal too.
pub struct TtyConfirm;

impl Confirm for TtyConfirm {
    fn confirm(&mut self, shown: &str) -> Result<bool, ConfirmError> {
        if !io::stdin().is_terminal() {
            return Err(ConfirmError::NoTerminal);
        }
        let tty = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .map_err(|_| ConfirmError::NoTerminal)?;
        ask(shown, &mut BufReader::new(&tty), &mut &tty)
            .map_err(|e| ConfirmError::Io(e.to_string()))
    }
}

/// Writes `shown` and the question to `out`, then reads one line from `input`: `y` or `yes`,
/// trimmed and in any ASCII case, approves.
fn ask(shown: &str, input: &mut dyn BufRead, out: &mut dyn Write) -> io::Result<bool> {
    out.write_all(shown.as_bytes())?;
    out.write_all(b"Approve? [y/N] ")?;
    out.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    let answer = line.trim();
    Ok(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes"))
}

/// The lock file beside `settings` that `combine approvals` holds while it compares and
/// replaces settings.json, so two of its writers never both replace the same file.
pub fn settings_lock_path(settings: &Path) -> PathBuf {
    let dir = match settings.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    dir.join(".settings.json.lock")
}

/// Opens the lock file and takes it, waiting while another writer holds it. It is released
/// when the returned file is dropped, or when the process ends.
fn take_settings_lock(settings: &Path) -> io::Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(settings_lock_path(settings))?;
    lock.lock()?;
    Ok(lock)
}

/// The settings.json beside the daemon.json in use: `--config`'s directory, else
/// `$HOME/.config/combine/`.
pub fn settings_path(config: Option<PathBuf>, home: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(config) = config {
        let dir = match config.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
            _ => PathBuf::from("."),
        };
        return Ok(dir.join("settings.json"));
    }
    home.map(|home| home.join(".config/combine/settings.json"))
        .ok_or_else(|| {
            "HOME is not set, so settings.json can't be found; pass --config <path of daemon.json>"
                .to_string()
        })
}

fn needs_quotes(word: &str) -> bool {
    word.is_empty()
        || word.chars().any(|c| {
            c.is_whitespace()
                || matches!(c, '"' | '\'' | '\\' | '$' | '`' | '=')
                || !(' '..='~').contains(&c)
        })
}

/// A word as the approval display shows it: bare when plain, else in double quotes with
/// backslash escapes, and every character outside printable ASCII as `\u{XXXX}`.
pub fn quote_word(word: &str) -> String {
    if !needs_quotes(word) {
        return word.to_string();
    }
    let mut quoted = String::from("\"");
    for c in word.chars() {
        match c {
            '\\' | '"' | '$' | '`' => {
                quoted.push('\\');
                quoted.push(c);
            }
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            c if (' '..='~').contains(&c) => quoted.push(c),
            c => quoted.push_str(&format!("\\u{{{:04X}}}", u32::from(c))),
        }
    }
    quoted.push('"');
    quoted
}

fn display_word(word: &ArgWord, entry: &Entry) -> String {
    let name = match word {
        ArgWord::Literal(text) => return quote_word(text),
        ArgWord::Slot(name) => name,
    };
    let kind = match entry.slots.get(name) {
        Some(Slot::String(pattern)) => {
            format!("string matching {}", quote_word(pattern.text()))
        }
        Some(Slot::OneOf(values)) => format!(
            "one of {}",
            values
                .iter()
                .map(|v| quote_word(v))
                .collect::<Vec<_>>()
                .join(" | ")
        ),
        Some(Slot::Integer { min, max }) => format!("integer from {min} to {max}"),
        None => String::new(),
    };
    format!("{{{name}: {kind}}}")
}

/// What the user is shown before approving, and what `list` prints for an entry.
pub fn display_entry(entry: &Entry, state: EntryState) -> String {
    let state = match state {
        EntryState::Changed => "changed since approval",
        other => other.as_str(),
    };
    let mut words = entry
        .env
        .iter()
        .map(|(k, v)| format!("{}={}", quote_word(k), quote_word(v)))
        .collect::<Vec<_>>();
    words.push(quote_word(&entry.program));
    words.extend(entry.args.iter().map(|word| display_word(word, entry)));
    let marked = |set: Option<u64>, value: u64| {
        if set.is_some() {
            format!("{value} ms")
        } else {
            format!("{value} ms (default)")
        }
    };
    format!(
        "{label}: {state}\n  {command}\n  cwd: the space directory\n  output: {output}; timeout: {timeout}; ttl: {ttl}\n  definition hash: {hash}\n",
        label = entry.label,
        command = words.join(" "),
        output = entry.output_or_default().as_str(),
        timeout = marked(entry.timeout_ms, entry.timeout_ms_or_default()),
        ttl = marked(entry.ttl_ms, entry.ttl_ms_or_default()),
        hash = entry.definition_hash,
    )
}

/// What reading settings.json found.
enum Loaded {
    Missing,
    Text(String),
}

fn read(path: &Path) -> io::Result<Loaded> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Loaded::Text(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Loaded::Missing),
        Err(e) => Err(e),
    }
}

fn same(a: &Loaded, b: &Loaded) -> bool {
    match (a, b) {
        (Loaded::Missing, Loaded::Missing) => true,
        (Loaded::Text(a), Loaded::Text(b)) => a == b,
        _ => false,
    }
}

/// Replaces `approvals` in the original text and writes the file through a temp file and a
/// rename, once `original` is confirmed to still be what the file holds. The settings lock is
/// held from that check through the rename, so another `combine approvals` can't replace the
/// file in between; an editor that doesn't take the lock still can.
fn write_approvals(
    path: &Path,
    original: &Loaded,
    approvals: &std::collections::BTreeMap<String, String>,
) -> Result<(), WriteFailure> {
    let Loaded::Text(text) = original else {
        return Err(WriteFailure::Changed);
    };
    let mut value: Value = serde_json::from_str(text).map_err(|e| WriteFailure::Io(e.into()))?;
    let Some(object) = value.as_object_mut() else {
        return Err(WriteFailure::Changed);
    };
    object.insert(
        "approvals".to_string(),
        serde_json::to_value(approvals).map_err(|e| WriteFailure::Io(e.into()))?,
    );
    let mut bytes = serde_json::to_string_pretty(&value).map_err(|e| WriteFailure::Io(e.into()))?;
    bytes.push('\n');
    if bytes.len() > SETTINGS_MAX_BYTES {
        return Err(WriteFailure::TooLarge);
    }
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let lock = take_settings_lock(path).map_err(WriteFailure::Io)?;
    let temp = dir.join(format!(".settings.json.{}.tmp", std::process::id()));
    let result = write_temp(&temp, bytes.as_bytes())
        .map_err(WriteFailure::Io)
        .and_then(|()| {
            let now = read(path).map_err(WriteFailure::Io)?;
            if same(original, &now) {
                std::fs::rename(&temp, path).map_err(WriteFailure::Io)
            } else {
                Err(WriteFailure::Changed)
            }
        });
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    } else if let Ok(dir) = File::open(dir) {
        let _ = dir.sync_all();
    }
    drop(lock);
    result
}

fn write_temp(temp: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(temp)?;
    file.write_all(bytes)?;
    file.sync_all()
}

enum WriteFailure {
    Changed,
    TooLarge,
    Io(io::Error),
}

struct Session<'a> {
    path: &'a Path,
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
}

impl Session<'_> {
    fn say(&mut self, line: &str) {
        let _ = writeln!(self.out, "{line}");
    }

    fn complain(&mut self, line: &str) {
        let _ = writeln!(self.err, "combine: {line}");
    }

    fn finish_write(
        &mut self,
        original: &Loaded,
        approvals: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), u8> {
        match write_approvals(self.path, original, approvals) {
            Ok(()) => Ok(()),
            Err(WriteFailure::Changed) => {
                self.complain("settings.json changed while this ran, so it was not written; run the command again");
                Err(1)
            }
            Err(WriteFailure::TooLarge) => {
                self.complain(&format!(
                    "the new settings.json would be over {SETTINGS_MAX_BYTES} bytes"
                ));
                Err(2)
            }
            Err(WriteFailure::Io(e)) => {
                let path = self.path.display();
                self.complain(&format!("cannot write {path}: {e}"));
                Err(2)
            }
        }
    }
}

/// Runs one `combine approvals` action on the settings.json at `path`. Returns the exit code:
/// 0 success, 1 refused or declined, 2 usage, config or IO.
pub fn run(
    action: &ApprovalsAction,
    path: &Path,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let mut session = Session { path, out, err };
    let original = match read(path) {
        Ok(loaded) => loaded,
        Err(e) => {
            session.complain(&format!("cannot read {}: {e}", path.display()));
            return 2;
        }
    };
    let settings = match &original {
        Loaded::Missing => Settings::empty(),
        Loaded::Text(text) => match settings::parse(text) {
            Ok(settings) => settings,
            Err(e) => {
                session.complain(&format!(
                    "{} can't be used ({}): {}",
                    path.display(),
                    e.kind.as_str(),
                    e.detail
                ));
                return 2;
            }
        },
    };
    match action {
        ApprovalsAction::List => list(&mut session, &original, &settings),
        ApprovalsAction::Approve(label) => {
            approve(&mut session, confirm, &original, &settings, label)
        }
        ApprovalsAction::Revoke(label) => revoke(&mut session, &original, &settings, label),
    }
}

fn list(session: &mut Session, original: &Loaded, settings: &Settings) -> u8 {
    if matches!(original, Loaded::Missing) {
        let line = format!(
            "no settings.json at {}: no CLI source is allowlisted",
            session.path.display()
        );
        session.say(&line);
        return 0;
    }
    let line = format!("settings.json: {}", session.path.display());
    session.say(&line);
    let mut text = String::new();
    for entry in settings.entries() {
        text.push_str(&display_entry(entry, settings.state(entry)));
    }
    for label in settings.orphans() {
        text.push_str(&format!(
            "orphan approval {}: no CLI source has this label; it is dropped on the next write\n",
            quote_word(label)
        ));
    }
    let _ = session.out.write_all(text.as_bytes());
    0
}

fn approve(
    session: &mut Session,
    confirm: &mut dyn Confirm,
    original: &Loaded,
    settings: &Settings,
    label: &str,
) -> u8 {
    let Some(entry) = settings.entry(label) else {
        session.complain(&format!("settings.json has no CLI source labelled {label}"));
        return 1;
    };
    let state = settings.state(entry);
    if state == EntryState::Approved {
        session.say(&format!("{label} is already approved"));
        return 0;
    }
    match confirm.confirm(&display_entry(entry, state)) {
        Ok(true) => {}
        Ok(false) => {
            session.complain("not approved; settings.json is unchanged");
            return 1;
        }
        Err(ConfirmError::NoTerminal) => {
            session.complain(
                "approve asks on a terminal, and none is attached: run it in your own shell",
            );
            return 2;
        }
        Err(ConfirmError::Io(e)) => {
            session.complain(&format!("cannot ask on the terminal: {e}"));
            return 2;
        }
    }
    let mut approvals = kept_approvals(settings);
    approvals.insert(label.to_string(), entry.definition_hash.clone());
    if let Err(code) = session.finish_write(original, &approvals) {
        return code;
    }
    session.say(&format!("approved {label} ({})", entry.definition_hash));
    0
}

fn revoke(session: &mut Session, original: &Loaded, settings: &Settings, label: &str) -> u8 {
    if !settings.approvals().contains_key(label) {
        session.complain(&format!("{label} has no approval"));
        return 1;
    }
    let mut approvals = kept_approvals(settings);
    approvals.remove(label);
    if let Err(code) = session.finish_write(original, &approvals) {
        return code;
    }
    session.say(&format!("revoked {label}"));
    0
}

/// The approvals that name an entry: the orphans are dropped on every write.
fn kept_approvals(settings: &Settings) -> std::collections::BTreeMap<String, String> {
    settings
        .approvals()
        .iter()
        .filter(|(label, _)| settings.entry(label).is_some())
        .map(|(label, hash)| (label.clone(), hash.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_word_vectors() {
        let rows = [
            ("", "\"\""),
            ("a b", "\"a b\""),
            ("x=y", "\"x=y\""),
            ("$HOME", "\"\\$HOME\""),
            ("\u{e9}", "\"\\u{00E9}\""),
            ("\u{1F600}", "\"\\u{1F600}\""),
            ("a\nb", "\"a\\nb\""),
            ("\u{7}", "\"\\u{0007}\""),
            ("\u{7f}", "\"\\u{007F}\""),
            ("it's", "\"it's\""),
            ("ok-word_1.2/x", "ok-word_1.2/x"),
        ];
        for (word, quoted) in rows {
            assert_eq!(quote_word(word), quoted, "{word:?}");
        }
    }

    pub(crate) const GH_PRS: &str = r#"{"version":1,"cli":[{"label":"gh-prs","program":"/opt/homebrew/bin/gh","args":["pr","list","--json","number,title","--repo","{repo}","--limit","{limit}","--state","{state}"],"slots":{"repo":{"type":"string","pattern":"[a-z]+/[a-z]+"},"limit":{"type":"integer","min":1,"max":200},"state":{"type":"one_of","values":["open","all"]}},"env":{"GH_HOST":"github.com","A":"x y"},"output":"json"}]}"#;

    #[test]
    fn display_lists_env_then_command_then_cwd() {
        let settings = settings::parse(GH_PRS).unwrap();
        let entry = &settings.entries()[0];
        let shown = display_entry(entry, EntryState::Pending);
        let expected = format!(
            "gh-prs: pending\n  A=\"x y\" GH_HOST=github.com /opt/homebrew/bin/gh pr list --json number,title --repo {{repo: string matching [a-z]+/[a-z]+}} --limit {{limit: integer from 1 to 200}} --state {{state: one of open | all}}\n  cwd: the space directory\n  output: json; timeout: 8000 ms (default); ttl: 10000 ms (default)\n  definition hash: {}\n",
            entry.definition_hash
        );
        assert_eq!(shown, expected);
        assert!(display_entry(entry, EntryState::Changed)
            .starts_with("gh-prs: changed since approval\n"));
    }

    #[test]
    fn the_answer_is_read_from_the_terminal_input_only() {
        for (typed, approved) in [
            ("y\n", true),
            (" YES \n", true),
            ("n\n", false),
            ("\n", false),
            ("", false),
            ("yep\n", false),
        ] {
            let mut shown = Vec::new();
            let got = ask("def\n", &mut typed.as_bytes(), &mut shown).unwrap();
            assert_eq!(got, approved, "{typed:?}");
            assert_eq!(shown, b"def\nApprove? [y/N] ");
        }
    }
}
