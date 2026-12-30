//! herdr-core's JSON-RPC messages, as serde types and pure mappings to Combine's own types.
//!
//! Payload shapes follow `hc schema` for calls, and the committed capture for events (see
//! `events.rs`). Unknown fields are ignored everywhere so a newer core can add them.

use std::collections::BTreeMap;

use combine_protocol::{Display, Fidelity, TermId};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;
use serde_json::{json, Value};

use super::PREFIX;
use crate::model::{
    plain_name, Foreground, SpawnSpec, TermGroup, TermInfo, TermState, GROUP_KEY_MAX_BYTES,
};
use crate::ports::{AttachEvent, BackendError};

/// The protocol generation this client speaks.
pub(super) const PROTOCOL_GENERATION: u64 = 1;

/// Methods the adapter calls; `hello` must list them all.
const REQUIRED_METHODS: [&str; 5] = [
    "terminal.attach",
    "terminal.list",
    "terminal.run",
    "terminal.kill",
    "events.subscribe",
];

/// An error reply: the JSON-RPC code and message, and herdr-core's stable `data.kind`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RpcError {
    pub code: i64,
    pub message: String,
    pub kind: Option<String>,
}

impl RpcError {
    pub(super) fn to_backend_error(&self, id: &TermId) -> BackendError {
        match self.kind.as_deref() {
            Some("not_found") => BackendError::UnknownTerminal(id.clone()),
            Some("machine_unknown") => BackendError::RemoteTerminal(id.clone()),
            _ => self.to_failure(),
        }
    }

    pub(super) fn to_failure(&self) -> BackendError {
        match &self.kind {
            Some(kind) => BackendError::Failed(format!("{kind}: {}", self.message)),
            None => BackendError::Failed(self.message.clone()),
        }
    }
}

pub(super) fn request(id: u64, method: &str, params: Value) -> Vec<u8> {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
        .to_string()
        .into_bytes()
}

/// The plain-text line that opens every connection and switches it to framed mode.
pub(super) fn hello_line() -> String {
    let mut line = json!({
        "jsonrpc": "2.0",
        "id": 0,
        "method": "hello",
        "params": {"framed": true, "generation": PROTOCOL_GENERATION},
    })
    .to_string();
    line.push('\n');
    line
}

/// A reply to a call: its id, and the result or the error.
pub(super) fn parse_response(message: &[u8]) -> Option<(u64, Result<Value, RpcError>)> {
    let value: Value = serde_json::from_slice(message).ok()?;
    let id = value.get("id")?.as_u64()?;
    if let Some(error) = value.get("error") {
        return Some((id, Err(parse_error(error))));
    }
    Some((id, Ok(value.get("result").cloned().unwrap_or(Value::Null))))
}

/// On the dedicated connections, route by id without materializing the result. An ambiguous
/// or unreadable id doesn't address a pending call.
pub(super) fn raw_response_id(message: &[u8]) -> Option<u64> {
    #[derive(Deserialize)]
    struct Id {
        id: u64,
    }
    let raw = serde_json::from_slice::<&RawValue>(message).ok()?;
    Some(raw_object::<Id>(raw)?.id)
}

/// Decode selected fields while leaving the rest (including the original number tokens) alone.
pub(super) fn raw_object<'a, T: Deserialize<'a>>(raw: &'a RawValue) -> Option<T> {
    let text = raw.get();
    if !text.starts_with('{') {
        return None;
    }
    serde_json::from_str(text).ok()
}

/// With `default`, distinguish a missing member from a present JSON null and reject duplicates.
pub(super) fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
struct RawResponse<'a> {
    jsonrpc: String,
    id: u64,
    #[serde(borrow, default, deserialize_with = "present")]
    result: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present")]
    error: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct RawError<'a> {
    code: i64,
    message: String,
    #[serde(borrow)]
    data: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct ErrorKind {
    #[serde(default, deserialize_with = "present")]
    kind: Option<String>,
}

pub(super) fn raw_response(message: &[u8], id: u64) -> Option<Result<&RawValue, RpcError>> {
    let response: RawResponse<'_> = raw_object(serde_json::from_slice(message).ok()?)?;
    if response.jsonrpc != "2.0" || response.id != id {
        return None;
    }
    match (response.result, response.error) {
        (Some(result), None) => Some(Ok(result)),
        (None, Some(error)) => {
            let RawError {
                code,
                message,
                data,
            } = raw_object(error)?;
            let kind = match data.filter(|data| data.get().starts_with('{')) {
                Some(data) => raw_object::<ErrorKind>(data)?.kind,
                None => None,
            };
            Some(Err(RpcError {
                code,
                message,
                kind,
            }))
        }
        _ => None,
    }
}

pub(super) fn raw_request(
    id: u64,
    method: &str,
    params: impl Serialize,
) -> serde_json::Result<Vec<u8>> {
    #[derive(Serialize)]
    struct Request<'a, T> {
        jsonrpc: &'static str,
        id: u64,
        method: &'a str,
        params: T,
    }
    serde_json::to_vec(&Request {
        jsonrpc: "2.0",
        id,
        method,
        params,
    })
}

fn parse_error(error: &Value) -> RpcError {
    RpcError {
        code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
        message: error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown error")
            .to_string(),
        kind: error
            .pointer("/data/kind")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

/// What `hello` told us about the core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Hello {
    pub version: String,
    pub features: Vec<String>,
    /// The methods the core lists.
    pub methods: Vec<String>,
    /// The core's permanent id, when `hello` carried a usable one.
    pub core_id: Option<String>,
}

impl Hello {
    pub(super) fn has_feature(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }

    pub(super) fn has_method(&self, method: &str) -> bool {
        self.methods.iter().any(|m| m == method)
    }
}

#[derive(Deserialize)]
struct HelloResult {
    generation: u64,
    version: String,
    framed: bool,
    #[serde(default)]
    methods: Vec<String>,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default)]
    core: Value,
}

/// The longest core id kept, in bytes.
const MAX_CORE_ID_LEN: usize = 128;

/// The core's id from `hello`'s `core` object, or `None` unless it is 1 to 128 bytes with no `/`
/// and no control character: the id becomes part of a layout tab ID.
fn core_id(core: &Value) -> Option<String> {
    let id = core.get("id")?.as_str()?;
    let usable = !id.is_empty()
        && id.len() <= MAX_CORE_ID_LEN
        && !id.chars().any(|c| c == '/' || c.is_control());
    usable.then(|| id.to_string())
}

/// Reads the reply line to `hello`. Anything but generation 1, framed, with every required
/// method, is a refusal.
pub(super) fn parse_hello(line: &[u8]) -> Result<Hello, BackendError> {
    let value: Value = serde_json::from_slice(line)
        .map_err(|error| BackendError::Failed(format!("unreadable hello reply: {error}")))?;
    if let Some(error) = value.get("error") {
        let error = parse_error(error);
        return Err(BackendError::Failed(match error.kind {
            Some(kind) => format!("herdr-core refused hello: {kind}"),
            None => format!("herdr-core refused hello: {}", error.message),
        }));
    }
    let result = value
        .get("result")
        .cloned()
        .ok_or_else(|| BackendError::Failed("hello reply has no result".to_string()))?;
    let hello: HelloResult = serde_json::from_value(result)
        .map_err(|error| BackendError::Failed(format!("unreadable hello result: {error}")))?;
    if hello.generation != PROTOCOL_GENERATION {
        return Err(BackendError::Failed(format!(
            "herdr-core speaks protocol generation {}, not {PROTOCOL_GENERATION}",
            hello.generation
        )));
    }
    if !hello.framed {
        return Err(BackendError::Failed(
            "herdr-core did not switch to framed mode".to_string(),
        ));
    }
    if let Some(missing) = REQUIRED_METHODS
        .iter()
        .find(|method| !hello.methods.iter().any(|m| m == *method))
    {
        return Err(BackendError::Failed(format!(
            "herdr-core lacks the method {missing}"
        )));
    }
    Ok(Hello {
        version: hello.version,
        features: hello.features,
        methods: hello.methods,
        core_id: core_id(&hello.core),
    })
}

/// A terminal as herdr-core reports it.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct WireTerminal {
    pub address: String,
    #[serde(default)]
    pub argv: Vec<String>,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub cols: u16,
    #[serde(default)]
    pub rows: u16,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub created_ms: u64,
    #[serde(default)]
    pub screen: String,
    #[serde(default)]
    pub status: Option<Value>,
    #[serde(default)]
    pub status_ms: Option<Value>,
    #[serde(default)]
    pub turn: Option<Value>,
    #[serde(default)]
    pub title: Option<Value>,
    /// `{ argv, cwd, name, pid }` of what runs in it now; `null` once it has finished. Read
    /// loosely, so an odd value never costs the rest of the terminal.
    #[serde(default)]
    pub foreground: Option<Value>,
}

/// herdr's space ID, which the herdr app writes on every terminal it manages, shared by all the
/// tabs of one herdr space.
pub(super) const HERDR_SPACE_LABEL: &str = "herdr.space";
/// herdr's `"<space name> / <tab name>"`.
pub(super) const WHERE_LABEL: &str = "where";
/// What splits `where`'s space part from its tab part: its first occurrence only.
pub(super) const WHERE_SEPARATOR: &str = " / ";
/// The longest `herdr.space` or `where` label read; a longer one counts as absent.
pub(super) const GROUP_LABEL_MAX_BYTES: usize = GROUP_KEY_MAX_BYTES;

/// The herdr space a terminal is in, from the herdr app's labels: its `herdr.space` key and
/// `where`'s space and tab parts, as written. `None` without a `herdr.space` that is at most
/// [`GROUP_LABEL_MAX_BYTES`] and not blank. A `where` that is too long, or has no ` / `, names
/// neither part.
pub(super) fn group_of(labels: &BTreeMap<String, String>) -> Option<TermGroup> {
    let label = |key: &str| {
        labels
            .get(key)
            .filter(|value| value.len() <= GROUP_LABEL_MAX_BYTES)
    };
    let key = label(HERDR_SPACE_LABEL).filter(|key| TermGroup::usable_key(key))?;
    let (space_name, tab_name) =
        match label(WHERE_LABEL).and_then(|w| w.split_once(WHERE_SEPARATOR)) {
            Some((space, tab)) => (Some(space.to_string()), Some(tab.to_string())),
            None => (None, None),
        };
    Some(TermGroup {
        key: key.clone(),
        space_name,
        tab_name,
    })
}

/// The folder a `foreground` value names, as the OS resolved it.
pub(super) fn foreground_cwd(foreground: &Value) -> Option<String> {
    foreground
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The program a `foreground` value names. `None` unless it has a pid and every argument, so
/// nothing is decided on part of a command line.
fn foreground_program(foreground: &Value) -> Option<Foreground> {
    let pid = u32::try_from(foreground.get("pid")?.as_u64()?).ok()?;
    let argv = foreground
        .get("argv")?
        .as_array()?
        .iter()
        .map(|argument| argument.as_str().map(str::to_string))
        .collect::<Option<Vec<String>>>()?;
    (pid > 0 && !argv.is_empty()).then_some(Foreground { pid, argv })
}

/// `hc:<address>`.
pub(super) fn term_id(address: &str) -> TermId {
    TermId(format!("{PREFIX}:{address}"))
}

/// The address of an `hc:` ID; `None` for another prefix or an empty address.
pub(super) fn address_of(id: &TermId) -> Option<&str> {
    id.0.strip_prefix(PREFIX)
        .and_then(|rest| rest.strip_prefix(':'))
        .filter(|address| !address.is_empty())
}

/// An address on another machine, like `work/t1`.
pub(super) fn is_remote(address: &str) -> bool {
    address.contains('/')
}

impl WireTerminal {
    /// The core's count of turns, 0 when it says none.
    pub(super) fn turn_count(&self) -> u64 {
        self.turn.as_ref().and_then(Value::as_u64).unwrap_or(0)
    }

    pub(super) fn to_info(&self) -> TermInfo {
        let finished = self.state == "finished";
        let agent = match &self.status {
            Some(status) if !finished => super::status::agent_from(
                status,
                self.turn_count(),
                self.status_ms.as_ref().and_then(Value::as_u64),
            ),
            _ => None,
        };
        let mut info = TermInfo {
            id: term_id(&self.address),
            cwd: self.cwd.clone(),
            argv: self.argv.clone(),
            state: if self.state == "finished" {
                TermState::Exited {
                    exit_code: self.exit_code,
                }
            } else {
                TermState::Running
            },
            labels: self.labels.clone(),
            cols: self.cols,
            rows: self.rows,
            title: self
                .title
                .as_ref()
                .and_then(Value::as_str)
                .filter(|title| !title.is_empty())
                .map(str::to_string),
            agent,
            foreground_cwd: self.foreground.as_ref().and_then(foreground_cwd),
            group: group_of(&self.labels),
        };
        info.normalize();
        info
    }
}

/// `inexact` after a core crash; anything else is exact.
pub(super) fn fidelity_of(screen: &str) -> Fidelity {
    if screen == "inexact" {
        Fidelity::Inexact
    } else {
        Fidelity::Exact
    }
}

/// The terminals of a `terminal.list` result, as the core sent them.
fn wire_terminals(result: &Value) -> Result<Vec<WireTerminal>, BackendError> {
    let terminals = result
        .get("terminals")
        .cloned()
        .ok_or_else(|| BackendError::Failed("terminal.list has no terminals".to_string()))?;
    serde_json::from_value(terminals)
        .map_err(|error| BackendError::Failed(format!("unreadable terminal list: {error}")))
}

/// The local terminals of a `terminal.list` result, in the core's order.
pub(super) fn list_result(result: &Value) -> Result<Vec<TermInfo>, BackendError> {
    Ok(wire_terminals(result)?
        .iter()
        .filter(|terminal| !is_remote(&terminal.address))
        .map(WireTerminal::to_info)
        .collect())
}

/// What runs in the foreground of the terminal at `address`, by a `terminal.list` result.
/// `None` for a terminal the result doesn't list, or one with nothing running.
pub(super) fn foreground_result(
    result: &Value,
    address: &str,
) -> Result<Option<Foreground>, BackendError> {
    Ok(wire_terminals(result)?
        .iter()
        .find(|terminal| terminal.address == address)
        .and_then(|terminal| terminal.foreground.as_ref())
        .and_then(foreground_program))
}

/// Parameters of `terminal.run`. Never `on`: the daemon starts terminals on its own machine
/// only.
pub(super) fn run_params(spec: &SpawnSpec) -> Value {
    json!({
        "argv": spec.argv,
        "cwd": spec.cwd,
        "env": spec.env,
        "labels": run_labels(spec),
        "size": {"cols": spec.cols, "rows": spec.rows},
        "no_parent": true,
    })
}

/// The labels a new terminal starts with: the spec's own, and for a spec with a usable group,
/// `herdr.space` set to its key, and `where` when the group names its space. The herdr app shows
/// a terminal carrying `herdr.space` as a new tab of that herdr space, and the label makes it the
/// group's again when it's listed. A `herdr.space` or `where` the spec already has (from a
/// template's own `labels`) is kept as written, and no `herdr.tab` is written: herdr picks the
/// tab.
fn run_labels(spec: &SpawnSpec) -> BTreeMap<String, String> {
    let mut labels = spec.labels.clone();
    let group = spec
        .group
        .as_ref()
        .filter(|group| TermGroup::usable_key(&group.key));
    let Some(group) = group.filter(|_| !labels.contains_key(HERDR_SPACE_LABEL)) else {
        return labels;
    };
    labels.insert(HERDR_SPACE_LABEL.to_string(), group.key.clone());
    if let Some(place) = group.space_name.as_deref().and_then(|name| place(name, "")) {
        labels.entry(WHERE_LABEL.to_string()).or_insert(place);
    }
    labels
}

/// The `where` of a terminal in `tab` of `space`, as the herdr app writes it. `tab` is empty for
/// a terminal that has no tab yet: the app gives it one, and until then its name is its
/// program's. `None` for a blank space name, for a label too long to be read, and for control
/// characters, and for a space name that would be read as another one (herdr's document can have
/// these): the terminal then goes without, as nothing may fail over its place.
pub(super) fn place(space: &str, tab: &str) -> Option<String> {
    let place = format!("{space}{WHERE_SEPARATOR}{tab}");
    let fits = place.len() <= GROUP_LABEL_MAX_BYTES && !place.contains(char::is_control);
    (fits && told_from_tab(space) && !plain_name(space).is_empty()).then_some(place)
}

/// Whether a `where` with this space name is read as having it: it is split on its first
/// [`WHERE_SEPARATOR`].
pub(super) fn told_from_tab(space: &str) -> bool {
    format!("{space}{WHERE_SEPARATOR}")
        .split_once(WHERE_SEPARATOR)
        .is_some_and(|(read, _)| read == space)
}

/// The address `terminal.run` started.
pub(super) fn run_result(result: &Value) -> Result<String, BackendError> {
    let address = result
        .get("address")
        .and_then(Value::as_str)
        .ok_or_else(|| BackendError::Failed("terminal.run returned no address".to_string()))?;
    if is_remote(address) {
        return Err(BackendError::Failed(format!(
            "terminal.run started {address} on another machine"
        )));
    }
    Ok(address.to_string())
}

pub(super) fn naming_space(params: &Value) -> Option<&str> {
    params
        .get("labels")?
        .get(HERDR_SPACE_LABEL)?
        .as_str()
        .filter(|key| TermGroup::usable_key(key))
}

fn is_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// Combine's display facts as herdr-core's `Display`: a colour that isn't `#rrggbb` and a cell
/// size with a zero side become `null`.
pub(super) fn display_json(display: &Display) -> Value {
    let color = |value: &str| {
        if is_color(value) {
            Value::String(value.to_ascii_lowercase())
        } else {
            Value::Null
        }
    };
    let cell = if display.cell_width > 0 && display.cell_height > 0 {
        json!([display.cell_width, display.cell_height])
    } else {
        Value::Null
    };
    json!({
        "fg": color(&display.foreground),
        "bg": color(&display.background),
        "cursor": color(&display.cursor_color),
        "cell": cell,
    })
}

pub(super) struct AttachParams<'a> {
    pub address: &'a str,
    pub cols: u16,
    pub rows: u16,
    pub display: &'a Display,
    pub history: u32,
    pub observe: bool,
    pub resize_notifications: bool,
    pub resumed: bool,
}

pub(super) fn attach_params(params: &AttachParams<'_>) -> Value {
    json!({
        "terminal": params.address,
        "cols": params.cols,
        "rows": params.rows,
        "display": display_json(params.display),
        "history": params.history,
        "observe": params.observe,
        "resize_notifications": params.resize_notifications,
        "resumed": params.resumed,
    })
}

#[derive(Debug, Deserialize)]
pub(super) struct AttachResult {
    pub channel: u32,
    pub terminal: WireTerminal,
    #[serde(default)]
    pub resize_notifications: bool,
    #[serde(default)]
    pub automatic_input: bool,
}

pub(super) fn parse_attach_result(result: Value) -> Result<AttachResult, BackendError> {
    serde_json::from_value(result)
        .map_err(|error| BackendError::Failed(format!("unreadable attach result: {error}")))
}

/// What a CLOSE frame from the core means. A holder that died took the program with it:
/// that is `Lost`. Any other reason is the program ending.
pub(super) fn close_event(payload: &[u8]) -> AttachEvent {
    let reason = serde_json::from_slice::<Value>(payload)
        .ok()
        .and_then(|value| {
            value
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    match reason.as_deref() {
        Some("holder_lost") => AttachEvent::Lost,
        _ => AttachEvent::Closed(combine_protocol::CloseReason::Exited),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello_reply(generation: u64, framed: bool, features: &[&str], methods: &[&str]) -> Vec<u8> {
        json!({
            "jsonrpc": "2.0",
            "id": 0,
            "result": {
                "generation": generation,
                "version": "0.1.21",
                "framed": framed,
                "core": {"id": "x", "name": "y"},
                "methods": methods,
                "features": features,
            }
        })
        .to_string()
        .into_bytes()
    }

    fn all_methods() -> Vec<&'static str> {
        let mut methods = REQUIRED_METHODS.to_vec();
        methods.push("hello");
        methods
    }

    fn terminal(address: &str, state: &str) -> Value {
        json!({
            "address": address,
            "argv": ["/bin/sh"],
            "cwd": "/tmp",
            "labels": {"a": "b"},
            "cols": 80,
            "rows": 24,
            "state": state,
            "exit_code": null,
            "created_ms": 7,
            "screen": "exact",
            "pid": 5,
            "unknown_field": [1, 2],
        })
    }

    fn labels(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// herdr's labels make the group; `where` splits on its first ` / ` only.
    #[test]
    fn the_herdr_labels_make_the_group() {
        let group = group_of(&labels(&[
            ("herdr.space", "sp3bd"),
            ("where", "combine / claude / review"),
        ]))
        .expect("a group");
        assert_eq!(
            group,
            TermGroup {
                key: "sp3bd".to_string(),
                space_name: Some("combine".to_string()),
                tab_name: Some("claude / review".to_string()),
            }
        );
        let unnamed = group_of(&labels(&[
            ("herdr.space", "sp1"),
            ("where", "no separator"),
        ]));
        assert_eq!(
            unnamed.map(|g| (g.space_name, g.tab_name)),
            Some((None, None))
        );
        assert_eq!(group_of(&labels(&[("where", "a / b")])), None);
    }

    /// The labels are untrusted: an over-long or blank `herdr.space` is no group, and an
    /// over-long `where` names nothing.
    #[test]
    fn an_unusable_herdr_label_counts_as_none() {
        let over = "s".repeat(GROUP_LABEL_MAX_BYTES + 1);
        let at_bound = "s".repeat(GROUP_LABEL_MAX_BYTES);
        assert_eq!(group_of(&labels(&[("herdr.space", &over)])), None);
        assert_eq!(group_of(&labels(&[("herdr.space", " \t\u{7}")])), None);
        assert!(group_of(&labels(&[("herdr.space", &at_bound)])).is_some());
        let long_where = format!("a / {}", "b".repeat(GROUP_LABEL_MAX_BYTES));
        let group = group_of(&labels(&[("herdr.space", "sp1"), ("where", &long_where)]));
        assert_eq!(group.and_then(|g| g.tab_name), None);
    }

    #[test]
    fn a_listed_terminal_carries_its_group_and_foreground_folder() {
        let mut wire = terminal("t7", "live");
        wire["labels"] = json!({"herdr.space": "sp1", "where": "app / shell"});
        wire["foreground"] = json!({"argv": ["zsh"], "cwd": "/work/app", "name": "zsh", "pid": 9});
        let info = list_result(&json!({ "terminals": [wire] })).expect("list")[0].clone();
        assert_eq!(info.foreground_cwd.as_deref(), Some("/work/app"));
        assert_eq!(
            info.group.and_then(|g| g.tab_name).as_deref(),
            Some("shell")
        );
    }

    #[test]
    fn foreground_needs_a_pid_and_every_argument() {
        let listed = |foreground: Value| {
            let mut wire = terminal("t7", "live");
            wire["foreground"] = foreground;
            json!({ "terminals": [terminal("t6", "live"), wire] })
        };
        let claude = json!({"argv": ["claude", "-c"], "cwd": "/w", "name": "claude", "pid": 9});
        assert_eq!(
            foreground_result(&listed(claude.clone()), "t7"),
            Ok(Some(Foreground {
                pid: 9,
                argv: vec!["claude".to_string(), "-c".to_string()]
            }))
        );
        assert_eq!(foreground_result(&listed(claude), "t8"), Ok(None));
        for odd in [
            Value::Null,
            json!({"argv": ["claude"]}),
            json!({"argv": ["claude"], "pid": 0}),
            json!({"argv": ["claude"], "pid": 4_294_967_296_u64}),
            json!({"pid": 9}),
            json!({"argv": [], "pid": 9}),
            json!({"argv": ["claude", 7], "pid": 9}),
        ] {
            assert_eq!(
                foreground_result(&listed(odd.clone()), "t7"),
                Ok(None),
                "{odd}"
            );
        }
    }

    #[test]
    fn hello_accepts_generation_1() {
        let hello = parse_hello(&hello_reply(1, true, &["framed"], &all_methods())).expect("hello");
        assert_eq!(hello.version, "0.1.21");
        assert!(hello.has_feature("framed"));
        assert!(hello_line().contains(r#""framed":true"#));
        assert!(hello_line().contains(r#""generation":1"#));
        assert!(hello_line().ends_with('\n'));
    }

    fn hello_with_core(core: Value) -> Vec<u8> {
        let mut reply: Value =
            serde_json::from_slice(&hello_reply(1, true, &[], &all_methods())).expect("json");
        match core {
            Value::Null => {
                reply["result"]
                    .as_object_mut()
                    .expect("result")
                    .remove("core");
            }
            core => reply["result"]["core"] = core,
        }
        reply.to_string().into_bytes()
    }

    #[test]
    fn hello_reads_the_core_id() {
        let hello = parse_hello(&hello_reply(1, true, &[], &all_methods())).expect("hello");
        assert_eq!(hello.core_id.as_deref(), Some("x"));
        let long = "a".repeat(128);
        let hello = parse_hello(&hello_with_core(json!({"id": long}))).expect("hello");
        assert_eq!(hello.core_id, Some(long));
    }

    #[test]
    fn hello_without_a_core_id_has_none() {
        for core in [
            Value::Null,
            json!({"name": "y"}),
            json!({"id": 7}),
            json!({"id": ""}),
            json!({"id": "a".repeat(129)}),
            json!("x"),
        ] {
            let hello = parse_hello(&hello_with_core(core.clone())).expect("hello");
            assert_eq!(hello.core_id, None, "{core}");
        }
    }

    #[test]
    fn a_core_id_with_a_slash_is_ignored() {
        for id in ["a/b", "/", "ab\u{0}", "a\nb", "a\u{7f}b"] {
            let hello = parse_hello(&hello_with_core(json!({"id": id}))).expect("hello");
            assert_eq!(hello.core_id, None, "{id:?}");
        }
    }

    #[test]
    fn hello_refuses_an_unknown_generation() {
        assert!(parse_hello(&hello_reply(2, true, &[], &all_methods())).is_err());
        assert!(parse_hello(&hello_reply(1, false, &[], &all_methods())).is_err());
        assert!(parse_hello(&hello_reply(1, true, &[], &["terminal.attach"])).is_err());
        let refusal = br#"{"jsonrpc":"2.0","id":0,"error":{"code":-32000,"message":"unsupported_generation","data":{"kind":"unsupported_generation"}}}"#;
        let Err(BackendError::Failed(message)) = parse_hello(refusal) else {
            panic!("an unsupported generation must be refused");
        };
        assert!(message.contains("unsupported_generation"));
    }

    #[test]
    fn hello_reads_automatic_input_and_resize_notifications_features() {
        let features = ["automatic_input", "resize_notifications"];
        let hello = parse_hello(&hello_reply(1, true, &features, &all_methods())).expect("hello");
        assert!(hello.has_feature("automatic_input"));
        assert!(hello.has_feature("resize_notifications"));
        let bare = parse_hello(&hello_reply(1, true, &[], &all_methods())).expect("hello");
        assert!(!bare.has_feature("automatic_input"));
    }

    #[test]
    fn terminal_maps_to_term_info() {
        let wire: WireTerminal = serde_json::from_value(terminal("t7", "live")).expect("terminal");
        let info = wire.to_info();
        assert_eq!(info.id, TermId("hc:t7".to_string()));
        assert_eq!(info.state, TermState::Running);
        assert_eq!((info.cols, info.rows), (80, 24));
        assert_eq!(info.cwd, "/tmp");
        let finished: WireTerminal =
            serde_json::from_value(terminal("t8", "finished")).expect("terminal");
        assert_eq!(
            finished.to_info().state,
            TermState::Exited { exit_code: None }
        );
    }

    #[test]
    fn list_drops_machine_qualified_addresses() {
        let captured: Value =
            serde_json::from_str(include_str!("fixtures/subscribe-2.json")).expect("a capture");
        let mut terminals = captured["terminals"].as_array().expect("terminals").clone();
        let mut remote = terminals[0].clone();
        remote["address"] = json!("work/t1");
        terminals.push(remote);
        let list = list_result(&json!({ "terminals": terminals })).expect("list");
        assert_eq!(list.len(), terminals.len() - 1);
        assert!(list.iter().all(|info| !info.id.0.contains('/')));
        let result = json!({"terminals": [terminal("t1", "live"), terminal("work/t1", "live")]});
        assert_eq!(list_result(&result).expect("list").len(), 1);
    }

    #[test]
    fn run_params_never_name_a_machine() {
        let spec = SpawnSpec {
            argv: vec!["x".to_string()],
            cwd: "/tmp".to_string(),
            env: BTreeMap::new(),
            labels: BTreeMap::new(),
            cols: 100,
            rows: 30,
            group: None,
        };
        let params = run_params(&spec);
        assert!(params.get("on").is_none());
        assert_eq!(params["no_parent"], json!(true));
        assert_eq!(params["size"], json!({"cols": 100, "rows": 30}));
        assert!(run_result(&json!({"address": "work/t1"})).is_err());
        assert_eq!(run_result(&json!({"address": "t1"})), Ok("t1".to_string()));
    }

    /// A spec's group goes to `terminal.run` as `herdr.space`, beside the spec's own labels, so
    /// the herdr app shows the new terminal as a tab of that space; no `herdr.tab` is written,
    /// and the spec's `keep` stays herdr-core's default. A `herdr.space` the spec already
    /// carries is kept as written. A key that isn't usable, and no group, write no label. The
    /// label reads back as the same group.
    #[test]
    fn run_params_write_the_group_as_herdr_space() {
        let spec = |labels: &[(&str, &str)], group: Option<TermGroup>| SpawnSpec {
            argv: vec!["claude".to_string()],
            cwd: "/work/app".to_string(),
            env: BTreeMap::new(),
            labels: labels
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            cols: 80,
            rows: 24,
            group,
        };

        let group = |key: &str, name: Option<&str>| {
            Some(TermGroup {
                key: key.to_string(),
                space_name: name.map(str::to_string),
                tab_name: Some("not read".to_string()),
            })
        };

        let params = run_params(&spec(&[("name", "Dev")], group("sp1", None)));
        assert_eq!(
            params["labels"],
            json!({"name": "Dev", "herdr.space": "sp1"})
        );
        assert!(params.get("keep").is_none());
        let written: BTreeMap<String, String> =
            serde_json::from_value(params["labels"].clone()).unwrap();
        assert_eq!(group_of(&written).map(|g| g.key), Some("sp1".to_string()));

        let params = run_params(&spec(&[("herdr.space", "own")], group("sp1", Some("demo"))));
        assert_eq!(params["labels"], json!({"herdr.space": "own"}));

        assert_eq!(
            run_params(&spec(&[("name", "Dev")], None))["labels"],
            json!({"name": "Dev"})
        );
        let over = "s".repeat(GROUP_LABEL_MAX_BYTES + 1);
        for bad in [over, " \t\u{7}".to_string(), String::new()] {
            assert_eq!(
                run_params(&spec(&[], group(&bad, Some("demo"))))["labels"],
                json!({}),
                "key {bad:?}"
            );
        }
        let at_bound = "s".repeat(GROUP_LABEL_MAX_BYTES);
        assert_eq!(
            run_params(&spec(&[], group(&at_bound, None)))["labels"],
            json!({"herdr.space": at_bound})
        );
    }

    #[test]
    fn error_kinds_map_to_backend_errors() {
        let id = TermId("hc:t1".to_string());
        let error = |kind: &str| RpcError {
            code: -32000,
            message: kind.to_string(),
            kind: Some(kind.to_string()),
        };
        assert_eq!(
            error("not_found").to_backend_error(&id),
            BackendError::UnknownTerminal(id.clone())
        );
        assert_eq!(
            error("machine_unknown").to_backend_error(&id),
            BackendError::RemoteTerminal(id.clone())
        );
        assert!(matches!(
            error("unavailable").to_backend_error(&id),
            BackendError::Failed(_)
        ));
        let parsed = parse_response(
            br#"{"id":4,"error":{"code":-32000,"message":"no","data":{"kind":"not_found"}}}"#,
        )
        .expect("a reply");
        assert_eq!(parsed.0, 4);
        assert_eq!(
            parsed.1.expect_err("an error").kind.as_deref(),
            Some("not_found")
        );
    }

    #[test]
    fn inexact_screen_is_inexact_fidelity() {
        assert_eq!(fidelity_of("inexact"), Fidelity::Inexact);
        assert_eq!(fidelity_of("exact"), Fidelity::Exact);
        assert_eq!(fidelity_of(""), Fidelity::Exact);
    }

    #[test]
    fn close_reason_maps_holder_lost_to_lost() {
        assert_eq!(
            close_event(br#"{"reason":"holder_lost"}"#),
            AttachEvent::Lost
        );
        assert_eq!(
            close_event(br#"{"reason":"killed","signal":1}"#),
            AttachEvent::Closed(combine_protocol::CloseReason::Exited)
        );
        assert_eq!(
            close_event(b""),
            AttachEvent::Closed(combine_protocol::CloseReason::Exited)
        );
    }

    #[test]
    fn display_maps_valid_colors_only() {
        let display = Display {
            foreground: "#DDEEFF".to_string(),
            background: "blue".to_string(),
            cursor_color: "#aabbcc".to_string(),
            cell_width: 9,
            cell_height: 0,
        };
        let wire = display_json(&display);
        assert_eq!(wire["fg"], json!("#ddeeff"));
        assert_eq!(wire["bg"], Value::Null);
        assert_eq!(wire["cursor"], json!("#aabbcc"));
        assert_eq!(wire["cell"], Value::Null);
    }

    /// With the space's name, the new terminal says it in its `where`, so the space keeps it
    /// when no other says it any more. The tab part is empty and names nothing. A template's own
    /// `where` stays, and one that couldn't be read back isn't written.
    #[test]
    fn run_params_say_the_name_of_the_space() {
        let labels = |own: &[(&str, &str)], name: &str| {
            let own = own.iter().map(|(k, v)| (k.to_string(), v.to_string()));
            run_params(&SpawnSpec {
                argv: Vec::new(),
                cwd: "/work/app".to_string(),
                env: BTreeMap::new(),
                labels: own.collect(),
                cols: 80,
                rows: 24,
                group: Some(TermGroup {
                    key: "sp1".to_string(),
                    space_name: Some(name.to_string()),
                    tab_name: None,
                }),
            })["labels"]
                .clone()
        };
        let written = labels(&[], "My app");
        assert_eq!(written, json!({"herdr.space": "sp1", "where": "My app / "}));
        let group = group_of(&serde_json::from_value(written).unwrap()).unwrap();
        assert_eq!(group.space_name.as_deref(), Some("My app"));
        assert_eq!(group.tab_name.as_deref(), Some(""));
        assert_eq!(
            labels(&[("where", "Own / one")], "My app"),
            json!({"herdr.space": "sp1", "where": "Own / one"})
        );
        for bad in [" \u{7}", "a / b", "a /", &"x".repeat(GROUP_LABEL_MAX_BYTES)] {
            assert_eq!(labels(&[], bad), json!({"herdr.space": "sp1"}));
        }
    }
}
