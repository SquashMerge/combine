//! Terminal-only CLI source and MCP server/tool grants in settings.json. Agent discovery
//! proposes snapshots; only a confirmed host write makes one a stored, approved definition.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::host_files;
use crate::settings::{
    self, ArgWord, Entry, EntryState, McpLaunch, McpServer, Settings, Slot, SourceMode,
    SETTINGS_MAX_BYTES,
};

pub mod mcp_discovery;
use mcp_discovery::{Family, Inputs, Proposal};

/// What `combine approvals` was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalsAction {
    List,
    Approve(String),
    Revoke(String),
    Mcp(McpAction),
}

/// MCP grants are deliberately separate from the legacy CLI-source namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpAction {
    List {
        project: Option<PathBuf>,
    },
    Approve {
        name: String,
        proposal: bool,
        label: Option<String>,
        from: Option<Family>,
        project: Option<PathBuf>,
    },
    Revoke(String),
    ApproveTool {
        label: String,
        tool: String,
    },
    RevokeTool {
        label: String,
        tool: String,
    },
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

pub(crate) const SETTINGS_LOCK: &str = ".settings.json.lock";

/// The lock file beside `settings` that `combine approvals` holds while it compares and
/// replaces settings.json, so two of its writers never both replace the same file.
pub fn settings_lock_path(settings: &Path) -> PathBuf {
    host_files::lock_path(settings, SETTINGS_LOCK)
}

/// The settings.json beside the daemon.json in use: `--config`'s directory, else
/// `$HOME/.config/combine/`.
pub fn settings_path(config: Option<PathBuf>, home: Option<&Path>) -> Result<PathBuf, String> {
    host_files::config_dir(config, home, "settings.json").map(|dir| dir.join("settings.json"))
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

/// An entry's program and words as an approval shows them, without its environment.
pub(crate) fn command_line(entry: &Entry) -> String {
    let mut words = vec![quote_word(&entry.program)];
    words.extend(entry.args.iter().map(|word| display_word(word, entry)));
    words.join(" ")
}

/// What an entry's approval covers besides its command, one line each.
pub(crate) fn detail_lines(entry: &Entry) -> Vec<String> {
    let marked = |set: Option<u64>, value: u64| {
        if set.is_some() {
            format!("{value} ms")
        } else {
            format!("{value} ms (default)")
        }
    };
    let mut lines = vec![match entry.mode_or_default() {
        SourceMode::Stream => {
            "mode: stream (kept running while its panel is watched, and restarted when it exits)"
                .to_owned()
        }
        SourceMode::Run => format!(
            "output: {}; timeout: {}; ttl: {}",
            entry.output_or_default().as_str(),
            marked(entry.timeout_ms, entry.timeout_ms_or_default()),
            marked(entry.ttl_ms, entry.ttl_ms_or_default()),
        ),
    }];
    lines.extend(entry.not_found.as_ref().map(|nf| {
        format!(
            "not found: exit status {} doesn't back off while {} has no failure on record",
            nf.status, nf.check
        )
    }));
    lines
}

/// An MCP stdio server's program and words, without its environment.
pub(crate) fn mcp_command_line(program: &str, args: &[String]) -> String {
    let mut words = vec![quote_word(program)];
    words.extend(args.iter().map(|arg| quote_word(arg)));
    words.join(" ")
}

/// What a server's approval covers besides how it is reached, one line each.
pub(crate) fn mcp_detail_lines(server: &McpServer) -> Vec<String> {
    vec![format!(
        "timeout_ms: {}; ttl_ms: {} (Combine defaults for proposals)",
        server.timeout_ms, server.ttl_ms
    )]
}

fn indented(lines: Vec<String>) -> String {
    lines.iter().map(|line| format!("  {line}\n")).collect()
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
    words.push(command_line(entry));
    format!(
        "{label}: {state}\n  {command}\n  cwd: the space directory\n{details}  definition hash: {hash}\n",
        label = entry.label,
        command = words.join(" "),
        details = indented(detail_lines(entry)),
        hash = entry.definition_hash,
    )
}

/// What reading settings.json found.
enum Loaded {
    Missing,
    Text(String),
}

fn read(path: &Path) -> io::Result<Loaded> {
    match host_files::read_bytes(path, SETTINGS_MAX_BYTES)? {
        Some(bytes) => String::from_utf8(bytes).map(Loaded::Text).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "stream did not contain valid UTF-8",
            )
        }),
        None => Ok(Loaded::Missing),
    }
}

/// Replaces `approvals` in the original text and writes the file through a temp file and a
/// rename: the temp file is written and synced first, then `original` is confirmed to still be
/// what the file holds, then it is renamed over it. The settings lock is held from the temp
/// write through the rename, so another `combine approvals` can't replace the
/// file in between; an editor that doesn't take the lock still can.
fn write_approvals(
    path: &Path,
    original: &Loaded,
    approvals: &std::collections::BTreeMap<String, String>,
) -> Result<(), WriteFailure> {
    let Loaded::Text(text) = original else {
        return Err(WriteFailure::Changed);
    };
    let settings = settings::parse(text).map_err(|_| WriteFailure::Changed)?;
    let mut value = write_document(original, &settings);
    value["approvals"] = serde_json::to_value(approvals).map_err(|e| WriteFailure::Io(e.into()))?;
    write_value(path, original, &value)
}

fn write_document(original: &Loaded, settings: &Settings) -> Value {
    let mut value = match original {
        Loaded::Missing => serde_json::json!({"version":1}),
        Loaded::Text(text) => serde_json::from_str(text).expect("accepted settings"),
    };
    if value.get("approvals").is_some() {
        value["approvals"] = serde_json::to_value(kept_approvals(settings)).expect("CLI approvals");
    }
    if let Some(approvals) = value
        .pointer_mut("/mcp/approvals")
        .and_then(Value::as_object_mut)
    {
        approvals.retain(|label, _| settings.mcp().server(label).is_some());
    }
    value
}

fn write_value(path: &Path, original: &Loaded, value: &Value) -> Result<(), WriteFailure> {
    let mut bytes = serde_json::to_string_pretty(&value).map_err(|e| WriteFailure::Io(e.into()))?;
    bytes.push('\n');
    if bytes.len() > SETTINGS_MAX_BYTES {
        return Err(WriteFailure::TooLarge);
    }
    // Validate the complete reciprocal write before creating a lock or staging file.
    settings::parse(&bytes).map_err(|_| WriteFailure::Changed)?;
    let observed = match original {
        Loaded::Missing => None,
        Loaded::Text(text) => Some(text.as_bytes()),
    };
    match host_files::replace_if_unchanged(
        path,
        SETTINGS_LOCK,
        observed,
        bytes.as_bytes(),
        SETTINGS_MAX_BYTES,
    )
    .map_err(WriteFailure::Io)?
    {
        true => Ok(()),
        false => Err(WriteFailure::Changed),
    }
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
        self.write_result(write_approvals(self.path, original, approvals))
    }

    fn write_result(&mut self, result: Result<(), WriteFailure>) -> Result<(), u8> {
        match result {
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
    run_inner(action, path, confirm, out, err, None)
}

/// Explicit discovery inputs for callers that must not consult the host environment.
pub fn run_with_inputs(
    action: &ApprovalsAction,
    path: &Path,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
    err: &mut dyn Write,
    inputs: &Inputs,
) -> u8 {
    run_inner(action, path, confirm, out, err, Some(inputs))
}

fn run_inner(
    action: &ApprovalsAction,
    path: &Path,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
    err: &mut dyn Write,
    inputs: Option<&Inputs>,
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
        ApprovalsAction::Mcp(action) => {
            run_mcp(&mut session, confirm, &original, &settings, action, inputs)
        }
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

fn env_names(server: &McpServer) -> String {
    match &server.launch {
        McpLaunch::Stdio { env, .. } => format!(
            "env: [{}]",
            env.keys()
                .map(|name| quote_word(name))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        McpLaunch::Http { bearer_env, .. } => format!(
            "bearer_env: {}",
            bearer_env
                .as_deref()
                .map(quote_word)
                .unwrap_or_else(|| "none".into())
        ),
    }
}

/// How many proposals carry each source name, counted in one pass so `mcp list` finds
/// same-name collisions in linear time.
fn name_counts<'a>(names: impl IntoIterator<Item = &'a str>) -> HashMap<&'a str, usize> {
    let mut counts = HashMap::new();
    for name in names {
        *counts.entry(name).or_insert(0) += 1;
    }
    counts
}

fn proposal_metadata(proposal: &Proposal, settings: &Settings) -> String {
    let origins = proposal
        .origins
        .iter()
        .map(|o| o.display())
        .collect::<Vec<_>>()
        .join("; ");
    let default_definition =
        settings::valid_label(&proposal.name).then(|| proposal.at_label(&proposal.name));
    let status = match (&proposal.normalized, &default_definition) {
        (Err(_), _) => "unsupported",
        (Ok(_), Some(Err(_))) => "refused at default label",
        (Ok(_), _) => "supported",
    };
    let mut text = format!(
        "source {}: {status}\n  origins: {origins}\n  comparison_hash: {}\n",
        quote_word(&proposal.name),
        proposal.comparison_hash.as_deref().unwrap_or("unavailable"),
    );
    match &proposal.normalized {
        Ok(server) => {
            text.push_str(&format!("  {}\n", env_names(server)));
            match default_definition {
                Some(Ok(server)) => {
                    let (stored_match, state) = match settings.mcp().server(&proposal.name) {
                        Some(stored) if stored.definition_hash == server.definition_hash => {
                            ("same", settings.mcp().state(stored))
                        }
                        Some(_) => ("changed", EntryState::Changed),
                        None => ("absent", EntryState::Pending),
                    };
                    text.push_str(&format!(
                        "  definition_hash: {}; state: {}; stored_match: {stored_match}; {}\n",
                        server.definition_hash,
                        state.as_str(),
                        if state == EntryState::Approved {
                            "approved stored snapshot"
                        } else {
                            "unapproved proposal"
                        },
                    ));
                }
                Some(Err(reason)) => {
                    text.push_str(&format!("  reason: {}\n", quote_word(reason)));
                }
                None => {
                    text.push_str("  source name is not a storage label; use --as <label>\n");
                }
            }
        }
        Err(reason) => {
            if let Some(names) = &proposal.env_names {
                text.push_str(&format!(
                    "  env: [{}]\n",
                    names
                        .iter()
                        .map(|name| quote_word(name))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if let Some(name) = &proposal.bearer_env {
                text.push_str(&format!("  bearer_env: {}\n", quote_word(name)));
            }
            text.push_str(&format!(
                "  reason: {}; cannot import this entry\n",
                quote_word(reason)
            ));
        }
    }
    text
}

/// Detailed grant payload. Only `Confirm` receives this text, never list or refusal output.
fn display_mcp(server: &McpServer) -> String {
    let mut shown = format!("MCP server {}\n", quote_word(&server.label));
    match &server.launch {
        McpLaunch::Stdio {
            program,
            args,
            env,
            cwd,
        } => {
            let mut words = env
                .iter()
                .map(|(k, v)| format!("{}={}", quote_word(k), quote_word(v)))
                .collect::<Vec<_>>();
            words.push(mcp_command_line(program, args));
            shown.push_str(&format!(
                "  transport: stdio\n  {}\n  cwd: {}\n",
                words.join(" "),
                quote_word(cwd)
            ));
        }
        McpLaunch::Http { url, bearer_env } => {
            shown.push_str(&format!(
                "  transport: http\n  url: {}\n  bearer_env: {}\n",
                quote_word(url),
                bearer_env
                    .as_deref()
                    .map(quote_word)
                    .unwrap_or_else(|| "none".into())
            ));
        }
    }
    shown.push_str(&indented(mcp_detail_lines(server)));
    shown.push_str(&format!("  definition_hash: {}\n", server.definition_hash));
    shown
}

fn confirmation(session: &mut Session, confirm: &mut dyn Confirm, shown: &str) -> Result<(), u8> {
    match confirm.confirm(shown) {
        Ok(true) => Ok(()),
        Ok(false) => {
            session.complain("not approved; settings.json is unchanged");
            Err(1)
        }
        Err(ConfirmError::NoTerminal) => {
            session.complain(
                "approve asks on a terminal, and none is attached: run it in your own shell",
            );
            Err(2)
        }
        Err(ConfirmError::Io(_)) => {
            session.complain("cannot ask on the terminal");
            Err(2)
        }
    }
}

fn mcp_document(original: &Loaded, settings: &Settings) -> Value {
    let mut document = write_document(original, settings);
    let root = document.as_object_mut().expect("accepted settings object");
    let mcp = root
        .entry("mcp")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .expect("accepted MCP object");
    mcp.entry("servers")
        .or_insert_with(|| serde_json::json!([]));
    mcp.entry("approvals")
        .or_insert_with(|| serde_json::json!({}));
    document
}

fn persist_mcp(session: &mut Session, original: &Loaded, document: &Value) -> u8 {
    match session.write_result(write_value(session.path, original, document)) {
        Ok(()) => 0,
        Err(code) => code,
    }
}

fn run_mcp(
    session: &mut Session,
    confirm: &mut dyn Confirm,
    original: &Loaded,
    settings: &Settings,
    action: &McpAction,
    inputs: Option<&Inputs>,
) -> u8 {
    let project = match action {
        McpAction::List { project }
        | McpAction::Approve {
            proposal: true,
            project,
            ..
        } => Some(project.as_deref()),
        _ => None,
    };
    let discovery = if let Some(project) = project {
        let captured;
        let inputs = match inputs {
            Some(inputs) => inputs,
            None => {
                captured = match Inputs::capture() {
                    Ok(inputs) => inputs,
                    Err(_) => {
                        session.complain("cannot capture discovery inputs");
                        return 2;
                    }
                };
                &captured
            }
        };
        match mcp_discovery::discover(project, inputs) {
            Ok(discovery) => {
                for line in &discovery.diagnostics {
                    session.complain(line);
                }
                Some(discovery)
            }
            Err(reason) => {
                session.complain(reason);
                return 2;
            }
        }
    } else {
        None
    };
    match action {
        McpAction::List { .. } => {
            session.say("stored MCP servers:");
            for server in settings.mcp().servers() {
                session.say(&format!(
                    "{}: {}; transport: {}; tools: [{}]; {}; definition_hash: {}",
                    quote_word(&server.label),
                    settings.mcp().state(server).as_str(),
                    server.transport().as_str(),
                    settings
                        .mcp()
                        .effective_tools(server)
                        .iter()
                        .map(|t| quote_word(t))
                        .collect::<Vec<_>>()
                        .join(", "),
                    env_names(server),
                    server.definition_hash,
                ));
            }
            session.say("discovered MCP proposals:");
            let proposals =
                mcp_discovery::variants(&discovery.expect("list discovery").proposals, None);
            let counts = name_counts(proposals.iter().map(|p| p.name.as_str()));
            for proposal in &proposals {
                session.say(proposal_metadata(proposal, settings).trim_end());
                if counts[proposal.name.as_str()] > 1 {
                    session.say("  ambiguous source; use --from claude|opencode");
                }
            }
            0
        }
        McpAction::Approve {
            name,
            proposal,
            label,
            from,
            ..
        } => {
            let (server, provenance) = if *proposal {
                let variants = mcp_discovery::variants(
                    &discovery.expect("proposal discovery").proposals,
                    *from,
                );
                let selected = variants
                    .iter()
                    .filter(|p| p.name == *name)
                    .collect::<Vec<_>>();
                if selected.len() != 1 || selected[0].normalized.is_err() {
                    session.complain(&format!("cannot select source {} in {}; use --from claude|opencode for supported family variants",
                        quote_word(name), from.map(Family::as_str).unwrap_or("all families")));
                    for variant in selected {
                        session.complain(proposal_metadata(variant, settings).trim_end());
                    }
                    return 1;
                }
                let effective = label.as_deref().unwrap_or(name);
                if !settings::valid_label(effective) {
                    session.complain("source name is not a storage label; use --as <label>");
                    return if label.is_some() { 2 } else { 1 };
                }
                let selected = selected[0];
                let server = match selected.at_label(effective) {
                    Ok(server) => server,
                    Err(reason) => {
                        session.complain(reason);
                        return 1;
                    }
                };
                let provenance = format!(
                    "source {}\n  origins: {}\n",
                    quote_word(name),
                    selected
                        .origins
                        .iter()
                        .map(|o| o.display())
                        .collect::<Vec<_>>()
                        .join("; ")
                );
                (server, provenance)
            } else {
                let Some(server) = settings.mcp().server(name) else {
                    session.complain("settings.json has no MCP server at that label");
                    return 1;
                };
                (server.clone(), String::new())
            };
            if settings.mcp().server(&server.label).is_some_and(|stored| {
                stored.definition_hash == server.definition_hash
                    && settings.mcp().state(stored) == EntryState::Approved
            }) {
                session.say(&format!(
                    "{} is already approved",
                    quote_word(&server.label)
                ));
                return 0;
            }
            if settings.mcp().server(&server.label).is_none()
                && settings.mcp().servers().len() >= settings::MCP_SERVERS_MAX
            {
                session.complain("mcp.servers already holds 16 definitions");
                return 1;
            }
            if let Err(code) = confirmation(session, confirm, &(provenance + &display_mcp(&server)))
            {
                return code;
            }
            let mut document = mcp_document(original, settings);
            if *proposal {
                let servers = document["mcp"]["servers"]
                    .as_array_mut()
                    .expect("servers array");
                let value =
                    serde_json::from_str(&server.canonical_json()).expect("canonical server");
                if let Some(index) = servers
                    .iter()
                    .position(|value| value["label"].as_str() == Some(&server.label))
                {
                    servers[index] = value;
                } else {
                    servers.push(value);
                }
            }
            document["mcp"]["approvals"][&server.label] =
                serde_json::json!({"hash":server.definition_hash, "tools":[]});
            persist_mcp(session, original, &document)
        }
        McpAction::Revoke(label) => {
            if !settings.mcp().approvals().contains_key(label) {
                session.complain("MCP server has no approval");
                return 1;
            }
            let mut document = mcp_document(original, settings);
            document["mcp"]["approvals"]
                .as_object_mut()
                .expect("approvals object")
                .remove(label);
            persist_mcp(session, original, &document)
        }
        McpAction::ApproveTool { label, tool } | McpAction::RevokeTool { label, tool } => {
            if !settings::valid_mcp_tool(tool) {
                session.complain("invalid MCP tool name");
                return 2;
            }
            let Some(approval) = settings.mcp().approvals().get(label) else {
                session.complain("MCP server has no approval");
                return 1;
            };
            let mut tools = approval.tools.clone();
            if matches!(action, McpAction::ApproveTool { .. }) {
                let Some(server) = settings
                    .mcp()
                    .server(label)
                    .filter(|server| settings.mcp().state(server) == EntryState::Approved)
                else {
                    session.complain(
                        "approve the current MCP server definition before granting a tool",
                    );
                    return 1;
                };
                if tools.iter().any(|name| name == tool) {
                    return 0;
                }
                if tools.len() >= settings::MCP_TOOLS_MAX {
                    session.complain("MCP server already has 64 approved tools");
                    return 1;
                }
                let shown = format!("MCP tool {}\n  label: {}\n  definition_hash: {}\n  No live catalog check is performed.\n",
                    quote_word(tool), quote_word(label), server.definition_hash);
                if let Err(code) = confirmation(session, confirm, &shown) {
                    return code;
                }
                tools.push(tool.clone());
                tools.sort();
            } else {
                let before = tools.len();
                tools.retain(|name| name != tool);
                if before == tools.len() {
                    session.complain("MCP tool has no approval");
                    return 1;
                }
            }
            let mut document = mcp_document(original, settings);
            if let Some(approval) = document["mcp"]["approvals"].get_mut(label) {
                approval["tools"] = serde_json::json!(tools);
            }
            persist_mcp(session, original, &document)
        }
    }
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
    fn display_shows_a_stream_entry_by_its_mode() {
        let text = r#"{"version":1,"cli":[{"label":"tail-log","program":"/usr/bin/tail","args":["-f","/var/log/x"],"mode":"stream"}]}"#;
        let settings = settings::parse(text).unwrap();
        let entry = &settings.entries()[0];
        let expected = format!(
            "tail-log: pending\n  /usr/bin/tail -f /var/log/x\n  cwd: the space directory\n  mode: stream (kept running while its panel is watched, and restarted when it exits)\n  definition hash: {}\n",
            entry.definition_hash
        );
        assert_eq!(display_entry(entry, EntryState::Pending), expected);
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

    #[test]
    fn an_edit_while_the_new_settings_are_staged_is_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("capr-stage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let original = "{\"version\":1}\n";
        std::fs::write(&path, original).unwrap();
        let outside = path.clone();
        host_files::staging::during(move || std::fs::write(&outside, "{\"edited\":1}").unwrap());
        let approvals = std::collections::BTreeMap::from([("gh".to_string(), "a".repeat(64))]);
        let outcome = write_approvals(&path, &Loaded::Text(original.to_string()), &approvals);
        assert!(matches!(outcome, Err(WriteFailure::Changed)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"edited\":1}");
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|name| name.to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_creation_compares_absence_after_staging_and_keeps_a_competing_file() {
        let dir = combined::testing::ShortTempDir::new();
        let path = dir.path().join("settings.json");
        let outside = path.clone();
        let competing = "{\"version\":1,\"cli\":[]}\n";
        host_files::staging::during(move || std::fs::write(outside, competing).unwrap());
        let outcome = write_value(&path, &Loaded::Missing, &serde_json::json!({"version":1}));
        assert!(matches!(outcome, Err(WriteFailure::Changed)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), competing);
        assert!(settings_lock_path(&path).exists());
        assert!(!std::fs::read_dir(dir.path()).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")));
    }

    #[test]
    fn listing_many_distinct_proposals_reads_each_name_once() {
        struct NoPrompt;
        impl Confirm for NoPrompt {
            fn confirm(&mut self, _: &str) -> Result<bool, ConfirmError> {
                panic!("listing never prompts")
            }
        }
        const DISTINCT: usize = 10_000;
        let dir = combined::testing::ShortTempDir::new();
        let project = dir.path().canonicalize().unwrap().join("project");
        std::fs::create_dir(&project).unwrap();
        let servers = (0..DISTINCT)
            .map(|i| {
                (
                    format!("s{i:05}"),
                    serde_json::json!({"type":"http","url":"https://example.test/mcp"}),
                )
            })
            .collect::<serde_json::Map<_, _>>();
        let claude = serde_json::json!({ "mcpServers": servers }).to_string();
        assert!(claude.len() <= SETTINGS_MAX_BYTES);
        std::fs::write(project.join(".mcp.json"), claude).unwrap();
        // One unequal same-name variant from the other family keeps a collision in the list.
        let opencode =
            serde_json::json!({"mcp":{"s00000":{"type":"remote","url":"https://other.test/mcp"}}});
        std::fs::write(project.join("opencode.json"), opencode.to_string()).unwrap();
        let inputs = Inputs {
            home: None,
            xdg_config_home: None,
            path: None,
            cwd: project,
        };

        let proposals = mcp_discovery::variants(
            &mcp_discovery::discover(None, &inputs).unwrap().proposals,
            None,
        );
        assert_eq!(proposals.len(), DISTINCT + 1);
        let mut reads = 0;
        let counts = name_counts(proposals.iter().map(|p| {
            reads += 1;
            p.name.as_str()
        }));
        assert_eq!(reads, proposals.len(), "each name is read exactly once");
        assert_eq!(counts.len(), DISTINCT);
        for (name, count) in &counts {
            assert_eq!(*count, if *name == "s00000" { 2 } else { 1 }, "{name}");
        }

        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run_with_inputs(
            &ApprovalsAction::Mcp(McpAction::List { project: None }),
            &dir.path().join("settings.json"),
            &mut NoPrompt,
            &mut out,
            &mut err,
            &inputs,
        );
        assert_eq!(code, 0);
        let out = String::from_utf8(out).unwrap();
        let blocks = out.split("\nsource ").skip(1).collect::<Vec<_>>();
        assert_eq!(blocks.len(), DISTINCT + 1);
        for (index, block) in blocks.iter().enumerate() {
            let expected = format!("s{:05}:", index.saturating_sub(1));
            assert!(block.starts_with(&expected), "{index}: {block}");
            assert_eq!(
                block
                    .trim_end()
                    .ends_with("\n  ambiguous source; use --from claude|opencode"),
                index < 2,
                "{index}: {block}"
            );
        }
    }
}
