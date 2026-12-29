//! `combine trust list|approve|revoke`: shows the plugin panels waiting for approval and records
//! the user's approval of an execution manifest in trust.json, and shows the saved approvals
//! of web pages and takes one back. A page is approved in the app only. The user approves in their own
//! terminal, after seeing the manifest the daemon hashed. The daemon is asked over its MCP
//! channel, one space at a time; only this module writes the approval.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use combine_protocol::ErrorCode;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::approvals::{quote_word, Confirm, ConfirmError};
use crate::daemon_tools::{self, Channel, ToolReply, ToolsError};
use crate::execution_manifest::{self, Manifest};
use crate::host_files;
use crate::trust_file::{
    parse_trust_file, ManifestApproval, Origin, PageGrant, PageRecord, TrustFile, TRUST_MAX_BYTES,
    TRUST_PATH_MAX_BYTES,
};

const TRUST_FILE: &str = "trust.json";
const TRUST_LOCK: &str = ".trust.json.lock";
/// How often a space that is still reading its files is asked again, and for how long.
const LOADING_RETRY: Duration = Duration::from_millis(100);
const LOADING_TRIES: u32 = 50;

/// What `combine trust` was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustAction {
    List,
    Approve(String),
    /// Takes back the approval of the web page in this panel.
    Revoke(String),
}

/// Whether `text` is a manifest hash: 64 lowercase hex digits.
pub fn valid_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Why a command stopped: a refusal exits 1, anything else exits 2.
enum Stop {
    Refused(String),
    Failed(String),
}

type Step<T> = Result<T, Stop>;

fn failed<T>(message: impl Into<String>) -> Step<T> {
    Err(Stop::Failed(message.into()))
}

fn refused<T>(message: impl Into<String>) -> Step<T> {
    Err(Stop::Refused(message.into()))
}

impl From<ToolsError> for Stop {
    fn from(e: ToolsError) -> Stop {
        Stop::Failed(e.to_string())
    }
}

/// A value as the display shows it: a string in double quotes with escapes, anything else as
/// JSON.
pub fn quote_value(value: &Value) -> String {
    let Value::String(text) = value else {
        return value.to_string();
    };
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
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

/// The manifest the daemon hashed, as the display shows it, with the hash of its text: what an
/// approval names.
struct Shown {
    hash: String,
    manifest: Manifest,
}

/// The manifest, or `None` when it holds anything the display doesn't show.
fn parse_manifest(text: &str) -> Option<Shown> {
    Some(Shown {
        hash: sha256_hex(text),
        manifest: execution_manifest::parse(text)?,
    })
}

/// One plugin panel as `list_panels` or `panel_status` shows it.
struct Panel {
    id: String,
    approved: bool,
    hash: String,
    unapproved: Vec<String>,
    params: Vec<Value>,
    manifest: Option<String>,
}

fn parse_panel(value: &Value) -> Option<Panel> {
    let trust = value.get("trust").filter(|trust| trust.is_object())?;
    Some(Panel {
        id: value.get("panel")?.as_str()?.to_owned(),
        approved: trust["state"] == "approved",
        hash: trust.get("manifest_hash")?.as_str()?.to_owned(),
        unapproved: trust["unapproved_settings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|key| key.as_str().map(str::to_owned))
            .collect(),
        params: value["params"].as_array().cloned().unwrap_or_default(),
        manifest: trust["manifest"].as_str().map(str::to_owned),
    })
}

/// Where the status says a parameter's value came from, when it gives that value.
fn level_of(status: &[Value], name: &str, value: &Value) -> String {
    let found = status
        .iter()
        .find(|param| param["name"] == name && param["value"] == *value);
    match found.and_then(|param| param["from"].as_str()) {
        Some("default") => "(default)".to_owned(),
        Some("panel") => "(panel)".to_owned(),
        Some("setting") => match found.and_then(|param| param["setting"].as_str()) {
            Some(key) => format!("(setting {key})"),
            None => "(level unknown)".to_owned(),
        },
        _ => "(level unknown)".to_owned(),
    }
}

/// The block of one panel waiting for approval. Every value shown, its hash included, is the
/// hashed manifest's; the panel's status adds only its ID, the level each parameter came from
/// and whether each setting value is approved already.
fn block(panel: &Panel, shown: &Shown) -> Vec<String> {
    let manifest = &shown.manifest;
    let mut lines = vec![format!(
        "{}: untrusted, {}",
        quote_word(&panel.id),
        manifest.reference()
    )];
    lines.push(format!("  plugin: {}", manifest.plugin_line()));
    lines.extend(execution_manifest::page_line(manifest));
    lines.push(execution_manifest::capabilities_line(manifest));
    lines.push(execution_manifest::paging_line(manifest));
    lines.extend(execution_manifest::kind_lines(manifest));
    lines.extend(execution_manifest::read_lines(manifest));
    if manifest.params.is_empty() {
        lines.push("  params: none".to_owned());
    } else {
        lines.push("  params:".to_owned());
        for (name, value) in &manifest.params {
            lines.push(format!(
                "    {name} = {} {}",
                quote_value(value),
                level_of(&panel.params, name, value)
            ));
        }
    }
    if manifest.settings.is_empty() {
        lines.push("  space settings read: none".to_owned());
    } else {
        lines.push("  space settings read:".to_owned());
        for (key, value) in &manifest.settings {
            let state = if panel.unapproved.contains(key) {
                "not approved yet"
            } else {
                "approved"
            };
            lines.push(format!("    {key} = {} ({state})", quote_value(value)));
        }
    }
    lines.push(format!("  manifest hash: {}", shown.hash));
    lines
}

/// What `approve` shows: the panel's block, with its space after the first line and the other
/// panels of the space with the same manifest before the hash.
fn sheet(panel: &Panel, shown: &Shown, also: &[String]) -> Vec<String> {
    let mut lines = block(panel, shown);
    lines.insert(1, format!("  space: {}", quote_word(&shown.manifest.space)));
    if !also.is_empty() {
        let at = lines.len() - 1;
        lines.insert(at, format!("  also: {}", also.join(", ")));
    }
    lines
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Whether the status's resolved parameters are the manifest's, by name and value.
fn params_agree(status: &[Value], manifest: &BTreeMap<String, Value>) -> bool {
    status.len() == manifest.len()
        && status.iter().all(|param| {
            param["name"]
                .as_str()
                .and_then(|name| manifest.get(name))
                .is_some_and(|value| *value == param["value"])
        })
}

struct Session<'a> {
    socket: &'a Path,
    trust_dir: &'a Path,
    /// `--project`, canonical, when given.
    project: Option<String>,
    out: &'a mut dyn Write,
}

impl Session<'_> {
    fn say(&mut self, line: &str) {
        let _ = writeln!(self.out, "{line}");
    }

    /// The spaces to ask, in order.
    fn spaces(&self) -> Step<Vec<String>> {
        match &self.project {
            Some(project) => Ok(vec![project.clone()]),
            None => Ok(daemon_tools::listed_spaces(self.socket)?),
        }
    }

    /// Opens a channel on `space` itself; `None` when the daemon can't open it for tools and
    /// the space was one of many. A path the daemon no longer lists, which it would answer for
    /// through the nearest listed space holding it, is reported like one it never listed: the
    /// trust calls never address another space than the one named.
    fn open(&mut self, space: &str) -> Step<Option<Channel>> {
        match Channel::open(self.socket, space) {
            Ok(channel) => Ok(Some(channel)),
            Err(
                ToolsError::Refused {
                    code: ErrorCode::UnknownCaller,
                    ..
                }
                | ToolsError::NotListed { .. },
            ) => match &self.project {
                Some(_) => refused(format!(
                    "the daemon lists no space at {}",
                    quote_word(space)
                )),
                None => {
                    self.say(&format!(
                        "space: {}: the daemon can't open it for tools",
                        quote_word(space)
                    ));
                    Ok(None)
                }
            },
            Err(e) => Err(e.into()),
        }
    }
}

/// Calls a tool; a space that is still loading is asked again for a while. An error result
/// comes back as `Err((code, message))`.
fn call(
    channel: &mut Channel,
    tool: &str,
    arguments: &Value,
) -> Step<Result<Value, (String, String)>> {
    for attempt in 0.. {
        let reply: ToolReply = channel.call(tool, arguments.clone())?;
        match reply.error() {
            None => return Ok(Ok(reply.body)),
            Some(("space_loading", _)) if attempt < LOADING_TRIES => {
                std::thread::sleep(LOADING_RETRY);
            }
            Some((code, message)) => return Ok(Err((code.to_owned(), message.to_owned()))),
        }
    }
    unreachable!("the loop returns")
}

/// The plugin panels `list_panels` shows, in id order, and whether the list was cut.
fn plugin_panels(channel: &mut Channel, space: &str) -> Step<(Vec<Panel>, bool)> {
    let body = match call(channel, "list_panels", &json!({}))? {
        Ok(body) => body,
        Err((_, message)) => {
            return failed(format!(
                "can't list the panels of {}: {message}",
                quote_word(space)
            ))
        }
    };
    let mut panels: Vec<Panel> = body["panels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(parse_panel)
        .collect();
    panels.sort_by(|a, b| a.id.cmp(&b.id));
    Ok((panels, body["truncated"] == true))
}

/// The status of one panel, with its manifest text.
fn status_of(channel: &mut Channel, id: &str) -> Step<Option<Panel>> {
    match call(channel, "panel_status", &json!({ "panel": id }))? {
        Ok(body) => Ok(parse_panel(&body)),
        Err((code, _)) if code == "unknown_panel" || code == "removed" => Ok(None),
        Err((_, message)) => failed(format!("can't read panel {}: {message}", quote_word(id))),
    }
}

fn list(session: &mut Session) -> Step<()> {
    let mut shown = 0;
    let mut cut = false;
    for space in session.spaces()? {
        let Some(mut channel) = session.open(&space)? else {
            continue;
        };
        let (panels, truncated) = plugin_panels(&mut channel, &space)?;
        cut |= truncated;
        let mut header = false;
        for panel in panels.iter().filter(|panel| !panel.approved) {
            let Some(status) = status_of(&mut channel, &panel.id)? else {
                continue;
            };
            let Some(manifest) = status.manifest.as_deref().and_then(parse_manifest) else {
                return failed(format!(
                    "the daemon's manifest for panel {} can't be read",
                    quote_word(&panel.id)
                ));
            };
            if shown > 0 {
                session.say("");
            }
            if !header {
                session.say(&format!("space: {}", quote_word(&space)));
                header = true;
            }
            for line in block(&status, &manifest) {
                session.say(&line);
            }
            shown += 1;
        }
    }
    if shown == 0 {
        session.say("no panel waits for approval");
    }
    if cut {
        session.say("the daemon's list was cut to fit one frame; some panels aren't shown");
    }
    Ok(())
}

/// The panel to approve and the other panels of its space that share the hash.
struct Found {
    status: Panel,
    manifest: Shown,
    also: Vec<String>,
}

fn find(session: &mut Session, hash: &str) -> Step<Result<Found, String>> {
    let mut cut = Vec::new();
    for space in session.spaces()? {
        let Some(mut channel) = session.open(&space)? else {
            continue;
        };
        let (panels, truncated) = plugin_panels(&mut channel, &space)?;
        let mut same = panels.iter().filter(|panel| panel.hash == hash);
        let Some(first) = same.next() else {
            if truncated {
                cut.push(quote_word(&space));
            }
            continue;
        };
        if first.approved {
            return Ok(Err(format!("{hash} is already approved")));
        }
        let also: Vec<String> = same.map(|panel| panel.id.clone()).collect();
        let Some(status) = status_of(&mut channel, &first.id)? else {
            continue;
        };
        let text = status.manifest.clone().unwrap_or_default();
        if sha256_hex(&text) != hash {
            return failed(format!(
                "the daemon's manifest for {hash} doesn't hash to it; nothing was approved"
            ));
        }
        let Some(manifest) = parse_manifest(&text) else {
            return failed(format!(
                "the daemon's manifest for {hash} holds something approve can't show; nothing was approved"
            ));
        };
        if !params_agree(&status.params, &manifest.manifest.params) {
            return failed(format!(
                "the daemon's panel status doesn't match the manifest for {hash}; nothing was approved"
            ));
        }
        return Ok(Ok(Found {
            status,
            manifest,
            also,
        }));
    }
    // A list cut to fit one frame shows only the first panels by ID: the hash may be past it.
    if !cut.is_empty() {
        let more = match &session.project {
            Some(_) => "",
            None => ". If the panel is in another project, name it with --project",
        };
        return failed(format!(
            "no panel the daemon listed has the execution manifest {hash}, but its list of the panels in {} was cut to fit one frame, so the search is incomplete; nothing was approved{more}",
            cut.join(", ")
        ));
    }
    Err(Stop::Refused(match &session.project {
        Some(project) => format!(
            "no panel in {} has the execution manifest {hash}",
            quote_word(project)
        ),
        None => format!("no panel in any space the daemon lists has the execution manifest {hash}"),
    }))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

fn trust_problem(path: &Path, kind: &str, detail: &str) -> Stop {
    Stop::Failed(format!(
        "{} can't be used ({kind}): {detail}",
        path.display()
    ))
}

/// The approvals of web pages trust.json holds, in `project` when one is named.
fn approved_pages(trust_dir: &Path, project: Option<&str>) -> Step<Vec<PageRecord>> {
    let path = trust_dir.join(TRUST_FILE);
    let bytes = host_files::read_bytes(&path, TRUST_MAX_BYTES)
        .map_err(|e| Stop::Failed(format!("cannot read {}: {e}", path.display())))?;
    let Some(bytes) = bytes else {
        return Ok(Vec::new());
    };
    let file =
        parse_trust_file(&bytes).map_err(|e| trust_problem(&path, e.kind.as_str(), &e.detail))?;
    let mut pages: Vec<PageRecord> = file
        .pages()
        .iter()
        .filter(|page| page.grant != PageGrant::Revoked)
        .filter(|page| project.is_none_or(|project| project == page.space))
        .cloned()
        .collect();
    pages.sort_by(|a, b| (&a.space, &a.panel).cmp(&(&b.space, &b.panel)));
    Ok(pages)
}

fn page_block(page: &PageRecord) -> Vec<String> {
    let grant = match (page.grant, page.origin) {
        (PageGrant::Version, _) => "for one version, given by you",
        (_, Origin::Agent) => "for a page made here by an agent, with its later changes",
        (_, Origin::User) => "given by you, with its later changes",
    };
    let sites = match page.hosts.to_list() {
        sites if sites.is_empty() => "none".to_owned(),
        sites if sites == ["*"] => "every site".to_owned(),
        sites => sites.join(", "),
    };
    vec![
        format!(
            "{}: saved approval of a web page, {grant}",
            quote_word(&page.panel)
        ),
        format!("  space: {}", quote_word(&page.space)),
        format!("  sites: {sites}"),
    ]
}

/// The saved approvals of web pages, after what `list` showed of the plugin panels. They come from
/// trust.json, so they show with no daemon running too, and say nothing of the pages as they are
/// now.
fn list_pages(session: &mut Session) -> Step<()> {
    for page in approved_pages(session.trust_dir, session.project.as_deref())? {
        session.say("");
        for line in page_block(&page) {
            session.say(&line);
        }
    }
    Ok(())
}

/// Takes the approval of a web page back. A running daemon sees the file change and tells the
/// apps.
fn revoke(session: &mut Session, panel: &str) -> Step<()> {
    let pages: Vec<PageRecord> = approved_pages(session.trust_dir, session.project.as_deref())?
        .into_iter()
        .filter(|page| page.panel == panel)
        .collect();
    let page = match pages.as_slice() {
        [page] => page,
        [] => {
            return refused(format!(
                "no approved web page has the panel ID {}",
                quote_word(panel)
            ))
        }
        many => {
            let spaces: Vec<String> = many.iter().map(|page| quote_word(&page.space)).collect();
            return refused(format!(
                "{} has a web page in {}: name one with --project",
                quote_word(panel),
                spaces.join(", ")
            ));
        }
    };
    let shown = format!("{} in {}", quote_word(panel), quote_word(&page.space));
    let revoked = change_trust(session.trust_dir, "revoke", |file| {
        match file.page(&page.space, panel) {
            Some(now) => file.with_page(PageRecord {
                grant: PageGrant::Revoked,
                ..now.clone()
            }),
            None => file.clone(),
        }
    })?;
    session.say(&if revoked {
        format!(
            "revoked the web page {shown} in trust.json; a running daemon closes it once it sees the change"
        )
    } else {
        format!("the web page {shown} isn't approved any more")
    });
    Ok(())
}

/// Records the approval under the trust lock. `Ok(false)` means the hash was already approved.
fn record(trust_dir: &Path, approval: ManifestApproval) -> Step<bool> {
    change_trust(trust_dir, "approve", |file| file.with_approval(approval))
}

/// Changes trust.json under its lock. `Ok(false)` means there was nothing to change.
fn change_trust(
    trust_dir: &Path,
    action: &str,
    change: impl FnOnce(&TrustFile) -> TrustFile,
) -> Step<bool> {
    let path = trust_dir.join(TRUST_FILE);
    let write_error = |e: io::Error| Stop::Failed(format!("cannot write {}: {e}", path.display()));
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(trust_dir)
        .map_err(write_error)?;
    let lock = host_files::lock_beside(&path, TRUST_LOCK).map_err(write_error)?;
    let read_error = |e: io::Error| Stop::Failed(format!("cannot read {}: {e}", path.display()));
    let first = host_files::read_bytes(&path, TRUST_MAX_BYTES).map_err(read_error)?;
    let current = match &first {
        None => TrustFile::empty(),
        Some(bytes) => {
            parse_trust_file(bytes).map_err(|e| trust_problem(&path, e.kind.as_str(), &e.detail))?
        }
    };
    let next = change(&current);
    let encoded = next.encode();
    if encoded == current.encode() && first.is_some() {
        return Ok(false);
    }
    if encoded.len() > TRUST_MAX_BYTES {
        return failed(format!(
            "the new trust.json would be over {TRUST_MAX_BYTES} bytes"
        ));
    }
    parse_trust_file(encoded.as_bytes())
        .map_err(|e| trust_problem(&path, e.kind.as_str(), &e.detail))?;
    let staged = host_files::stage_0600(&path, encoded.as_bytes()).map_err(write_error)?;
    let now = host_files::read_bytes(&path, TRUST_MAX_BYTES).map_err(read_error)?;
    if now != first {
        return refused(format!("trust.json changed; run {action} again"));
    }
    staged.commit().map_err(write_error)?;
    drop(lock);
    Ok(true)
}

fn approve(session: &mut Session, confirm: &mut dyn Confirm, hash: &str) -> Step<()> {
    let found = match find(session, hash)? {
        Ok(found) => found,
        Err(done) => {
            session.say(&done);
            return Ok(());
        }
    };
    let shown = sheet(&found.status, &found.manifest, &found.also).join("\n") + "\n";
    match confirm.confirm(&shown) {
        Ok(true) => {}
        Ok(false) => return refused("not approved; trust.json is unchanged"),
        Err(ConfirmError::NoTerminal) => {
            return failed(
                "approve asks on a terminal, and none is attached: run it in your own shell",
            )
        }
        Err(ConfirmError::Io(e)) => return failed(format!("cannot ask on the terminal: {e}")),
    }
    let space = found.manifest.manifest.space;
    if space.len() > TRUST_PATH_MAX_BYTES {
        return failed("the manifest's space path is too long to record");
    }
    let approval = ManifestApproval {
        hash: hash.to_owned(),
        space,
        panel: found.status.id,
        origin: Origin::User,
        at_ms: now_ms(),
        settings: found.manifest.manifest.settings.into_iter().collect(),
    };
    if record(session.trust_dir, approval)? {
        session.say(&format!("approved {hash}"));
    } else {
        session.say(&format!("{hash} is already approved"));
    }
    Ok(())
}

/// `--project` as the canonical path of a folder with a UTF-8 path.
fn project_space(project: &Path) -> Step<String> {
    fs::canonicalize(project)
        .ok()
        .filter(|path| path.is_dir())
        .and_then(|path| path.to_str().map(str::to_owned))
        .map_or_else(
            || {
                failed(format!(
                    "--project {} isn't a folder",
                    quote_word(&project.to_string_lossy())
                ))
            },
            Ok,
        )
}

/// Runs one `combine trust` action against the daemon at `socket`, with trust.json in
/// `trust_dir`. Returns the exit code: 0 done, 1 refused or declined, 2 usage, daemon, config or
/// IO.
pub fn run(
    action: &TrustAction,
    project: Option<&Path>,
    socket: &Path,
    trust_dir: &Path,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    // A project whose folder is gone can still have a page to revoke.
    let named = match (project, action) {
        (Some(path), TrustAction::Revoke(_)) if !path.exists() => {
            Ok(Some(path.to_string_lossy().into_owned()))
        }
        _ => project_space_opt(project),
    };
    let result = named.and_then(|project| {
        let mut session = Session {
            socket,
            trust_dir,
            project,
            out,
        };
        match action {
            TrustAction::List => {
                let panels = list(&mut session);
                list_pages(&mut session).and(panels)
            }
            TrustAction::Revoke(panel) => revoke(&mut session, panel),
            TrustAction::Approve(hash) => approve(&mut session, confirm, hash),
        }
    });
    match result {
        Ok(()) => 0,
        Err(Stop::Refused(message)) => {
            let _ = writeln!(err, "combine: {message}");
            1
        }
        Err(Stop::Failed(message)) => {
            let _ = writeln!(err, "combine: {message}");
            2
        }
    }
}

fn project_space_opt(project: Option<&Path>) -> Step<Option<String>> {
    project.map(project_space).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_value_vectors() {
        for (value, expected) in [
            (json!("plain"), r#""plain""#),
            (json!("a\"b\\c"), r#""a\"b\\c""#),
            (json!("l1\nl2\r\t"), r#""l1\nl2\r\t""#),
            (json!("é"), r#""\u{00E9}""#),
            (json!("\u{7f}"), r#""\u{007F}""#),
            (json!("\u{1F600}"), r#""\u{1F600}""#),
            (json!("$`"), r#""$`""#),
            (json!(100), "100"),
            (json!(true), "true"),
            (json!(1.5), "1.5"),
        ] {
            assert_eq!(quote_value(&value), expected, "{value}");
        }
    }

    #[test]
    fn a_hash_is_64_lowercase_hex_digits() {
        assert!(valid_hash(&"a1".repeat(32)));
        assert!(!valid_hash(&"A1".repeat(32)));
        assert!(!valid_hash(&"a".repeat(63)));
        assert!(!valid_hash(&"g".repeat(64)));
    }

    /// The cases the app's approval sheet is checked against: the same input, the same lines.
    #[test]
    fn approval_sheet_lines_match_the_app_fixture() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../app/web/test/fixtures/approval-sheet.json"
        );
        let text = fs::read_to_string(path).expect("fixture is readable");
        let cases: Value = serde_json::from_str(&text).expect("fixture is JSON");
        let cases = cases.as_array().expect("an array of cases");
        assert!(!cases.is_empty());
        for case in cases {
            let input = &case["input"];
            let name = case["name"].as_str().expect("a name");
            let manifest_text = input["manifest"].as_str().expect("manifest text");
            let shown = parse_manifest(manifest_text).map(|manifest| {
                let panel = Panel {
                    id: input["panel"].as_str().expect("panel").to_owned(),
                    approved: input["approved"] == json!(true),
                    hash: input["manifestHash"].as_str().expect("hash").to_owned(),
                    unapproved: input["unapprovedSettings"]
                        .as_array()
                        .expect("unapprovedSettings")
                        .iter()
                        .map(|key| key.as_str().expect("a key").to_owned())
                        .collect(),
                    params: input["params"].as_array().expect("params").clone(),
                    manifest: Some(manifest_text.to_owned()),
                };
                let also: Vec<String> = input["also"]
                    .as_array()
                    .expect("also")
                    .iter()
                    .map(|id| id.as_str().expect("an ID").to_owned())
                    .collect();
                sheet(&panel, &manifest, &also)
            });
            let expected = match &case["lines"] {
                Value::Null => None,
                lines => Some(
                    lines
                        .as_array()
                        .expect("lines")
                        .iter()
                        .map(|line| line.as_str().expect("a line").to_owned())
                        .collect::<Vec<_>>(),
                ),
            };
            assert_eq!(shown, expected, "{name}");
        }
    }

    fn approval(hash: &str) -> ManifestApproval {
        ManifestApproval {
            hash: hash.to_owned(),
            space: "/work/p".to_owned(),
            panel: "p1".to_owned(),
            origin: Origin::User,
            at_ms: 1,
            settings: Default::default(),
        }
    }

    #[test]
    fn an_edit_while_the_approval_is_staged_is_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("combine-trust-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(TRUST_FILE);
        fs::write(&path, TrustFile::empty().encode()).unwrap();
        let other = TrustFile::empty().with_approval(approval(&"b".repeat(64)));
        let edited = other.encode();
        let target = path.clone();
        let text = edited.clone();
        host_files::staging::during(move || fs::write(target, text).unwrap());
        let result = record(&dir, approval(&"a".repeat(64)));
        assert!(
            matches!(result, Err(Stop::Refused(ref m)) if m == "trust.json changed; run approve again")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
        assert!(matches!(record(&dir, approval(&"a".repeat(64))), Ok(true)));
        assert!(matches!(record(&dir, approval(&"a".repeat(64))), Ok(false)));
        fs::remove_dir_all(&dir).unwrap();
    }
}
