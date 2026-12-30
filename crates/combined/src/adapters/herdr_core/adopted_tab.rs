//! Best-effort naming of a Combine-started terminal's tab in the local herdr-app document.

use std::collections::HashMap;
use std::future::Future;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, value::RawValue, Value};
use tokio::sync::mpsc;
use tokio::time::{sleep, sleep_until, timeout_at, Instant};

use super::connection::{reserve_slot, Connection, EnqueueError, Opened};
use super::frame::{self, Frame, Kind};
use super::jsonrpc::{present, raw_object, raw_response, WireTerminal};
use super::{Env, INITIAL_CREDIT};
use crate::model::terminal_name;

const DOCUMENT: &str = "herdr-app";
const DOC_CONFLICT_CODE: i64 = -32000;
const TOTAL: Duration = Duration::from_secs(12);
const OPERATION: Duration = Duration::from_secs(2);
const RECONNECT: Duration = Duration::from_millis(250);
const CONFLICT_BACKOFF_MS: [u64; 3] = [50, 100, 200];
const VALUE_LIMIT: usize = 1024 * 1024;
const LINE_LIMIT: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Named,
    InvalidTerminalRecord,
    Missing,
    InvalidRead,
    InvalidStream,
    InvalidLayout,
    Ambiguous,
    SharedTab,
    AlreadyNamed,
    Unsupported,
    CoreChanged,
    Timeout,
    ConflictExhausted,
    WriteRefused,
    WriteOutcomeUnknown,
}

impl Outcome {
    fn log(self) {
        let result = match self {
            Self::Named => "named",
            Self::InvalidTerminalRecord => "invalid_terminal_record",
            Self::Missing => "missing",
            Self::InvalidRead => "invalid_read",
            Self::InvalidStream => "invalid_stream",
            Self::InvalidLayout => "invalid_layout",
            Self::Ambiguous => "ambiguous",
            Self::SharedTab => "shared_tab",
            Self::AlreadyNamed => "already_named",
            Self::Unsupported => "unsupported",
            Self::CoreChanged => "core_changed",
            Self::Timeout => "timeout",
            Self::ConflictExhausted => "conflict_exhausted",
            Self::WriteRefused => "write_refused",
            Self::WriteOutcomeUnknown => "write_outcome_unknown",
        };
        eprintln!("combined: adopted_tab result={result}");
    }
}

pub(super) struct Job {
    socket: PathBuf,
    pin: Option<String>,
    address: String,
    space: String,
    name: String,
    deadline: Instant,
    #[cfg(all(test, feature = "test-support"))]
    after_set_drain: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

impl Job {
    pub(super) fn after_spawn(
        env: &Env,
        result: &Value,
        address: &str,
        space: String,
        started: Instant,
    ) -> Option<Self> {
        if address.trim().is_empty() || address.chars().any(char::is_control) {
            return None;
        }
        let Ok(terminal) = serde_json::from_value::<WireTerminal>(result.clone()) else {
            Outcome::InvalidTerminalRecord.log();
            return None;
        };
        let name = terminal_name(&terminal.to_info());
        (!name.is_empty()).then(|| Self {
            socket: env.config.socket.clone(),
            pin: env.core_id.clone(),
            address: address.to_owned(),
            space,
            name,
            deadline: started + TOTAL,
            #[cfg(all(test, feature = "test-support"))]
            after_set_drain: Default::default(),
        })
    }

    pub(super) async fn run(self) {
        self.name_tab().await.log();
    }

    async fn open(&self, pin: &str) -> Result<Opened, Stop> {
        let opened = Connection::open_raw(&self.socket, self.deadline, OPERATION)
            .await
            .map_err(|_| Interrupted::Lost)?;
        let hello = opened.0.hello();
        match hello.core_id.as_deref() {
            Some(id) if id == pin => {}
            Some(_) => return Err(Outcome::CoreChanged.into()),
            None => return Err(Outcome::Unsupported.into()),
        }
        if !hello.has_method("doc.get") || !hello.has_method("doc.set") {
            return Err(Outcome::Unsupported.into());
        }
        Ok(opened)
    }

    async fn name_tab(&self) -> Outcome {
        let Some(pin) = &self.pin else {
            return Outcome::Unsupported;
        };
        let mut conflicts = 0;
        let mut first_read = true;
        let mut exhausted = Outcome::Timeout;
        while Instant::now() < self.deadline {
            match self.attempt(pin, &mut conflicts, &mut first_read).await {
                Ok(outcome) | Err(Stop::Done(outcome)) => return outcome,
                Err(Stop::Interrupted(Interrupted::TimedOut)) => return Outcome::Timeout,
                Err(Stop::Interrupted(Interrupted::InvalidStream)) => {
                    exhausted = Outcome::InvalidStream;
                }
                Err(Stop::Interrupted(Interrupted::Lost)) => {}
            }
            sleep_until(self.deadline.min(Instant::now() + RECONNECT)).await;
        }
        exhausted
    }

    async fn attempt(
        &self,
        pin: &str,
        conflicts: &mut usize,
        first_read: &mut bool,
    ) -> Result<Outcome, Stop> {
        let (control, control_frames) = self.open(pin).await?;
        let subscription = Subscription::open(self.open(pin).await?, self.deadline).await?;
        let mut pair = Pair {
            control,
            control_frames,
            subscription,
            #[cfg(all(test, feature = "test-support"))]
            after_set_drain: self.after_set_drain.lock().unwrap().take(),
        };
        self.on_pair(&mut pair, conflicts, first_read).await
    }

    async fn on_pair(
        &self,
        pair: &mut Pair,
        conflicts: &mut usize,
        first_read: &mut bool,
    ) -> Result<Outcome, Stop> {
        loop {
            pair.subscription.wake = 0;
            let (id, reply) = pair
                .call(self.deadline, "doc.get", json!({"name": DOCUMENT}), false)
                .await?;
            let doc: Document<'_> = raw_response(&reply, id)
                .and_then(Result::ok)
                .and_then(raw_object)
                .ok_or(Outcome::InvalidRead)?;
            let first = std::mem::replace(first_read, false);
            if doc.value.get() == "null" {
                return Ok(Outcome::Missing);
            }
            if doc.version == 0 || doc.value.get().len() > VALUE_LIMIT {
                return Ok(Outcome::InvalidRead);
            }
            let Some(value) = name_splice(doc.value, &self.space, &self.address, &self.name)?
            else {
                #[cfg(feature = "test-support")]
                if first {
                    eprintln!(
                        "combined test: adopted_tab first_read_waiting terminal={} version={}",
                        self.address, doc.version
                    );
                }
                #[cfg(not(feature = "test-support"))]
                let _ = first;
                pair.wait_for_version(doc.version, self.deadline).await?;
                continue;
            };
            let Some(successor) = doc.version.checked_add(1) else {
                return Ok(Outcome::InvalidRead);
            };
            let (id, reply) = pair
                .call(
                    self.deadline,
                    "doc.set",
                    Set {
                        name: DOCUMENT,
                        value: &value,
                        version: doc.version,
                    },
                    true,
                )
                .await?;
            match raw_response(&reply, id) {
                Some(Ok(result))
                    if raw_object::<Version>(result)
                        .is_some_and(|ack| ack.version == successor) =>
                {
                    return Ok(Outcome::Named);
                }
                Some(Err(error))
                    if error.code == DOC_CONFLICT_CODE
                        && error.kind.as_deref() == Some("conflict") =>
                {
                    let Some(ms) = CONFLICT_BACKOFF_MS.get(*conflicts) else {
                        return Ok(Outcome::ConflictExhausted);
                    };
                    *conflicts += 1;
                    pair.drive(self.deadline, sleep(Duration::from_millis(*ms)))
                        .await?;
                }
                Some(Err(_)) => return Ok(Outcome::WriteRefused),
                _ => return Ok(Outcome::WriteOutcomeUnknown),
            }
        }
    }
}

#[derive(Deserialize)]
struct Document<'a> {
    #[serde(borrow)]
    value: &'a RawValue,
    version: u64,
}

#[derive(Deserialize)]
struct Version {
    version: u64,
}

#[derive(Serialize)]
struct Set<'a> {
    name: &'static str,
    value: &'a RawValue,
    version: u64,
}

#[derive(Debug)]
enum Stop {
    Done(Outcome),
    Interrupted(Interrupted),
}

impl From<Outcome> for Stop {
    fn from(outcome: Outcome) -> Self {
        Self::Done(outcome)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Interrupted {
    Lost,
    InvalidStream,
    TimedOut,
}

impl From<Interrupted> for Stop {
    fn from(error: Interrupted) -> Self {
        Self::Interrupted(error)
    }
}

impl From<EnqueueError> for Interrupted {
    fn from(error: EnqueueError) -> Self {
        match error {
            EnqueueError::Closed => Self::Lost,
            EnqueueError::TimedOut => Self::TimedOut,
        }
    }
}

struct Pair {
    control: Connection,
    control_frames: mpsc::UnboundedReceiver<Frame>,
    subscription: Subscription,
    #[cfg(all(test, feature = "test-support"))]
    after_set_drain: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Pair {
    async fn call(
        &mut self,
        total: Instant,
        method: &str,
        params: impl Serialize,
        write: bool,
    ) -> Result<(u64, Vec<u8>), Stop> {
        let deadline = total.min(Instant::now() + OPERATION);
        let request = self
            .control
            .prepare_raw(method, params)
            .map_err(|_| Outcome::InvalidRead)?;
        let permit = self
            .subscription
            .drive(&mut self.control_frames, deadline, self.control.reserve())
            .await?
            .ok_or(Interrupted::Lost)?;
        self.subscription.drain(deadline)?;
        #[cfg(all(test, feature = "test-support"))]
        if write {
            if let Some(reached) = self.after_set_drain.take() {
                reached
                    .send(())
                    .expect("fake core waiting for the set cutoff");
                timeout_at(deadline, async {
                    while self.subscription.frames.is_empty()
                        && !self.subscription.frames.is_closed()
                    {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .map_err(|_| Interrupted::TimedOut)?;
            }
        }
        let call = loop {
            // Serialize the last validity check and enqueue with publication by this pair's
            // subscription reader. Parse any queued frames outside the gate.
            if let Some(_idle) = self
                .subscription
                .connection
                .idle_raw_reader(&self.subscription.frames)
                .map_err(Interrupted::from)?
            {
                if !matches!(
                    self.control_frames.try_recv(),
                    Err(mpsc::error::TryRecvError::Empty)
                ) {
                    return Err(Interrupted::Lost.into());
                }
                break self
                    .control
                    .enqueue_raw(permit, request, deadline)
                    .map_err(Interrupted::from)?;
            }
            self.subscription.drain(deadline)?;
        };
        let id = call.id();
        match self
            .subscription
            .drive(&mut self.control_frames, deadline, call.reply())
            .await
        {
            Ok(Some(reply)) => Ok((id, reply)),
            _ if write => Err(Outcome::WriteOutcomeUnknown.into()),
            Ok(None) => Err(Interrupted::Lost.into()),
            Err(error) => Err(error.into()),
        }
    }

    async fn drive<T>(
        &mut self,
        deadline: Instant,
        operation: impl Future<Output = T>,
    ) -> Result<T, Interrupted> {
        self.subscription
            .drive(&mut self.control_frames, deadline, operation)
            .await
    }

    async fn wait_for_version(
        &mut self,
        version: u64,
        deadline: Instant,
    ) -> Result<(), Interrupted> {
        while self.subscription.wake <= version {
            tokio::select! {
                biased;
                () = sleep_until(deadline) => return Err(Interrupted::TimedOut),
                _ = self.control_frames.recv() => return Err(Interrupted::Lost),
                result = self.subscription.step() => result?,
            }
        }
        Ok(())
    }
}

struct Subscription {
    connection: Connection,
    writer: mpsc::Sender<Vec<u8>>,
    frames: mpsc::UnboundedReceiver<Frame>,
    channel: u32,
    seq: u64,
    wake: u64,
    part: Vec<u8>,
    window: u32,
    owed: u32,
}

#[derive(Deserialize)]
struct Snapshot<'a> {
    channel: NonZeroU32,
    seq: u64,
    #[serde(borrow)]
    terminals: Vec<&'a RawValue>,
}

impl Subscription {
    async fn open((connection, frames): Opened, total: Instant) -> Result<Self, Stop> {
        let deadline = total.min(Instant::now() + OPERATION);
        let request = connection
            .prepare_raw("events.subscribe", json!({"docs": [DOCUMENT]}))
            .map_err(|_| Outcome::InvalidStream)?;
        let (id, reply) = timeout_at(deadline, async {
            let permit = connection.reserve().await.ok_or(Interrupted::Lost)?;
            let call = connection
                .enqueue_raw(permit, request, deadline)
                .map_err(Interrupted::from)?;
            let id = call.id();
            Ok::<_, Interrupted>((id, call.reply().await.ok_or(Interrupted::Lost)?))
        })
        .await
        .map_err(|_| Interrupted::TimedOut)??;
        let snapshot: Snapshot<'_> = match raw_response(&reply, id) {
            Some(Ok(result)) => raw_object(result).ok_or(Outcome::InvalidStream)?,
            Some(Err(_)) => return Err(Outcome::Unsupported.into()),
            None => return Err(Outcome::InvalidStream.into()),
        };
        if !snapshot.terminals.is_empty() {
            return Err(Outcome::Unsupported.into());
        }
        let writer = connection.sender().ok_or(Interrupted::Lost)?;
        Ok(Self {
            connection,
            writer,
            frames,
            channel: snapshot.channel.get(),
            seq: snapshot.seq,
            wake: 0,
            part: Vec::new(),
            window: INITIAL_CREDIT,
            owed: 0,
        })
    }

    async fn drive<T>(
        &mut self,
        control_frames: &mut mpsc::UnboundedReceiver<Frame>,
        deadline: Instant,
        operation: impl Future<Output = T>,
    ) -> Result<T, Interrupted> {
        tokio::pin!(operation);
        loop {
            tokio::select! {
                biased;
                () = sleep_until(deadline) => return Err(Interrupted::TimedOut),
                _ = control_frames.recv() => return Err(Interrupted::Lost),
                result = self.step() => result?,
                result = &mut operation => return Ok(result),
            }
        }
    }

    async fn step(&mut self) -> Result<(), Interrupted> {
        let frame = tokio::select! {
            biased;
            permit = reserve_slot(Some(&self.writer)), if self.owed > 0 => {
                let permit = permit.ok_or(Interrupted::Lost)?;
                permit.send(frame::credit(self.channel, self.owed));
                self.window += std::mem::take(&mut self.owed);
                return Ok(());
            }
            frame = self.frames.recv() => frame,
        };
        self.accept(frame.ok_or(Interrupted::Lost)?)
    }

    fn drain(&mut self, deadline: Instant) -> Result<(), Interrupted> {
        use mpsc::error::TryRecvError;
        loop {
            if Instant::now() >= deadline {
                return Err(Interrupted::TimedOut);
            }
            match self.frames.try_recv() {
                Ok(frame) => self.accept(frame)?,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => return Err(Interrupted::Lost),
            }
        }
    }

    fn accept(&mut self, frame: Frame) -> Result<(), Interrupted> {
        if frame.channel != self.channel {
            return Ok(());
        }
        match frame.kind {
            Kind::Close => return Err(Interrupted::Lost),
            Kind::Data => {}
            _ => return Ok(()),
        }
        let bytes = frame.payload.len() as u32;
        self.window = self
            .window
            .checked_sub(bytes)
            .ok_or(Interrupted::InvalidStream)?;
        for piece in frame.payload.split_inclusive(|&byte| byte == b'\n') {
            let (line, complete) = match piece.strip_suffix(b"\n") {
                Some(line) => (line, true),
                None => (piece, false),
            };
            if self.part.len() + line.len() > LINE_LIMIT {
                return Err(Interrupted::InvalidStream);
            }
            self.part.extend_from_slice(line);
            if complete {
                let event: Value =
                    serde_json::from_slice(&self.part).map_err(|_| Interrupted::InvalidStream)?;
                self.part.clear();
                self.event(&event)?;
            }
        }
        self.owed += bytes;
        Ok(())
    }

    fn event(&mut self, value: &Value) -> Result<(), Interrupted> {
        let method = value.get("method").and_then(Value::as_str);
        let params = &value["params"];
        if params.get("machine").is_some() {
            return Ok(());
        }
        let kind = params.get("type").and_then(Value::as_str);
        if method == Some("missed") || (method == Some("event") && kind == Some("missed")) {
            return Err(Interrupted::Lost);
        }
        if method == Some("event")
            && kind == Some("doc")
            && params["data"]["name"].as_str() == Some(DOCUMENT)
        {
            if let (Some(seq), Some(version)) =
                (params["seq"].as_u64(), params["data"]["version"].as_u64())
            {
                if seq > self.seq {
                    self.seq = seq;
                    self.wake = self.wake.max(version);
                }
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Layout<'a> {
    #[serde(borrow)]
    spaces: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
struct Space<'a> {
    id: String,
    #[serde(borrow)]
    tabs: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
struct Tab<'a> {
    id: String,
    #[serde(borrow, default, deserialize_with = "present")]
    name: Option<&'a RawValue>,
    #[serde(borrow)]
    root: &'a RawValue,
}

#[derive(Deserialize)]
struct Node<'a> {
    #[serde(rename = "id")]
    _id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(borrow, default, deserialize_with = "present")]
    content: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present")]
    children: Option<&'a RawValue>,
    #[serde(borrow)]
    active: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present")]
    floating: Option<Vec<&'a RawValue>>,
}

#[derive(Deserialize)]
struct Float<'a> {
    #[serde(rename = "id")]
    _id: String,
    #[serde(borrow)]
    content: &'a RawValue,
}

#[derive(Deserialize)]
struct Content {
    #[serde(default, deserialize_with = "present")]
    terminal: Option<String>,
    #[serde(default, deserialize_with = "present")]
    r#mod: Option<String>,
    #[serde(default, deserialize_with = "present")]
    tab: Option<String>,
    #[serde(default, deserialize_with = "present")]
    context: Option<String>,
    #[serde(default, deserialize_with = "present")]
    agent: Option<String>,
}

#[derive(Default)]
struct Membership {
    slots: usize,
    target: usize,
}

impl Membership {
    fn in_tree(root: &RawValue, address: &str) -> Option<Self> {
        let mut membership = Self::default();
        visit_membership(root, |terminal| {
            membership.slots += 1;
            membership.target += usize::from(terminal == Some(address));
        })?;
        Some(membership)
    }
}

/// Visits every recognized slot, including floats and inactive children of stacks.
pub(super) fn visit_membership(root: &RawValue, mut visit: impl FnMut(Option<&str>)) -> Option<()> {
    let mut content = |raw: &RawValue| {
        let content: Content = raw_object(raw)?;
        let forms = [
            content.terminal.as_deref(),
            content.r#mod.as_deref(),
            content.tab.as_deref(),
            content.context.as_deref(),
            content.agent.as_deref(),
        ];
        if forms.into_iter().flatten().count() != 1 {
            return None;
        }
        visit(content.terminal.as_deref());
        Some(())
    };
    let mut nodes = vec![(root, 0)];
    while let Some((raw, depth)) = nodes.pop() {
        // The core itself parses JSON with serde_json's recursion limit. Don't walk
        // arbitrarily deep raw input from a malformed peer.
        if depth >= 128 {
            return None;
        }
        let node: Node<'_> = raw_object(raw)?;
        if let Some(floating) = node.floating {
            for raw in floating {
                let record: Float<'_> = raw_object(raw)?;
                content(record.content)?;
            }
        }
        match node.kind.as_str() {
            "block" if node.children.is_none() => content(node.content?)?,
            "row" | "column" | "stack" if node.content.is_none() => {
                if node.kind == "stack" {
                    if let Some(active) = node.active {
                        serde_json::from_str::<Option<String>>(active.get()).ok()?;
                    }
                }
                let children: Vec<&RawValue> = serde_json::from_str(node.children?.get()).ok()?;
                nodes.extend(children.into_iter().map(|child| (child, depth + 1)));
            }
            _ => return None,
        }
    }
    Some(())
}

/// `None` means a recognized document we're still waiting to see adoption in. The slices
/// borrowed by serde all point into `doc`; replacing a token never reserializes its neighbors.
fn name_splice(
    doc: &RawValue,
    group: &str,
    address: &str,
    name: &str,
) -> Result<Option<Box<RawValue>>, Outcome> {
    let invalid = Outcome::InvalidLayout;
    let layout: Layout<'_> = raw_object(doc).ok_or(invalid)?;
    let mut spaces = 0;
    let mut occurrences = 0;
    let mut tab_ids = HashMap::new();
    let mut candidate = None;

    for raw_space in layout.spaces {
        let space: Space<'_> = raw_object(raw_space).ok_or(invalid)?;
        let in_group = space.id == group;
        spaces += usize::from(in_group);
        for raw_tab in space.tabs {
            let tab: Tab<'_> = raw_object(raw_tab).ok_or(invalid)?;
            let named = match tab.name {
                Some(token) => !serde_json::from_str::<String>(token.get())
                    .map_err(|_| invalid)?
                    .is_empty(),
                None => false,
            };
            let membership = Membership::in_tree(tab.root, address).ok_or(invalid)?;
            occurrences += membership.target;
            *tab_ids.entry(tab.id.clone()).or_insert(0) += 1;
            if in_group && membership.target > 0 {
                candidate = Some((raw_tab, tab, named, membership.slots));
            }
        }
    }
    if spaces > 1 || occurrences > 1 {
        return Err(Outcome::Ambiguous);
    }
    let Some((raw_tab, tab, named, slots)) = candidate else {
        return Ok(None);
    };
    if tab.id.trim().is_empty() || tab.id.chars().any(char::is_control) || tab_ids[&tab.id] != 1 {
        return Err(Outcome::Ambiguous);
    }
    if named {
        return Err(Outcome::AlreadyNamed);
    }
    if slots != 1 {
        return Err(Outcome::SharedTab);
    }

    let text = doc.get();
    let offset = |part: &RawValue| part.get().as_ptr() as usize - text.as_ptr() as usize;
    let encoded = serde_json::to_string(name).map_err(|_| invalid)?;
    let (at, end, replacement) = match tab.name {
        Some(token) => (offset(token), offset(token) + token.get().len(), encoded),
        None => {
            let brace = offset(raw_tab) + raw_tab.get().len() - 1;
            (brace, brace, format!(",\"name\":{encoded}"))
        }
    };
    let len = text.len() - (end - at) + replacement.len();
    if len > VALUE_LIMIT {
        return Err(invalid);
    }
    let mut updated = String::with_capacity(len);
    updated.push_str(&text[..at]);
    updated.push_str(&replacement);
    updated.push_str(&text[end..]);
    RawValue::from_string(updated)
        .map(Some)
        .map_err(|_| invalid)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use combine_protocol::TermId;

    use super::*;
    use crate::model::{TermGroup, TermInfo, TermState, NAME_LABEL, NAME_LABEL_MAX_BYTES};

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

    fn layout(root: Value) -> Value {
        json!({"spaces":[{"id":"s","tabs":[{"id":"a","root":root}]}]})
    }

    fn block(content: Value) -> Value {
        json!({"id":"b","type":"block","content":content})
    }

    fn splice(doc: Value) -> Result<Option<Box<RawValue>>, Outcome> {
        name_splice(
            &RawValue::from_string(doc.to_string()).unwrap(),
            "s",
            "t1",
            "name",
        )
    }

    #[test]
    fn adopted_tab_layout_and_raw_splice_rejects_shared_tab() {
        let doc = layout(json!({"id":"r","type":"row","children":[
            block(json!({"terminal":"t1"})), block(json!({"terminal":"t2"}))
        ]}));
        assert_eq!(splice(doc).unwrap_err(), Outcome::SharedTab);
    }

    #[test]
    fn adopted_tab_layout_and_raw_splice_names_only_the_unique_sole_content() {
        let target = block(json!({"terminal":"t1"}));
        for root in [
            target.clone(),
            json!({"id":"r","type":"row","children":[{"id":"c","type":"column","children":[
                {"id":"st","type":"stack","active":null,"children":[target]}
            ]}]}),
            json!({"id":"r","type":"row","children":[],
                "floating":[{"id":"f","content":{"terminal":"t1"},"hidden":true,"placement":{"x":7}}]}),
        ] {
            let mut doc = layout(root);
            doc["spaces"][0]["tabs"].as_array_mut().unwrap().push(json!({
                "id":"other","name":"", "root":block(json!({"mod":"m","props":{"terminal":"t1"}}))
            }));
            let mut expected = doc.clone();
            expected["spaces"][0]["tabs"][0]["name"] = json!("name");
            let changed = splice(doc).unwrap().unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(changed.get()).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn recognized_other_content_including_floats_and_inactive_children_is_shared() {
        for content in [
            json!({"terminal":"other"}),
            json!({"mod":"m","props":{"terminal":"t1"}}),
            json!({"tab":"notes","pane":{"terminal":"t1"}}),
            json!({"context":"notes","pane":{"terminal":"t1"}}),
            json!({"agent":"a"}),
        ] {
            let terminal = block(json!({"terminal":"t1"}));
            let stack = layout(json!({"id":"s","type":"stack","active":"b","children":[
                terminal, {"id":"inactive","type":"block","content":content}
            ]}));
            let mut with_float = terminal;
            with_float["floating"] = json!([{"id":"hidden","hidden":true,"content":content}]);
            for doc in [stack, layout(with_float)] {
                assert_eq!(splice(doc).unwrap_err(), Outcome::SharedTab);
            }
        }
    }

    #[test]
    fn matching_requires_an_exact_space_unique_address_and_unique_tab_id() {
        let terminal = block(json!({"terminal":"t1"}));
        let mut doc = layout(terminal.clone());
        doc["spaces"][0]["id"] = json!("machine/s");
        assert!(splice(doc).unwrap().is_none());
        let mut duplicate_target = layout(terminal.clone());
        duplicate_target["spaces"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"other","tabs":[
                {"id":"other","root":terminal}
            ]}));
        assert_eq!(splice(duplicate_target).unwrap_err(), Outcome::Ambiguous);

        let mut duplicate_id = layout(terminal.clone());
        duplicate_id["spaces"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"other","tabs":[
                {"id":"a","root":block(json!({"terminal":"other"}))}
            ]}));
        assert_eq!(splice(duplicate_id).unwrap_err(), Outcome::Ambiguous);
        let mut duplicate_space = layout(terminal.clone());
        duplicate_space["spaces"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"s","tabs":[]}));
        assert_eq!(splice(duplicate_space).unwrap_err(), Outcome::Ambiguous);
        for id in ["", " \t", "bad\nid"] {
            let mut invalid_id = layout(terminal.clone());
            invalid_id["spaces"][0]["tabs"][0]["id"] = json!(id);
            assert_eq!(splice(invalid_id).unwrap_err(), Outcome::Ambiguous);
        }
        let mut named = layout(terminal);
        named["spaces"][0]["tabs"][0]["name"] = json!(" \n");
        assert_eq!(splice(named).unwrap_err(), Outcome::AlreadyNamed);
    }

    #[test]
    fn malformed_layout_even_outside_the_candidate_is_not_writable() {
        for root in [
            json!({"id":"b","type":"unknown","content":{"terminal":"t1"}}),
            json!({"id":"b","type":"block","content":{"unknown":"t1"}}),
            json!({"id":"b","type":"block","content":{"terminal":null,"agent":"a"}}),
            json!({"id":"b","type":"block","content":{"terminal":"t1","mod":"m"}}),
            json!({"id":"b","type":"block","content":{"tab":"t","context":"c"}}),
            json!({"id":"r","type":"row"}),
            json!({"id":"r","type":"column","children":{}}),
            json!({"id":"r","type":"stack","active":7,"children":[]}),
            json!({"id":"r","type":"row","children":[],"floating":null}),
            json!({"id":"r","type":"row","children":[],"floating":[{"id":"f"}]}),
            json!(["b", "block", {"terminal":"t1"}]),
        ] {
            let mut doc = layout(block(json!({"terminal":"t1"})));
            doc["spaces"][0]["tabs"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"foreign","root":root}));
            assert_eq!(splice(doc).unwrap_err(), Outcome::InvalidLayout);
        }
        for raw in [
            r#"{"spaces":[],"spaces":[]}"#,
            r#"{"spaces":[{"id":"s","tabs":[],"tabs":[]}]}"#,
            r#"{"spaces":[{"id":"s","tabs":[{"id":"a","name":"","name":"","root":{}}]}]}"#,
            r#"{"spaces":[{"id":"s","tabs":[{"id":"a","root":{"id":"b","type":"block","type":"block","content":{"terminal":"t1"}}}]}]}"#,
            r#"{"spaces":[{"id":"s","tabs":[{"id":"a","root":{"id":"b","type":"block","content":{"terminal":"t1","term\u0069nal":"t2"}}}]}]}"#,
        ] {
            assert_eq!(
                name_splice(serde_json::from_str(raw).unwrap(), "s", "t1", "name").unwrap_err(),
                Outcome::InvalidLayout
            );
        }
    }

    #[cfg(feature = "test-support")]
    mod framed {
        use std::collections::BTreeMap;
        use std::future::Future;
        use std::sync::Arc;

        use combine_protocol::TermId;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::{UnixListener, UnixStream};
        use tokio::sync::oneshot;
        use tokio::time::timeout;

        use super::*;
        use crate::adapters::herdr_core::{HerdrCoreBackend, HerdrCoreConfig};
        use crate::model::{SpawnSpec, NAME_LABEL_MAX_BYTES};
        use crate::ports::{BackendResult, TerminalBackend};
        use crate::testing::ShortTempDir;

        const WAIT: Duration = Duration::from_secs(3);
        const CHANNEL: u32 = 7;
        const PIN: &str = "pinned";
        const EMPTY: &str = r#"{"spaces":[{"id":"s","tabs":[]}]}"#;
        const ADOPTED: &str = r#"{"spaces":[{"id":"s","tabs":[{"id":"a","root":{"id":"b","type":"block","content":{"terminal":"t1"}}}]}]}"#;

        struct Core {
            listener: UnixListener,
            socket: PathBuf,
            _scratch: ShortTempDir,
        }

        impl Core {
            fn new() -> Self {
                let scratch = ShortTempDir::new();
                let socket = scratch.sock("core");
                Self {
                    listener: UnixListener::bind(&socket).unwrap(),
                    socket,
                    _scratch: scratch,
                }
            }

            fn job(&self) -> Job {
                Job {
                    socket: self.socket.clone(),
                    pin: Some(PIN.into()),
                    address: "t1".into(),
                    space: "s".into(),
                    name: "name".into(),
                    deadline: Instant::now() + TOTAL,
                    after_set_drain: Default::default(),
                }
            }

            async fn hello(&self, pin: &str, docs: bool) -> Peer {
                let (stream, _) = timeout(WAIT, self.listener.accept())
                    .await
                    .expect("accept deadline")
                    .unwrap();
                let mut peer = Peer(BufReader::new(stream));
                let mut line = String::new();
                timeout(WAIT, peer.0.read_line(&mut line))
                    .await
                    .unwrap()
                    .unwrap();
                let hello: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(hello["method"], "hello");
                assert_eq!(hello["params"]["framed"], true);
                let mut methods = vec![
                    "terminal.attach",
                    "terminal.list",
                    "terminal.run",
                    "terminal.kill",
                    "events.subscribe",
                ];
                if docs {
                    methods.extend(["doc.get", "doc.set"]);
                }
                let reply = json!({"jsonrpc":"2.0", "id":hello["id"], "result": {
                    "generation":1, "framed":true, "version":"not a version gate",
                    "core":{"id":pin}, "methods":methods
                }});
                peer.bytes(format!("{reply}\n").as_bytes()).await;
                peer
            }

            async fn subscribed(&self, seq: u64) -> (Peer, Peer) {
                let control = self.hello(PIN, true).await;
                let mut stream = self.hello(PIN, true).await;
                let subscribe = stream.request("events.subscribe").await;
                assert_eq!(subscribe["params"], json!({"docs":[DOCUMENT]}));
                stream
                    .result(
                        &subscribe,
                        json!({"seq":seq, "channel":CHANNEL, "terminals":[]}),
                    )
                    .await;
                (control, stream)
            }

            async fn pair(&self) -> (Pair, Peer, Peer) {
                let job = self.job();
                let (pair, (control, stream)) = tokio::join!(
                    async {
                        let (control, control_frames) = job.open(PIN).await.unwrap();
                        let subscription =
                            Subscription::open(job.open(PIN).await.unwrap(), job.deadline)
                                .await
                                .unwrap();
                        Pair {
                            control,
                            control_frames,
                            subscription,
                            after_set_drain: None,
                        }
                    },
                    self.subscribed(0),
                );
                (pair, control, stream)
            }

            async fn run(&self, serve: impl Future<Output = ()>) -> Outcome {
                let job = self.job();
                timeout(TOTAL + WAIT, async {
                    tokio::join!(job.name_tab(), serve).0
                })
                .await
                .unwrap()
            }

            async fn backend(&self) -> HerdrCoreBackend {
                let config = HerdrCoreConfig::new(self.socket.clone());
                let (backend, mut startup) =
                    tokio::join!(HerdrCoreBackend::connect(config), self.hello(PIN, false));
                startup.closed().await;
                backend.expect("document methods are not required at startup")
            }

            async fn spawn(
                &self,
                backend: &HerdrCoreBackend,
                spec: SpawnSpec,
                expected: Value,
                reply: Result<Value, Value>,
            ) -> BackendResult<TermId> {
                let (result, ()) = tokio::join!(backend.spawn(spec), async {
                    let mut spawn = self.hello(PIN, false).await;
                    let request = spawn.request("terminal.run").await;
                    assert_eq!(request["params"], expected);
                    match reply {
                        Ok(result) => spawn.result(&request, result).await,
                        Err(error) => {
                            spawn
                                .rpc(
                                    &json!({"jsonrpc":"2.0","id":request["id"],"error":error})
                                        .to_string(),
                                )
                                .await
                        }
                    }
                    spawn.closed().await;
                });
                result
            }
        }

        struct Peer(BufReader<UnixStream>);

        impl Peer {
            async fn bytes(&mut self, bytes: &[u8]) {
                timeout(WAIT, self.0.get_mut().write_all(bytes))
                    .await
                    .unwrap()
                    .unwrap();
            }

            async fn frame(&mut self) -> Option<(u32, u8, Vec<u8>)> {
                timeout(WAIT, async {
                    let mut header = [0; frame::HEADER_LEN];
                    if self.0.read(&mut header[..1]).await.unwrap() == 0 {
                        return None;
                    }
                    self.0.read_exact(&mut header[1..]).await.unwrap();
                    let mut payload =
                        vec![0; u32::from_le_bytes(header[5..].try_into().unwrap()) as usize];
                    self.0.read_exact(&mut payload).await.unwrap();
                    Some((
                        u32::from_le_bytes(header[..4].try_into().unwrap()),
                        header[4],
                        payload,
                    ))
                })
                .await
                .expect("frame deadline")
            }

            async fn request_raw(&mut self, method: &str) -> (Value, Vec<u8>) {
                let (channel, kind, bytes) = self.frame().await.expect("a request, not EOF");
                assert_eq!((channel, kind), (0, Kind::Data as u8));
                let request: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(request["method"], method);
                (request, bytes)
            }

            async fn request(&mut self, method: &str) -> Value {
                self.request_raw(method).await.0
            }

            async fn rpc(&mut self, message: &str) {
                self.bytes(&frame::rpc(message.as_bytes())).await;
            }

            async fn result(&mut self, request: &Value, result: Value) {
                self.rpc(&json!({"jsonrpc":"2.0","id":request["id"],"result":result}).to_string())
                    .await;
            }

            async fn get(&mut self) -> Value {
                let request = self.request("doc.get").await;
                assert_eq!(request["params"], json!({"name":DOCUMENT}));
                request
            }

            async fn document(&mut self, version: u64, raw: &str) {
                let get = self.get().await;
                self.rpc(&format!(
                    r#"{{"jsonrpc":"2.0","id":{},"result":{{"value":{raw},"version":{version}}}}}"#,
                    get["id"]
                ))
                .await;
            }

            async fn set(&mut self, version: u64) -> (Value, Vec<u8>) {
                let (request, raw) = self.request_raw("doc.set").await;
                let params = request["params"].as_object().unwrap();
                assert_eq!(params.len(), 3);
                assert_eq!(params["name"], DOCUMENT);
                assert_eq!(params["version"], version);
                (request, raw)
            }

            async fn conflict(&mut self, request: &Value) {
                let error = json!({"code":-32000,"message":"conflict","data":{"kind":"conflict"}});
                self.rpc(&json!({"jsonrpc":"2.0","id":request["id"],"error":error}).to_string())
                    .await;
            }

            async fn data(&mut self, bytes: &[u8]) {
                self.bytes(&frame::encode(CHANNEL, Kind::Data, bytes)).await;
            }

            async fn credited(&mut self, count: usize) {
                let mut seen = 0;
                while seen < count {
                    let (channel, kind, bytes) = self.frame().await.unwrap();
                    assert_eq!((channel, kind), (CHANNEL, Kind::Credit as u8));
                    seen += u32::from_le_bytes(bytes.try_into().unwrap()) as usize;
                }
                assert_eq!(seen, count);
            }

            async fn quiet(&mut self) {
                self.quiet_until(Instant::now() + Duration::from_millis(25))
                    .await;
            }

            async fn quiet_until(&mut self, until: Instant) {
                assert!(
                    timeout_at(until, self.0.fill_buf()).await.is_err(),
                    "unexpected traffic or close"
                );
            }

            async fn closed(&mut self) {
                while let Some((channel, kind, _)) = self.frame().await {
                    assert_eq!(
                        (channel, kind),
                        (CHANNEL, Kind::Credit as u8),
                        "unexpected call before EOF"
                    );
                }
            }
        }

        fn doc_event(seq: u64, version: u64, name: &str, machine: Option<&str>) -> String {
            let mut event = json!({"jsonrpc":"2.0","method":"event","params":{
                "type":"doc","seq":seq,"data":{"name":name,"version":version}
            }});
            if let Some(machine) = machine {
                event["params"]["machine"] = json!(machine);
            }
            format!("{event}\n")
        }

        fn spawn_spec(group: Option<&str>, key: Option<&str>, shell: bool) -> (SpawnSpec, Value) {
            let mut labels = BTreeMap::new();
            if !shell {
                labels.extend([
                    ("name".into(), "request title".into()),
                    ("herdr.tab".into(), "request tab".into()),
                ]);
            }
            if let Some(key) = key {
                labels.insert("herdr.space".into(), key.into());
            }
            let spec = SpawnSpec {
                argv: if shell {
                    vec![]
                } else {
                    vec!["/request/program".into(), "--arg".into()]
                },
                cwd: if group.is_none() {
                    "/project/sub"
                } else {
                    "/project"
                }
                .into(),
                env: BTreeMap::from([("FROM_REQUEST".into(), "kept".into())]),
                labels,
                cols: 92,
                rows: 27,
                group: group.map(|key| TermGroup {
                    key: key.to_owned(),
                    space_name: None,
                    tab_name: None,
                }),
            };
            let mut wire_labels = spec.labels.clone();
            if let Some(group) = group {
                wire_labels
                    .entry("herdr.space".into())
                    .or_insert_with(|| group.into());
            }
            let expected = json!({"argv":spec.argv,"cwd":spec.cwd,"env":spec.env,
                "labels":wire_labels,"size":{"cols":92,"rows":27},"no_parent":true});
            (spec, expected)
        }

        #[tokio::test]
        async fn adopted_tab_spawn_inputs() {
            for (inferred, explicit, shell, wire, name) in [
                (
                    Some("s"),
                    None,
                    true,
                    json!({"address":"t1","argv":["/returned/login-shell"]}),
                    "login-shell",
                ),
                (
                    Some("inferred"),
                    Some("s"),
                    false,
                    json!({"address":"t1","argv":["/returned/program"],
                        "labels":{"name":"Returned label","herdr.space":"returned","where":"Space / Returned tab"}}),
                    "Returned label",
                ),
                (
                    None,
                    Some("s"),
                    false,
                    json!({"address":"t1","argv":["/returned/program"],
                        "labels":{"herdr.space":"returned","where":"Space / Returned tab"}}),
                    "Returned tab",
                ),
                (
                    Some("s"),
                    None,
                    false,
                    json!({"address":"t1","argv":["/returned/program"],
                        "labels":{"name":"x".repeat(NAME_LABEL_MAX_BYTES + 1)}}),
                    "program",
                ),
                (
                    Some("inferred"),
                    Some("s"),
                    false,
                    json!({"address":"t1","argv":[],
                        "labels":{"name":" \u{2066} \t","herdr.space":"returned","where":"Space / \u{2066}"}}),
                    "hc:t1",
                ),
            ] {
                let core = Core::new();
                let backend = core.backend().await;
                let (spec, params) = spawn_spec(inferred, explicit, shell);
                // The fake hasn't even answered the naming job's hello yet.
                assert_eq!(
                    core.spawn(&backend, spec, params, Ok(wire)).await.unwrap(),
                    TermId("hc:t1".into())
                );
                let (mut control, mut stream) = core.subscribed(0).await;
                control.document(3, ADOPTED).await;
                let (set, _) = control.set(3).await;
                assert_eq!(set["params"]["value"]["spaces"][0]["tabs"][0]["name"], name);
                control.result(&set, json!({"version":4})).await;
                control.closed().await;
                stream.closed().await;
            }
        }

        #[tokio::test]
        async fn bad_spawn_inputs_dont_schedule_naming() {
            for (key, reply, returned) in [
                (
                    Some(" \u{0001} "),
                    Ok(json!({"address":"t1","argv":["/bin/zsh"]})),
                    Some("hc:t1"),
                ),
                (
                    Some("s"),
                    Ok(json!({"address":"t1","argv":false})),
                    Some("hc:t1"),
                ),
                (Some("s"), Ok(json!({"address":""})), Some("hc:")),
                (Some("s"), Ok(json!({"address":"other/t1"})), None),
                (
                    Some("s"),
                    Err(json!({"code":-32000,"message":"failed"})),
                    None,
                ),
            ] {
                let core = Core::new();
                let backend = core.backend().await;
                let (spec, params) = spawn_spec(Some("inferred"), key, false);
                let reply = core.spawn(&backend, spec, params, reply).await;
                assert_eq!(reply.ok().as_ref().map(|id| id.0.as_str()), returned);
                assert!(backend.naming.lock().unwrap().is_empty());
            }
        }

        #[tokio::test]
        async fn last_backend_owner_drop_closes_naming_pair() {
            let core = Core::new();
            let backend = Arc::new(core.backend().await);
            let env = Arc::clone(&backend.env);
            let other_owner = Arc::clone(&backend);
            let (spec, params) = spawn_spec(Some("s"), None, true);
            core.spawn(
                &backend,
                spec,
                params,
                Ok(json!({"address":"t1","argv":["/bin/zsh"]})),
            )
            .await
            .unwrap();
            let (mut control, mut stream) = core.subscribed(0).await;
            control.get().await;
            drop(backend);
            control.quiet().await;
            drop(other_owner);
            control.closed().await;
            stream.closed().await;
            assert_eq!(env.core_id.as_deref(), Some(PIN));
        }

        #[tokio::test]
        async fn adopted_tab_stream_and_lifetime() {
            let core = Core::new();
            let outcome = core.run(async {
                let (mut control, mut stream) = core.subscribed(10).await;
                let initial = control.get().await;
                let ignored = [
                    doc_event(10, 99, DOCUMENT, None),
                    doc_event(800, 99, "other-doc-é", None),
                        doc_event(900, 99, DOCUMENT, Some("other-machine")),
                        "{\"method\":\"event\",\"params\":{\"type\":\"missed\",\"machine\":\"remote\"}}\n".into(),
                    "{\"method\":\"heartbeat\",\"params\":{\"seq\":999}}\n".into(),
                ].concat();
                let split = ignored.find('é').unwrap() + 1;
                stream.data(&ignored.as_bytes()[..split]).await;
                stream.credited(split).await;
                let pending = doc_event(23, 2, DOCUMENT, None);
                let rest = [&ignored.as_bytes()[split..], pending.as_bytes()].concat();
                stream.data(&rest).await;
                stream.credited(rest.len()).await;
                control.quiet().await;
                control.result(&initial, json!({"value":serde_json::from_str::<Value>(EMPTY).unwrap(),"version":1})).await;

                let duplicate = doc_event(23, 99, DOCUMENT, None);
                stream.data(duplicate.as_bytes()).await;
                stream.credited(duplicate.len()).await;
                control.document(2, EMPTY).await;
                control.quiet().await;
                let jump = doc_event(90, 3, DOCUMENT, None);
                stream.data(jump.as_bytes()).await;
                stream.credited(jump.len()).await;
                control.document(3, ADOPTED).await;
                let (set, _) = control.set(3).await;
                control.result(&set, json!({"version":4})).await;
                control.closed().await;
                stream.closed().await;
            }).await;
            assert_eq!(outcome, Outcome::Named);
        }

        #[tokio::test]
        async fn adoption_stream_reopens_and_reseeds_only_against_the_pin() {
            let core = Core::new();
            let outcome = core
                .run(async {
                    let (mut control, mut stream) = core.subscribed(800).await;
                    control.document(1, EMPTY).await;
                    stream
                        .data(b"{\"method\":\"event\",\"params\":{\"type\":\"missed\"}}\n")
                        .await;
                    control.closed().await;
                    stream.closed().await;

                    let (mut control, mut stream) = core.subscribed(0).await;
                    control.document(2, EMPTY).await;
                    let update = doc_event(3, 3, DOCUMENT, None);
                    stream.data(update.as_bytes()).await;
                    control.document(3, EMPTY).await;
                    drop(stream);
                    control.closed().await;

                    let (mut control, mut stream) = core.subscribed(4).await;
                    control.document(4, EMPTY).await;
                    stream.bytes(&frame::close(CHANNEL)).await;
                    control.closed().await;
                    stream.closed().await;

                    let (mut control, mut stream) = core.subscribed(5).await;
                    control.document(5, EMPTY).await;
                    stream.data(&vec![b' '; LINE_LIMIT + 1]).await;
                    control.closed().await;
                    stream.closed().await;

                    let mut replacement = core.hello("replacement", true).await;
                    replacement.closed().await;
                })
                .await;
            assert_eq!(outcome, Outcome::CoreChanged);
        }

        #[tokio::test]
        async fn missing_documents_are_terminal_even_with_a_creation_wake() {
            for version in [0, 7] {
                let core = Core::new();
                let outcome = core
                    .run(async {
                        let (mut control, mut stream) = core.subscribed(0).await;
                        let get = control.get().await;
                        let creation = doc_event(1, version + 1, DOCUMENT, None);
                        stream.data(creation.as_bytes()).await;
                        stream.credited(creation.len()).await;
                        control
                            .result(&get, json!({"value":null,"version":version}))
                            .await;
                        control.closed().await;
                        stream.closed().await;
                    })
                    .await;
                assert_eq!(outcome, Outcome::Missing);
            }
        }

        #[tokio::test]
        async fn optional_doc_methods_and_filtered_subscription() {
            let core = Core::new();
            let outcome = core
                .run(async {
                    let mut without_docs = core.hello(PIN, false).await;
                    without_docs.closed().await;
                })
                .await;
            assert_eq!(outcome, Outcome::Unsupported);

            let core = Core::new();
            let outcome = core
                .run(async {
                    let mut control = core.hello(PIN, true).await;
                    let mut stream = core.hello(PIN, true).await;
                    let subscribe = stream.request("events.subscribe").await;
                    stream
                        .rpc(
                            &json!({"jsonrpc":"2.0","id":subscribe["id"],
                                "error":{"code":-32602,"message":"unsupported filter"}
                            })
                            .to_string(),
                        )
                        .await;
                    control.closed().await;
                    stream.closed().await;
                })
                .await;
            assert_eq!(outcome, Outcome::Unsupported);
        }

        #[tokio::test]
        async fn an_invalid_subscription_snapshot_cannot_authorize_a_get() {
            for result in [
                json!({"seq":0,"channel":0,"terminals":[]}),
                json!({"seq":"0","channel":CHANNEL,"terminals":[]}),
                json!({"seq":0,"channel":CHANNEL}),
                json!({"seq":0,"channel":CHANNEL,"terminals":null}),
            ] {
                let core = Core::new();
                let outcome = core
                    .run(async {
                        let mut control = core.hello(PIN, true).await;
                        let mut stream = core.hello(PIN, true).await;
                        let subscribe = stream.request("events.subscribe").await;
                        stream.result(&subscribe, result).await;
                        control.closed().await;
                        stream.closed().await;
                    })
                    .await;
                assert_eq!(outcome, Outcome::InvalidStream);
            }
        }

        #[tokio::test]
        async fn get_timeout_drops_both_connections() {
            let core = Core::new();
            let outcome = core
                .run(async {
                    let (mut control, mut stream) = core.subscribed(0).await;
                    control.get().await;
                    control.closed().await;
                    stream.closed().await;
                })
                .await;
            assert_eq!(outcome, Outcome::Timeout);
        }

        #[tokio::test]
        async fn unadopted_document_times_out_without_polling_even_after_reconnect() {
            async fn scenario(reconnect: bool) {
                let core = Core::new();
                let job = core.job();
                let deadline = job.deadline;
                let ((outcome, ended), ()) =
                    tokio::join!(async { (job.name_tab().await, Instant::now()) }, async {
                        let (mut control, mut stream) = core.subscribed(20).await;
                        control.document(1, EMPTY).await;
                        if reconnect {
                            control.quiet_until(deadline - Duration::from_secs(7)).await;
                            stream.bytes(&frame::close(CHANNEL)).await;
                            tokio::join!(control.closed(), stream.closed());
                            (control, stream) = core.subscribed(0).await;
                            control.document(2, EMPTY).await;
                        }
                        // The valid layout does not contain the target. Until the original
                        // deadline there must be neither another request nor an early close.
                        control.quiet_until(deadline - Duration::from_secs(1)).await;
                        timeout_at(deadline + OPERATION, async {
                            tokio::join!(control.closed(), stream.closed());
                        })
                        .await
                        .expect("both connections must close at the original job deadline");
                    },);
                assert_eq!(outcome, Outcome::Timeout);
                assert!(
                    ended >= deadline,
                    "the job ended before its adoption deadline"
                );
            }

            tokio::join!(scenario(false), scenario(true));
        }

        #[tokio::test]
        async fn adopted_tab_raw_replies_are_validated_before_use() {
            for result in [
                r#"{"value":null}"#,
                r#"{"version":1}"#,
                r#"{"value":null,"version":1,"version":2}"#,
                r#"{"value":null,"value":null,"version":1}"#,
                r#"{"value":{},"version":0}"#,
                r#"[null,1]"#,
            ] {
                let core = Core::new();
                let outcome = core
                    .run(async {
                        let (mut control, mut stream) = core.subscribed(0).await;
                        let get = control.get().await;
                        control
                            .rpc(&format!(
                                r#"{{"jsonrpc":"2.0","id":{},"result":{result}}}"#,
                                get["id"]
                            ))
                            .await;
                        control.closed().await;
                        stream.closed().await;
                    })
                    .await;
                assert_eq!(outcome, Outcome::InvalidRead, "{result}");
            }
            for body in [
                r#""jsonrpc":"1.0","result":{}"#,
                r#""jsonrpc":"2.0","jsonrpc":"2.0","result":{}"#,
                r#""jsonrpc":"2.0","result":null,"error":null"#,
                r#""jsonrpc":"2.0","result":null,"result":{}"#,
                r#""jsonrpc":"2.0""#,
            ] {
                let core = Core::new();
                let outcome = core
                    .run(async {
                        let (mut control, mut stream) = core.subscribed(0).await;
                        let get = control.get().await;
                        control
                            .rpc(&format!(r#"{{"id":{},{body}}}"#, get["id"]))
                            .await;
                        control.closed().await;
                        stream.closed().await;
                    })
                    .await;
                assert_eq!(outcome, Outcome::InvalidRead, "{body}");
            }
        }

        #[tokio::test]
        async fn contradictory_node_members_prevent_a_write() {
            let target = block(json!({"terminal":"t1"}));
            let mut roots = vec![
                json!({"id":"b","type":"block","content":{"terminal":"t1"},
                    "children":[block(json!({"terminal":"t2"}))]}),
                json!({"id":"b","type":"block","content":{"terminal":"t1"},"children":null}),
            ];
            for kind in ["row", "column", "stack"] {
                for content in [json!({"terminal":"t2"}), Value::Null] {
                    roots.push(json!({"id":"c","type":kind,"children":[target],"content":content}));
                }
            }
            for root in roots {
                let doc = layout(root).to_string();
                let core = Core::new();
                let outcome = core
                    .run(async {
                        let (mut control, mut stream) = core.subscribed(0).await;
                        control.document(1, &doc).await;
                        control.closed().await;
                        stream.closed().await;
                    })
                    .await;
                assert_eq!(outcome, Outcome::InvalidLayout, "{doc}");
            }
        }

        #[tokio::test]
        async fn no_replay_after_set_cutoff_or_wrong_acknowledgement() {
            for (response, close_stream, expected) in [
                (
                    Some(r#""result":{"version":17}"#),
                    false,
                    Outcome::WriteOutcomeUnknown,
                ),
                (
                    Some(r#""result":{"version":2,"version":2}"#),
                    false,
                    Outcome::WriteOutcomeUnknown,
                ),
                (
                    Some(r#""error":{"message":"not a conflict","data":{"kind":"conflict"}}"#),
                    false,
                    Outcome::WriteOutcomeUnknown,
                ),
                (
                    Some(
                        r#""error":{"code":-32603,"message":"internal","data":{"kind":"conflict"}}"#,
                    ),
                    false,
                    Outcome::WriteRefused,
                ),
                (None, true, Outcome::WriteOutcomeUnknown),
                (None, false, Outcome::WriteOutcomeUnknown),
            ] {
                let core = Core::new();
                let outcome = core
                    .run(async {
                        let (mut control, mut stream) = core.subscribed(0).await;
                        control.document(1, ADOPTED).await;
                        let (set, _) = control.set(1).await;
                        if let Some(response) = response {
                            control
                                .rpc(&format!(
                                    r#"{{"jsonrpc":"2.0","id":{},{response}}}"#,
                                    set["id"]
                                ))
                                .await;
                        } else if close_stream {
                            stream.bytes(&frame::close(CHANNEL)).await;
                        }
                        control.closed().await;
                        stream.closed().await;
                    })
                    .await;
                assert_eq!(outcome, expected);
            }
        }

        fn stall(writer: &mpsc::Sender<Vec<u8>>) -> Vec<mpsc::Permit<'_, Vec<u8>>> {
            (0..writer.max_capacity())
                .map(|_| writer.try_reserve().unwrap())
                .collect()
        }

        #[tokio::test]
        async fn credit_owed_while_writer_is_stalled_flushes_without_another_frame() {
            let core = Core::new();
            let (mut pair, mut control, mut stream) = core.pair().await;
            let writer = pair.subscription.writer.clone();
            let held = stall(&writer);
            let (reply, ()) = tokio::join!(
                pair.call(
                    Instant::now() + TOTAL,
                    "doc.get",
                    json!({"name":DOCUMENT}),
                    false
                ),
                async {
                    let get = control.get().await;
                    let line = b"{\"method\":\"heartbeat\"}\n{\"method\":";
                    stream.data(line).await;
                    stream.quiet().await;
                    drop(held);
                    stream.credited(line.len()).await;
                    stream.quiet().await;
                    control
                        .result(&get, json!({"version":1,"value":null}))
                        .await;
                }
            );
            assert!(reply.is_ok());
            assert_eq!(pair.subscription.part, b"{\"method\":");
        }

        #[tokio::test]
        async fn pre_enqueue_deadline_or_gap_never_sends_a_set() {
            for gap in [false, true] {
                let core = Core::new();
                let (mut pair, mut control, mut stream) = core.pair().await;
                let writer = pair.control.sender().unwrap();
                let held = stall(&writer);
                let deadline = Instant::now() + if gap { WAIT } else { Duration::from_millis(30) };
                let (result, ()) = tokio::join!(
                    pair.call(
                        deadline,
                        "doc.set",
                        json!({"name":DOCUMENT,"version":1,"value":{}}),
                        true
                    ),
                    async {
                        if gap {
                            control.quiet().await;
                            stream.data(b"{\"method\":\"missed\"}\n").await;
                        }
                    }
                );
                let expected = if gap {
                    Interrupted::Lost
                } else {
                    Interrupted::TimedOut
                };
                assert!(matches!(result, Err(Stop::Interrupted(error)) if error == expected));
                drop(held);
                control.quiet().await;
                drop(pair);
                control.closed().await;
                stream.closed().await;
            }
        }

        #[tokio::test]
        async fn invalidation_after_drain_prevents_set_and_recovers_with_a_fresh_read() {
            for close_frame in [true, false] {
                let core = Core::new();
                let mut job = core.job();
                let (cutoff, reached) = oneshot::channel();
                *job.after_set_drain.get_mut().unwrap() = Some(cutoff);
                let (finished, mut outcome) = oneshot::channel();
                tokio::join!(
                    async { finished.send(job.name_tab().await).unwrap() },
                    async {
                        let (mut control, mut stream) = core.subscribed(20).await;
                        control.document(3, ADOPTED).await;
                        timeout(WAIT, reached).await.unwrap().unwrap();
                        // The set has a writer permit and the final drain saw no frames.
                        // Publish a real invalidation before it can enter the enqueue gate.
                        if close_frame {
                            stream.bytes(&frame::close(CHANNEL)).await;
                        } else {
                            stream.0.get_mut().shutdown().await.unwrap();
                        }
                        control.closed().await;
                        stream.closed().await;

                        let (mut control, mut stream) = tokio::select! {
                            pair = core.subscribed(0) => pair,
                            ended = &mut outcome => panic!("expected fresh read after pre-enqueue invalidation, got {:?}", ended.unwrap()),
                        };
                        control.document(8, ADOPTED).await;
                        let (set, _) = control.set(8).await;
                        control.result(&set, json!({"version":9})).await;
                        control.closed().await;
                        stream.closed().await;
                        assert_eq!(outcome.await.unwrap(), Outcome::Named);
                    },
                );
            }
        }

        fn set_value(bytes: &[u8]) -> &str {
            #[derive(Deserialize)]
            struct SetRequest<'a> {
                #[serde(borrow)]
                params: Params<'a>,
            }
            #[derive(Deserialize)]
            struct Params<'a> {
                #[serde(borrow)]
                value: &'a RawValue,
            }
            let request: SetRequest<'_> = serde_json::from_slice(bytes).unwrap();
            request.params.value.get()
        }

        #[tokio::test]
        async fn adopted_tab_absent_name_splice_preserves_framed_bytes() {
            let original = r#"{
  "opaque" : {"array":[1.00e+0, -0, "a\u0020b"]},
  "spaces":[{ "id":"s","tabs":[
    {"id":"a","root":{"id":"b","type":"block","content":{"terminal":"t1"}},
     "geometry" : [0.50, 99999999999999999999]  }
  ] }]
}"#;
            let expected = r#"{
  "opaque" : {"array":[1.00e+0, -0, "a\u0020b"]},
  "spaces":[{ "id":"s","tabs":[
    {"id":"a","root":{"id":"b","type":"block","content":{"terminal":"t1"}},
     "geometry" : [0.50, 99999999999999999999]  ,"name":"name"}
  ] }]
}"#;
            let core = Core::new();
            let outcome = core
                .run(async {
                    let (mut control, mut stream) = core.subscribed(0).await;
                    control.document(3, original).await;
                    let (set, bytes) = control.set(3).await;
                    assert_eq!(set_value(&bytes), expected);
                    control.result(&set, json!({"version":4})).await;
                    control.closed().await;
                    stream.closed().await;
                })
                .await;
            assert_eq!(outcome, Outcome::Named);
        }

        #[tokio::test]
        async fn adopted_tab_cas_splices_the_fresh_framed_value() {
            let fresh = r#"{ "spaces": [{"id":"s","tabs":[
                {"id":"a","root":{"type":"block","id":"b","content":{"terminal":"t2"}}},
                {"id":"moved","\u006eame" : "", "root":{"id":"b","type":"block","content":{"terminal":"t\u0031"}},
                 "meta":{"geometry":[0.50, -0, 99999999999999999999,1.1234567890123456789e-08]}}
            ]}], "header":{"id":"other","name":"","terminal":"t1"} }"#;
            let core = Core::new();
            let outcome = core
                .run(async {
                    let (mut control, mut stream) = core.subscribed(0).await;
                    control.document(3, ADOPTED).await;
                    let (set, _) = control.set(3).await;
                    control.conflict(&set).await;
                    control.document(7, fresh).await;
                    let (set, bytes) = control.set(7).await;
                    assert_eq!(
                        set_value(&bytes),
                        fresh.replacen(r#""\u006eame" : """#, r#""\u006eame" : "name""#, 1)
                    );
                    control
                        .result(&set, json!({"version":8, "extra":"allowed"}))
                        .await;
                    control.closed().await;
                    stream.closed().await;
                })
                .await;
            assert_eq!(outcome, Outcome::Named);
        }

        #[tokio::test]
        async fn conflict_reread_respects_competing_name_shared_content_and_deletion() {
            let shared = layout(json!({"id":"r","type":"stack","active":"b","children":[
                block(json!({"terminal":"t1"})), {"id":"other","type":"block","content":{"context":"agent-pane"}}
            ]})).to_string();
            let named = ADOPTED.replace(r#""id":"a","root""#, r#""id":"a","name":" ","root""#);
            for (fresh, expected) in [
                (named.as_str(), Outcome::AlreadyNamed),
                (shared.as_str(), Outcome::SharedTab),
                ("null", Outcome::Missing),
            ] {
                let core = Core::new();
                let outcome = core
                    .run(async {
                        let (mut control, mut stream) = core.subscribed(0).await;
                        control.document(1, ADOPTED).await;
                        let (set, _) = control.set(1).await;
                        control.conflict(&set).await;
                        control.document(2, fresh).await;
                        control.closed().await;
                        stream.closed().await;
                    })
                    .await;
                assert_eq!(outcome, expected);
            }
        }

        #[tokio::test]
        async fn conflict_retries_are_bounded() {
            let core = Core::new();
            let outcome = core
                .run(async {
                    let (mut control, mut stream) = core.subscribed(0).await;
                    for version in 1..=4 {
                        control.document(version, ADOPTED).await;
                        let (set, _) = control.set(version).await;
                        control.conflict(&set).await;
                    }
                    control.closed().await;
                    stream.closed().await;
                })
                .await;
            assert_eq!(outcome, Outcome::ConflictExhausted);
        }

        #[tokio::test]
        async fn conflict_reread_does_not_use_membership_from_the_old_value() {
            let core = Core::new();
            let outcome = core
                .run(async {
                    let (mut control, mut stream) = core.subscribed(0).await;
                    control.document(1, ADOPTED).await;
                    let (set, _) = control.set(1).await;
                    control.conflict(&set).await;
                    let moved_out = ADOPTED.replace(r#""id":"s""#, r#""id":"another-space""#);
                    control.document(2, &moved_out).await;
                    control.quiet().await;
                    let change = doc_event(14, 3, DOCUMENT, None);
                    stream.data(change.as_bytes()).await;
                    control.document(3, "null").await;
                    control.closed().await;
                    stream.closed().await;
                })
                .await;
            assert_eq!(outcome, Outcome::Missing);
        }
    }
}
