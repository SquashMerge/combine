//! Pinned management of the herdr-app document. Its CAS and terminal RPCs have separate
//! acknowledgments; nothing after a possible send is replayed.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::io::Read as _;
use std::time::Duration;

use combine_protocol::{
    ClosePreviewTerminal, CloseRemainingTerminal, CloseTerminalOutcome as EndOutcome,
    DaemonMessage, DependentTerminal, ManagedSpace, RequestId, ShellOutcome,
    SpaceManagementOp as Op, SpaceManagementOutcome as Reply,
    SpaceManagementRefusalCode as Refusal, SpaceManagementResult, TermId, TerminalAttention,
    WireMessage,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, value::RawValue};
use tokio::time::{sleep, timeout_at, Instant};

use super::adopted_tab::visit_membership;
use super::connection::Connection;
use super::jsonrpc::{
    address_of, is_remote, place, raw_object, raw_response, term_id, told_from_tab, RpcError,
    HERDR_SPACE_LABEL, WHERE_LABEL, WHERE_SEPARATOR,
};
use super::Env;
use crate::model::{folder_name, plain_name, NAME_LABEL_MAX_BYTES};
use crate::ports::{
    space_management_refused, DirectoryRead, ReadHostDirectory, SpaceManagementAnswer,
    SpaceManagementProof, SpaceManagementWork,
};

const DOCUMENT: &str = "herdr-app";
const DOCUMENT_LIMIT: usize = 1024 * 1024;
/// herdr-app's own document without a space: it writes this and no other field, and reads a
/// document that was never written as this one.
const FIRST_DOCUMENT: &str = r#"{"spaces":[]}"#;
const ID_LIMIT: usize = 1024;
const PHASE: Duration = Duration::from_secs(12);
const CALL: Duration = Duration::from_secs(2);
const SHELL_PHASE: Duration = Duration::from_secs(4);
const BACKOFF: [u64; 3] = [50, 100, 200];
const METHODS: [&str; 6] = [
    "doc.get",
    "doc.set",
    "terminal.list",
    "terminal.get",
    "terminal.run",
    "terminal.kill",
];
const CLOSE_MESSAGE: &str = "The space was removed. Some confirmed sessions could not be resolved.";
const DEPENDENCY_STOP: &str = "The space was removed. Terminal dependencies changed or could not be verified; no further Ends were sent.";

pub(super) async fn manage(
    env: &Env,
    work: SpaceManagementWork,
    directories: &ReadHostDirectory,
) -> SpaceManagementAnswer {
    let result = match env.core_id.as_deref() {
        None => Err(Refusal::UnsupportedHost),
        Some(pin) if pin != work.instance => Err(Refusal::HostChanged),
        Some(pin) => {
            Manager {
                env,
                pin,
                directories,
            }
            .execute(work)
            .await
        }
    };
    result.unwrap_or_else(|code| space_management_refused(code).into())
}

struct Manager<'a> {
    env: &'a Env,
    pin: &'a str,
    directories: &'a ReadHostDirectory,
}

impl Manager<'_> {
    async fn open(&self, deadline: Instant) -> Result<Peer, Refusal> {
        let (connection, _frames) = Connection::open_raw(&self.env.config.socket, deadline, CALL)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let hello = connection.hello();
        match hello.core_id.as_deref() {
            Some(id) if id == self.pin => {}
            Some(_) => return Err(Refusal::HostChanged),
            None => return Err(Refusal::UnsupportedHost),
        }
        if !METHODS.iter().all(|method| hello.has_method(method)) {
            return Err(Refusal::UnsupportedHost);
        }
        Ok(Peer {
            connection,
            deadline,
        })
    }

    async fn execute(&self, work: SpaceManagementWork) -> Result<SpaceManagementAnswer, Refusal> {
        let deadline = Instant::now() + PHASE;
        let result = match work.op {
            Op::Inventory {} => {
                let document = self.open(deadline).await?.document().await?;
                let layout = document.layout()?;
                Reply::Inventory {
                    spaces: layout.spaces.into_iter().map(|entry| entry.space).collect(),
                }
            }
            Op::Browse { path } => {
                self.open(deadline).await?;
                let directory =
                    timeout_at(deadline, (self.directories)(path, DirectoryRead::Browse))
                        .await
                        .map_err(|_| Refusal::Unavailable)??;
                Reply::Directory {
                    path: directory.path,
                    parent: directory.parent,
                    entries: directory.entries,
                    truncated: directory.truncated,
                }
            }
            Op::Create { folder, name } => self.create(folder, name, deadline).await?,
            Op::Rename { space, name } => self.rename(&space, &name, deadline).await?,
            Op::PreviewClose { space } => return self.preview(&space, work.offer, deadline).await,
            Op::Close { space, .. } => {
                let proof = take_proof(work.proof, &space, Refusal::StalePreview)?;
                self.close(proof, deadline).await?
            }
            Op::InspectSpace { space } => {
                return self.inspect(&space, work.offer, deadline).await;
            }
            Op::StartShell { space, .. } => {
                let proof = take_proof(work.proof, &space, Refusal::StaleEmptyCheck)?;
                self.start_shell(proof, deadline).await?
            }
            Op::CheckEndRecovery {
                terminal,
                created_ms,
            } => {
                let address = address_of(&terminal)
                    .filter(|id| local_id(id))
                    .ok_or(Refusal::AmbiguousOwnership)?;
                if created_ms == 0 {
                    return Err(Refusal::AmbiguousOwnership);
                }
                let peer = self.open(deadline).await?;
                let current = peer.terminal(address).await?.is_some_and(|facts| {
                    facts.state == State::Live && facts.created_ms == created_ms
                });
                Reply::EndRecovery {
                    terminal,
                    created_ms,
                    current,
                }
            }
            Op::PreviewEndRecovery {
                terminal,
                created_ms,
            } => {
                return self
                    .preview_end(terminal, created_ms, work.offer, deadline)
                    .await;
            }
            Op::ConfirmEndRecovery { terminal, .. } => {
                let proof = work
                    .proof
                    .and_then(|proof| proof.downcast::<EndPlan>().ok())
                    .filter(|plan| plan.root.preview.id == terminal)
                    .ok_or(Refusal::DependenciesChanged)?;
                self.recover_end(&proof, deadline).await?
            }
        };
        Ok(result.into())
    }

    async fn check_directory(&self, path: &str, deadline: Instant) -> Result<(), Refusal> {
        if Instant::now() >= deadline {
            return Err(Refusal::Unavailable);
        }
        timeout_at(
            deadline,
            (self.directories)(path.to_owned(), DirectoryRead::Check),
        )
        .await
        .map_err(|_| Refusal::Unavailable)??;
        // A completed blocking read and the timer can both be ready on the same poll.
        if Instant::now() >= deadline {
            return Err(Refusal::Unavailable);
        }
        Ok(())
    }

    async fn create(
        &self,
        folder: String,
        name: String,
        deadline: Instant,
    ) -> Result<Reply, Refusal> {
        let name = name.trim();
        if !name_fits(name) {
            return Err(Refusal::InvalidName);
        }
        let space = ManagedSpace {
            id: new_id()?,
            name: plain_name(name),
            folder,
        };
        let entry = serde_json::to_string(&json!({
            "id": space.id, "name": name, "folder": space.folder, "tabs": [],
        }))
        .map_err(|_| Refusal::LayoutUnreadable)?;
        for attempt in 0..=BACKOFF.len() {
            let peer = self.open(deadline).await?;
            let document = peer.document_or_first().await?;
            let layout = document.layout()?;
            if layout.spaces.iter().any(|other| other.space.id == space.id) {
                return Err(Refusal::LayoutConflict);
            }
            self.check_directory(&space.folder, deadline).await?;
            shell_receipt_fits(&space, true)?;
            let updated = layout.append(&entry)?;
            match peer.set(document.version, &updated).await? {
                Cas::Acknowledged => return Ok(self.run_shell(space, name, true).await),
                Cas::Unknown => return Ok(commit_unknown(space)),
                Cas::Conflict => backoff(attempt, deadline).await?,
            }
        }
        unreachable!("the final conflict exhausts the retry budget")
    }

    /// Renames the entry, then says the new name in the `where` of its terminals, as the herdr app
    /// does when it reads the document. Without the app nobody else would.
    async fn rename(&self, id: &str, name: &str, deadline: Instant) -> Result<Reply, Refusal> {
        let name = name.trim();
        if !name_fits(name) {
            return Err(Refusal::InvalidName);
        }
        for attempt in 0..=BACKOFF.len() {
            let peer = self.open(deadline).await?;
            let document = peer.document().await?;
            let layout = document.layout()?;
            let entry = layout.find(id)?;
            let space = ManagedSpace {
                name: plain_name(name),
                ..entry.space.clone()
            };
            fits(rename_incomplete(space.clone()))?;
            let (old, updated) = layout.rename(entry, name)?;
            let cas = if old == name {
                Cas::Acknowledged
            } else {
                peer.set(document.version, &updated).await?
            };
            match cas {
                Cas::Acknowledged => {
                    return Ok(if self.relabel(id, &old, name).await {
                        Reply::Renamed { space }
                    } else {
                        rename_incomplete(space)
                    });
                }
                Cas::Unknown => return Ok(commit_unknown(space)),
                Cas::Conflict => backoff(attempt, deadline).await?,
            }
        }
        unreachable!("the final conflict exhausts the retry budget")
    }

    /// Whether the space's terminals now say its new name, also those that said nothing of where
    /// they are.
    async fn relabel(&self, id: &str, old: &str, name: &str) -> bool {
        #[derive(Deserialize)]
        struct List {
            terminals: Vec<Labelled>,
        }

        let Ok(peer) = self.open(Instant::now() + PHASE).await else {
            return false;
        };
        let Ok(reply) = peer.terminals().await else {
            return false;
        };
        let Ok(list) = serde_json::from_str::<List>(reply.get()) else {
            return false;
        };
        let mut all = true;
        for terminal in list.terminals {
            if terminal.is_in(id) && !is_remote(&terminal.address) {
                all &= peer.tell(&terminal.address, id, old, name).await;
            }
        }
        all
    }

    async fn preview(
        &self,
        id: &str,
        offer: u64,
        deadline: Instant,
    ) -> Result<SpaceManagementAnswer, Refusal> {
        let peer = self.open(deadline).await?;
        let document = peer.document().await?;
        let layout = document.layout()?;
        let entry = layout.find(id)?;
        let proof = layout.close_proof(entry, &peer.terminals().await?)?;
        proof.close_receipt_fits()?;
        let result = Reply::ClosePreview {
            offer,
            space: proof.space.clone(),
            terminals: proof
                .members
                .iter()
                .map(|member| member.preview.clone())
                .collect(),
            dependents: proof
                .dependents
                .iter()
                .map(|member| member.dependent(&layout))
                .collect(),
        };
        Ok(SpaceManagementAnswer {
            result,
            proof: Some(Box::new(proof)),
        })
    }

    async fn inspect(
        &self,
        id: &str,
        offer: u64,
        deadline: Instant,
    ) -> Result<SpaceManagementAnswer, Refusal> {
        let peer = self.open(deadline).await?;
        let document = peer.document().await?;
        let layout = document.layout()?;
        let entry = layout.find(id)?;
        let proof = layout.proof(entry, &peer.terminals().await?)?;
        let empty = proof.members.is_empty();
        if empty {
            self.check_directory(&proof.space.folder, deadline).await?;
            shell_receipt_fits(&proof.space, false)?;
        }
        Ok(SpaceManagementAnswer {
            result: Reply::SpaceInspection {
                space: proof.space.clone(),
                empty,
                offer: empty.then_some(offer),
            },
            proof: empty.then(|| Box::new(proof) as SpaceManagementProof),
        })
    }

    async fn start_shell(&self, proof: Proof, deadline: Instant) -> Result<Reply, Refusal> {
        let peer = self.open(deadline).await?;
        let doc = peer.document().await?;
        let layout = doc.layout()?;
        let entry = layout
            .find(&proof.space.id)
            .map_err(|_| Refusal::StaleEmptyCheck)?;
        if proof.raw_space != entry.raw.get() || !proof.members.is_empty() {
            return Err(Refusal::StaleEmptyCheck);
        }
        if !layout
            .proof(entry, &peer.terminals().await?)?
            .members
            .is_empty()
        {
            return Err(Refusal::SpaceNotEmpty);
        }
        shell_receipt_fits(&proof.space, false)?;
        self.check_directory(&proof.space.folder, deadline).await?;
        let name = entry.name.clone();
        Ok(self.run_shell(proof.space, &name, false).await)
    }

    async fn run_shell(&self, space: ManagedSpace, name: &str, create: bool) -> Reply {
        let result = match self.open(Instant::now() + SHELL_PHASE).await {
            Err(_) => Err(ShellOutcome::NotStarted),
            Ok(peer) => peer.run_shell(&space, name).await,
        };
        match result {
            Ok(terminal) if create => Reply::Created { space, terminal },
            Ok(terminal) => Reply::ShellStarted { space, terminal },
            Err(shell) => shell_incomplete(space, create, shell),
        }
    }

    async fn close(&self, proof: Proof, deadline: Instant) -> Result<Reply, Refusal> {
        for attempt in 0..=BACKOFF.len() {
            let peer = self.open(deadline).await?;
            let doc = peer.document().await?;
            let layout = doc.layout()?;
            let entry = layout
                .find(&proof.space.id)
                .map_err(|_| Refusal::StalePreview)?;
            let current = layout.close_proof(entry, &peer.terminals().await?)?;
            if proof.raw_space != entry.raw.get() || proof.members != current.members {
                return Err(Refusal::StalePreview);
            }
            if proof.dependents != current.dependents {
                return Err(Refusal::DependenciesChanged);
            }
            proof.close_receipt_fits()?;
            let updated = layout.remove(&proof.space.id)?;
            match peer.set(doc.version, &updated).await? {
                Cas::Acknowledged => return Ok(self.end_confirmed(proof).await),
                Cas::Unknown => return Ok(commit_unknown(proof.space)),
                Cas::Conflict => backoff(attempt, deadline).await?,
            }
        }
        unreachable!("the final conflict exhausts the retry budget")
    }

    async fn end_confirmed(&self, proof: Proof) -> Reply {
        let deadline = Instant::now() + PHASE;
        let mut left = Vec::new();
        let mut ended_count = 0;
        let confirmed: BTreeMap<_, _> = proof
            .members
            .iter()
            .chain(&proof.dependents)
            .map(|member| (member.address.as_str(), member))
            .collect();
        let mut members = proof.members.iter().chain(&proof.dependents);
        let mut message = CLOSE_MESSAGE;
        for member in members.by_ref() {
            match self
                .end_one(Some(&proof.space.id), member, &confirmed, deadline)
                .await
            {
                Ok(End::Resolved) => ended_count += 1,
                Ok(End::Failed) => left.push(member.remaining(EndOutcome::Failed)),
                Ok(End::Unknown) => {
                    left.push(member.remaining(EndOutcome::Unknown));
                    break;
                }
                Err(reason) => {
                    if matches!(
                        reason,
                        Refusal::DependenciesChanged | Refusal::UnverifiedDependencies
                    ) {
                        message = DEPENDENCY_STOP;
                    }
                    left.push(member.remaining(EndOutcome::NotAttempted));
                    break;
                }
            }
        }
        left.extend(members.map(|member| member.remaining(EndOutcome::NotAttempted)));
        if left.is_empty() {
            Reply::Closed {
                space: proof.space,
                ended_count,
            }
        } else {
            Reply::CloseIncomplete {
                space: proof.space,
                ended_count,
                remaining: left,
                message: message.into(),
            }
        }
    }

    async fn preview_end(
        &self,
        terminal: TermId,
        created_ms: u64,
        offer: u64,
        deadline: Instant,
    ) -> Result<SpaceManagementAnswer, Refusal> {
        let address = address_of(&terminal)
            .filter(|address| local_id(address))
            .ok_or(Refusal::AmbiguousOwnership)?;
        let peer = self.open(deadline).await?;
        let doc = peer.document().await?;
        let layout = doc.layout()?;
        let list = peer.terminals().await?;
        let graph = Dependencies::read(&list)?;
        let root = graph.member(address, &layout)?;
        if root.created_ms != created_ms {
            return Err(Refusal::DependenciesChanged);
        }
        let dependents = graph.dependents([address], &layout)?;
        let result = Reply::EndRecoveryPreview {
            terminal,
            offer,
            dependents: dependents
                .iter()
                .map(|member| member.dependent(&layout))
                .collect(),
        };
        Ok(SpaceManagementAnswer {
            result,
            proof: Some(Box::new(EndPlan { root, dependents })),
        })
    }

    async fn recover_end(&self, plan: &EndPlan, deadline: Instant) -> Result<Reply, Refusal> {
        let confirmed = std::iter::once(&plan.root)
            .chain(&plan.dependents)
            .map(|member| (member.address.as_str(), member))
            .collect();
        let ended = match self.end_one(None, &plan.root, &confirmed, deadline).await? {
            End::Resolved => true,
            End::Unknown => false,
            End::Failed => return Err(Refusal::Unavailable),
        };
        Ok(Reply::EndRecoveryResult {
            terminal: plan.root.preview.id.clone(),
            ended,
        })
    }

    async fn end_one(
        &self,
        removed: Option<&str>,
        member: &Member,
        confirmed: &BTreeMap<&str, &Member>,
        deadline: Instant,
    ) -> Result<End, Refusal> {
        let peer = self.open(deadline).await?;
        let doc = peer.document().await?;
        let layout = doc.layout()?;
        if removed.is_some_and(|id| layout.find(id).is_ok()) {
            return Err(Refusal::StalePreview);
        }
        let Some(facts) = peer.terminal(&member.address).await? else {
            return Ok(End::Resolved);
        };
        if facts.created_ms != member.created_ms {
            return Err(Refusal::DependenciesChanged);
        }
        if facts.state == State::Finished {
            return Ok(End::Resolved);
        }
        let current = layout.member(&facts)?;
        if !member.matches(&current, removed) {
            return Err(Refusal::AmbiguousOwnership);
        }
        let list = peer
            .terminals()
            .await
            .map_err(|_| Refusal::UnverifiedDependencies)?;
        let graph = Dependencies::read(&list)?;
        if !member.matches(&graph.member(&member.address, &layout)?, removed) {
            return Err(Refusal::DependenciesChanged);
        }
        for dependent in graph.dependents([member.address.as_str()], &layout)? {
            if !confirmed
                .get(dependent.address.as_str())
                .is_some_and(|confirmed| confirmed.matches(&dependent, removed))
            {
                return Err(Refusal::DependenciesChanged);
            }
        }
        // herdr-core 0.1.23 doesn't combine the list check and kill in one RPC.
        peer.kill(member).await
    }
}

fn new_id() -> Result<String, Refusal> {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|_| Refusal::Unavailable)?;
    let mut id = String::from("sp");
    for byte in bytes {
        let _ = write!(id, "{byte:02x}");
    }
    Ok(id)
}

async fn backoff(attempt: usize, deadline: Instant) -> Result<(), Refusal> {
    let delay = *BACKOFF.get(attempt).ok_or(Refusal::LayoutConflict)?;
    timeout_at(deadline, sleep(Duration::from_millis(delay)))
        .await
        .map_err(|_| Refusal::LayoutConflict)
}

fn fits(result: Reply) -> Result<(), Refusal> {
    DaemonMessage::SpaceManagementResult(SpaceManagementResult {
        request: RequestId(u64::MAX),
        result,
    })
    .encode()
    .map(|_| ())
    .map_err(|_| Refusal::Limit)
}

fn commit_unknown(space: ManagedSpace) -> Reply {
    Reply::CommitUnknown {
        space,
        message: "The layout write could not be confirmed. Refresh before taking another action."
            .into(),
    }
}

/// Whether the user may give a space this name, trimmed. The space must be told from the tab in
/// `<space> / <tab>`.
fn name_fits(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && !name.chars().any(char::is_control)
        && told_from_tab(name)
}

fn rename_incomplete(space: ManagedSpace) -> Reply {
    Reply::RenameIncomplete {
        space,
        message: "The space was renamed, but not all its terminals were told, so the list may show the old name. Rename it again to correct that."
            .into(),
    }
}

fn shell_incomplete(space: ManagedSpace, create: bool, shell: ShellOutcome) -> Reply {
    let message = match shell {
        ShellOutcome::NotStarted => "The host did not start a shell.",
        ShellOutcome::Unknown => "The shell start could not be confirmed. Inspect the space before taking another action.",
    }.into();
    if create {
        Reply::CreateIncomplete {
            space,
            shell,
            message,
        }
    } else {
        Reply::StartShellIncomplete {
            space,
            shell,
            message,
        }
    }
}

fn shell_receipt_fits(space: &ManagedSpace, create: bool) -> Result<(), Refusal> {
    // No accepted ID byte needs more than two JSON bytes: controls are invalid.
    let terminal = term_id(&"\"".repeat(ID_LIMIT));
    fits(if create {
        Reply::Created {
            space: space.clone(),
            terminal,
        }
    } else {
        Reply::ShellStarted {
            space: space.clone(),
            terminal,
        }
    })
}

enum Cas {
    Acknowledged,
    Conflict,
    Unknown,
}
enum End {
    Resolved,
    Failed,
    Unknown,
}

struct Peer {
    connection: Connection,
    deadline: Instant,
}

#[derive(Debug)]
enum CallFailure {
    NotSent,
    Refused(RpcError),
    Unknown,
}

impl Peer {
    async fn call(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<Box<RawValue>, CallFailure> {
        let deadline = self.deadline.min(Instant::now() + CALL);
        let connection = &self.connection;
        let request = connection
            .prepare_raw(method, params)
            .map_err(|_| CallFailure::NotSent)?;
        let permit = timeout_at(deadline, connection.reserve())
            .await
            .ok()
            .flatten()
            .ok_or(CallFailure::NotSent)?;
        let call = connection
            .enqueue_raw(permit, request, deadline)
            .map_err(|_| CallFailure::NotSent)?;
        let id = call.id();
        let reply = timeout_at(deadline, call.reply())
            .await
            .ok()
            .flatten()
            .ok_or(CallFailure::Unknown)?;
        if Instant::now() >= deadline {
            return Err(CallFailure::Unknown);
        }
        match raw_response(&reply, id) {
            Some(Ok(result)) => Ok(result.to_owned()),
            Some(Err(error)) => Err(CallFailure::Refused(error)),
            None => Err(CallFailure::Unknown),
        }
    }

    /// The document, which must be there.
    async fn document(&self) -> Result<Document, Refusal> {
        self.read_document(false).await
    }

    /// The document, or [`FIRST_DOCUMENT`] when none was ever written. It is written with version
    /// 0, so one that somebody else writes first is a conflict. A deleted one stays missing.
    async fn document_or_first(&self) -> Result<Document, Refusal> {
        self.read_document(true).await
    }

    async fn read_document(&self, first: bool) -> Result<Document, Refusal> {
        let reply = self
            .call("doc.get", json!({ "name": DOCUMENT }))
            .await
            .map_err(|error| match error {
                CallFailure::NotSent => Refusal::Unavailable,
                _ => Refusal::LayoutUnreadable,
            })?;
        let doc: Document = raw_object(&reply).ok_or(Refusal::LayoutUnreadable)?;
        if doc.value.get() == "null" {
            if first && doc.version == 0 {
                let value = RawValue::from_string(FIRST_DOCUMENT.to_owned())
                    .map_err(|_| Refusal::LayoutMissing)?;
                return Ok(Document { value, version: 0 });
            }
            return Err(Refusal::LayoutMissing);
        }
        if doc.version == 0 || doc.value.get().len() > DOCUMENT_LIMIT {
            return Err(Refusal::LayoutUnreadable);
        }
        Ok(doc)
    }

    async fn set(&self, version: u64, value: &RawValue) -> Result<Cas, Refusal> {
        #[derive(Serialize)]
        struct Set<'a> {
            name: &'static str,
            version: u64,
            value: &'a RawValue,
        }
        #[derive(Deserialize)]
        struct Ack {
            version: u64,
        }

        let successor = version.checked_add(1).ok_or(Refusal::LayoutUnreadable)?;
        let reply = self
            .call(
                "doc.set",
                Set {
                    name: DOCUMENT,
                    version,
                    value,
                },
            )
            .await;
        match reply {
            Ok(reply) if raw_object::<Ack>(&reply).is_some_and(|ack| ack.version == successor) => {
                Ok(Cas::Acknowledged)
            }
            Err(CallFailure::Refused(error)) if is_error(&error, -32000, "conflict") => {
                Ok(Cas::Conflict)
            }
            Err(CallFailure::NotSent) => Err(Refusal::Unavailable),
            Err(CallFailure::Refused(error))
                if known_refusal(&error, &["machine_unknown", "unavailable", "needs_update"]) =>
            {
                Err(Refusal::Unavailable)
            }
            _ => Ok(Cas::Unknown),
        }
    }

    async fn terminals(&self) -> Result<Box<RawValue>, Refusal> {
        self.call("terminal.list", json!({ "all": true }))
            .await
            .map_err(|_| Refusal::Unavailable)
    }

    /// Writes the space's new name in the `where` of one terminal, unless that has gone to another
    /// space since: the document and the terminal are both read right before, and either may be
    /// the first to say so. The tab is the document's; a terminal it has no tab for keeps the one
    /// it says. Whether nothing is left to be done.
    async fn tell(&self, address: &str, id: &str, old: &str, name: &str) -> bool {
        let Ok(document) = self.document().await else {
            return false;
        };
        let Ok(layout) = document.layout() else {
            return false;
        };
        // Closed or named again since: whoever did that says so to its terminals.
        let named = layout.find(id).is_ok_and(|entry| entry.name == name);
        if !named || layout.owners.get(address).is_some_and(|owner| owner != id) {
            return true;
        }
        let gone = |failure: &CallFailure| matches!(failure, CallFailure::Refused(error) if is_error(error, -32000, "not_found"));
        let params = json!({ "terminal": address });
        let terminal = match self.call("terminal.get", params).await {
            Ok(reply) => match serde_json::from_str::<Labelled>(reply.get()) {
                Ok(terminal) if terminal.address == address => terminal,
                _ => return false,
            },
            Err(failure) => return gone(&failure),
        };
        if !terminal.is_in(id) {
            return true;
        }
        let said = terminal.labels.get(WHERE_LABEL).map_or("", String::as_str);
        // The old name may hold a separator of its own.
        let tab = layout
            .tabs
            .get(address)
            .map(String::as_str)
            .or_else(|| said.strip_prefix(old)?.strip_prefix(WHERE_SEPARATOR))
            .or_else(|| said.split_once(WHERE_SEPARATOR).map(|(_, tab)| tab))
            .unwrap_or("");
        // A tab no place can hold is left out: the space's name counts. An empty label, for a name
        // that shows as nothing, is taken away.
        let new = place(name, tab)
            .or_else(|| place(name, ""))
            .unwrap_or_default();
        if new == said {
            return true;
        }
        let params = json!({ "terminal": address, "labels": { WHERE_LABEL: new } });
        match self.call("terminal.label", params).await {
            Ok(_) => true,
            Err(failure) => gone(&failure),
        }
    }

    async fn terminal(&self, address: &str) -> Result<Option<TerminalFacts>, Refusal> {
        match self
            .call("terminal.get", json!({ "terminal": address }))
            .await
        {
            Ok(reply) => {
                let facts = TerminalFacts::read(&reply)?;
                if facts.address != address {
                    return Err(Refusal::AmbiguousOwnership);
                }
                Ok(Some(facts))
            }
            Err(CallFailure::Refused(error)) if is_error(&error, -32000, "not_found") => Ok(None),
            _ => Err(Refusal::Unavailable),
        }
    }

    /// `name` is the space's as the document has it, which the shell says in its `where`.
    async fn run_shell(&self, space: &ManagedSpace, name: &str) -> Result<TermId, ShellOutcome> {
        #[derive(Deserialize)]
        struct Started {
            address: String,
            reason: Option<String>,
        }
        let mut labels = BTreeMap::from([(HERDR_SPACE_LABEL, space.id.clone())]);
        labels.extend(place(name, "").map(|place| (WHERE_LABEL, place)));
        let reply = self
            .call(
                "terminal.run",
                json!({
                    "cwd": space.folder, "labels": labels, "no_parent": true,
                }),
            )
            .await;
        match reply {
            Ok(reply) => raw_object::<Started>(&reply)
                .filter(|started| {
                    local_id(&started.address) && started.reason.as_deref() != Some("spawn_pending")
                })
                .map(|started| term_id(&started.address))
                .ok_or(ShellOutcome::Unknown),
            Err(CallFailure::NotSent) => Err(ShellOutcome::NotStarted),
            Err(CallFailure::Refused(error))
                if known_refusal(
                    &error,
                    &[
                        "name_taken",
                        "spawn_failed",
                        "unavailable",
                        "invalid_template",
                        "not_found",
                        "machine_unknown",
                        "config",
                    ],
                ) =>
            {
                Err(ShellOutcome::NotStarted)
            }
            _ => Err(ShellOutcome::Unknown),
        }
    }

    async fn kill(&self, member: &Member) -> Result<End, Refusal> {
        let end = match self
            .call("terminal.kill", json!({ "terminal": member.address }))
            .await
        {
            Ok(reply) => match TerminalFacts::read(&reply) {
                Ok(facts)
                    if facts.address == member.address
                        && facts.created_ms == member.created_ms
                        && facts.state == State::Finished =>
                {
                    End::Resolved
                }
                _ => End::Unknown,
            },
            Err(CallFailure::Refused(error)) if is_error(&error, -32000, "not_found") => {
                End::Resolved
            }
            Err(CallFailure::Refused(error))
                if known_refusal(&error, &["machine_unknown", "unavailable"]) =>
            {
                End::Failed
            }
            Err(CallFailure::NotSent) => return Err(Refusal::Unavailable),
            _ => End::Unknown,
        };
        Ok(end)
    }
}

fn is_error(error: &RpcError, code: i64, kind: &str) -> bool {
    error.code == code && error.kind.as_deref() == Some(kind)
}

fn known_refusal(error: &RpcError, kinds: &[&str]) -> bool {
    is_error(error, -32602, "invalid_params")
        || error.code == -32601
        || kinds.iter().any(|kind| is_error(error, -32000, kind))
}

#[derive(Deserialize)]
struct Document {
    value: Box<RawValue>,
    version: u64,
}

/// A terminal as far as a rename looks at it.
#[derive(Deserialize)]
struct Labelled {
    address: String,
    #[serde(default)]
    labels: BTreeMap<String, String>,
}

impl Labelled {
    fn is_in(&self, space: &str) -> bool {
        let label = self.labels.get(HERDR_SPACE_LABEL);
        label.is_some_and(|label| label == space)
    }
}

struct Layout<'a> {
    raw: &'a RawValue,
    array: &'a RawValue,
    spaces: Vec<Entry<'a>>,
    owners: BTreeMap<String, String>,
    /// Each terminal's tab, as the herdr app calls it: its name, else its number in the space.
    tabs: BTreeMap<String, String>,
}

struct Entry<'a> {
    raw: &'a RawValue,
    /// As the document has it; `space.name` is it made plain.
    name: String,
    space: ManagedSpace,
}

impl Document {
    fn layout(&self) -> Result<Layout<'_>, Refusal> {
        #[derive(Deserialize)]
        struct DocumentSpaces<'a> {
            #[serde(borrow)]
            spaces: &'a RawValue,
        }
        #[derive(Deserialize)]
        struct Space<'a> {
            id: String,
            name: String,
            folder: String,
            #[serde(borrow)]
            tabs: Vec<&'a RawValue>,
        }
        #[derive(Deserialize)]
        struct Tab<'a> {
            id: String,
            #[serde(borrow, default)]
            name: Option<&'a RawValue>,
            #[serde(borrow)]
            root: &'a RawValue,
        }

        let invalid = Refusal::LayoutUnreadable;
        let array = raw_object::<DocumentSpaces>(&self.value)
            .ok_or(invalid)?
            .spaces;
        if !array.get().starts_with('[') {
            return Err(invalid);
        }
        let entries: Vec<&RawValue> = serde_json::from_str(array.get()).map_err(|_| invalid)?;
        let mut spaces = Vec::with_capacity(entries.len());
        let mut owners = BTreeMap::new();
        let mut names = BTreeMap::new();
        let mut seen_spaces = HashSet::new();
        let mut seen_tabs = HashSet::new();
        for raw in entries {
            let Space {
                id,
                name,
                folder,
                tabs,
            } = raw_object(raw).ok_or(invalid)?;
            if !local_id(&id) || !seen_spaces.insert(id.clone()) || folder.contains('\0') {
                return Err(invalid);
            }
            for (at, tab) in tabs.into_iter().enumerate() {
                let tab: Tab<'_> = raw_object(tab).ok_or(invalid)?;
                if !tab_id(&tab.id) || !seen_tabs.insert(tab.id.clone()) {
                    return Err(invalid);
                }
                let called = tab
                    .name
                    .and_then(|name| serde_json::from_str::<String>(name.get()).ok())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| (at + 1).to_string());
                let mut unsafe_ownership = false;
                visit_membership(tab.root, |terminal| {
                    if let Some(terminal) = terminal {
                        names.insert(terminal.to_owned(), called.clone());
                        unsafe_ownership |= !local_id(terminal)
                            || owners.insert(terminal.to_owned(), id.clone()).is_some();
                    }
                })
                .ok_or(invalid)?;
                if unsafe_ownership {
                    return Err(Refusal::AmbiguousOwnership);
                }
            }
            spaces.push(Entry {
                raw,
                space: ManagedSpace {
                    id,
                    name: plain_name(&name),
                    folder,
                },
                name,
            });
        }
        Ok(Layout {
            raw: &self.value,
            array,
            spaces,
            owners,
            tabs: names,
        })
    }
}

impl Layout<'_> {
    fn find(&self, id: &str) -> Result<&Entry<'_>, Refusal> {
        self.spaces
            .iter()
            .find(|entry| entry.space.id == id)
            .ok_or(Refusal::UnknownSpace)
    }

    fn close_proof(&self, entry: &Entry<'_>, reply: &RawValue) -> Result<Proof, Refusal> {
        let mut proof = self.proof(entry, reply)?;
        proof.dependents = Dependencies::read(reply)?.dependents(
            proof.members.iter().map(|member| member.address.as_str()),
            self,
        )?;
        Ok(proof)
    }

    fn member(&self, facts: &TerminalFacts) -> Result<Member, Refusal> {
        let owner = self.owners.get(&facts.address);
        if matches!((owner, &facts.labels.space), (Some(reference), Some(label)) if reference != label)
        {
            return Err(Refusal::AmbiguousOwnership);
        }
        Ok(facts.member(owner.cloned()))
    }

    fn proof(&self, entry: &Entry<'_>, reply: &RawValue) -> Result<Proof, Refusal> {
        #[derive(Deserialize)]
        struct List<'a> {
            #[serde(borrow)]
            terminals: Vec<&'a RawValue>,
        }
        #[derive(Deserialize)]
        struct Record<'a> {
            address: String,
            #[serde(borrow)]
            labels: &'a RawValue,
        }
        #[derive(Deserialize)]
        struct OwnershipLabel {
            #[serde(
                rename = "herdr.space",
                default,
                deserialize_with = "super::jsonrpc::present"
            )]
            space: Option<String>,
        }

        let invalid = Refusal::AmbiguousOwnership;
        let list: List<'_> = raw_object(reply).ok_or(invalid)?;
        let target = &entry.space.id;
        let mut seen = HashSet::new();
        let mut members = Vec::new();
        for raw in list.terminals {
            let Record { address, labels } = raw_object(raw).ok_or(invalid)?;
            if !address_valid(&address) {
                return Err(invalid);
            }
            if is_remote(&address) {
                TerminalFacts::read(raw)?;
                continue;
            }
            let owner = self.owners.get(&address);
            if !seen.insert(address) {
                return Err(invalid);
            }
            // A readable address and label are enough to exclude an unrelated record.
            // Never use missing or malformed ownership facts to decide an entry is empty.
            let OwnershipLabel { space: label } = raw_object(labels).ok_or(invalid)?;
            let label = label.as_ref();
            if owner != Some(target) && label != Some(target) {
                continue;
            }
            let facts = TerminalFacts::read(raw)?;
            if matches!((owner, label), (Some(reference), Some(label)) if reference != label) {
                return Err(invalid);
            }
            if facts.state == State::Finished {
                continue;
            }
            members.push(facts.member(owner.cloned()));
        }
        if self
            .owners
            .iter()
            .any(|(address, owner)| owner == target && !seen.contains(address))
        {
            return Err(invalid);
        }
        members.sort_unstable_by(|a, b| a.address.cmp(&b.address));
        Ok(Proof {
            space: entry.space.clone(),
            raw_space: entry.raw.get().to_owned(),
            members,
            dependents: Vec::new(),
        })
    }

    fn append(&self, entry: &str) -> Result<Box<RawValue>, Refusal> {
        self.replace_array(
            self.spaces
                .iter()
                .map(|entry| entry.raw.get())
                .chain([entry]),
        )
    }

    /// The entry's name as it is, and the document with the new one in its place.
    fn rename(&self, entry: &Entry<'_>, name: &str) -> Result<(String, Box<RawValue>), Refusal> {
        #[derive(Deserialize)]
        struct Named<'a> {
            #[serde(borrow)]
            name: &'a RawValue,
        }
        let invalid = Refusal::LayoutUnreadable;
        let token = raw_object::<Named>(entry.raw).ok_or(invalid)?.name.get();
        let old = serde_json::from_str(token).map_err(|_| invalid)?;
        let doc = self.raw.get();
        let at = token.as_ptr() as usize - doc.as_ptr() as usize;
        let new = serde_json::to_string(name).map_err(|_| invalid)?;
        let updated = [&doc[..at], &new, &doc[at + token.len()..]].concat();
        if updated.len() > DOCUMENT_LIMIT {
            return Err(Refusal::Limit);
        }
        Ok((old, RawValue::from_string(updated).map_err(|_| invalid)?))
    }

    fn remove(&self, id: &str) -> Result<Box<RawValue>, Refusal> {
        self.replace_array(
            self.spaces
                .iter()
                .filter(|entry| entry.space.id != id)
                .map(|entry| entry.raw.get()),
        )
    }

    fn replace_array<'a>(
        &self,
        entries: impl Iterator<Item = &'a str>,
    ) -> Result<Box<RawValue>, Refusal> {
        let doc = self.raw.get();
        let at = self.array.get().as_ptr() as usize - doc.as_ptr() as usize;
        let mut updated = String::with_capacity(doc.len());
        updated.push_str(&doc[..at]);
        updated.push('[');
        for (i, entry) in entries.enumerate() {
            if i != 0 {
                updated.push(',');
            }
            updated.push_str(entry);
        }
        updated.push(']');
        updated.push_str(&doc[at + self.array.get().len()..]);
        if updated.len() > DOCUMENT_LIMIT {
            return Err(Refusal::Limit);
        }
        RawValue::from_string(updated).map_err(|_| Refusal::LayoutUnreadable)
    }
}

fn local_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= ID_LIMIT
        && !id.contains(['/', ':'])
        && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Tab IDs are only compared for uniqueness, never used as addresses. herdr-app names the tabs
/// it adopts `adopt:tb:<terminal>`, so `local_id`'s ban on `:` doesn't apply to them.
fn tab_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= ID_LIMIT && !id.chars().any(char::is_control)
}

fn address_valid(address: &str) -> bool {
    match address.split_once('/') {
        None => local_id(address),
        Some((machine, address)) => local_id(machine) && local_id(address),
    }
}

struct Dependencies<'a> {
    live: BTreeMap<String, &'a RawValue>,
    children: BTreeMap<String, Vec<String>>,
}

impl<'a> Dependencies<'a> {
    fn read(reply: &'a RawValue) -> Result<Self, Refusal> {
        #[derive(Deserialize)]
        struct List<'a> {
            #[serde(borrow)]
            terminals: Vec<&'a RawValue>,
            machines: Vec<serde::de::IgnoredAny>,
        }
        #[derive(Deserialize)]
        struct Identity {
            address: String,
            state: State,
        }
        #[derive(Deserialize)]
        struct Link {
            #[serde(deserialize_with = "Deserialize::deserialize")]
            parent: Option<String>,
            die_with_parent: bool,
        }

        let refusal = Refusal::UnverifiedDependencies;
        let list: List<'_> = raw_object(reply).ok_or(refusal)?;
        // A core can queue orphaning for peers that terminal.list could not reach.
        // The set of machines a terminal has called is private in herdr-core.
        if !list.machines.is_empty() {
            return Err(refusal);
        }
        let mut live = BTreeMap::new();
        let mut children = BTreeMap::<String, Vec<String>>::new();
        let mut seen = HashSet::new();
        for raw in list.terminals {
            let Identity { address, state } = raw_object(raw).ok_or(refusal)?;
            if !local_id(&address) || !seen.insert(address.clone()) {
                return Err(refusal);
            }
            if state == State::Finished {
                continue;
            }
            let Link {
                parent,
                die_with_parent,
            } = raw_object(raw).ok_or(refusal)?;
            if parent
                .as_ref()
                .is_some_and(|parent| !address_valid(parent) || parent == &address)
            {
                return Err(refusal);
            }
            if die_with_parent {
                children
                    .entry(parent.ok_or(refusal)?)
                    .or_default()
                    .push(address.clone());
            }
            live.insert(address, raw);
        }
        Ok(Self { live, children })
    }

    fn member(&self, address: &str, layout: &Layout<'_>) -> Result<Member, Refusal> {
        let raw = self.live.get(address).ok_or(Refusal::DependenciesChanged)?;
        layout.member(&TerminalFacts::read(raw)?)
    }

    fn dependents(
        &self,
        roots: impl IntoIterator<Item = &'a str>,
        layout: &Layout<'_>,
    ) -> Result<Vec<Member>, Refusal> {
        let roots: BTreeSet<_> = roots.into_iter().collect();
        let mut pending: Vec<_> = roots.iter().copied().collect();
        let mut seen = roots;
        let mut dependents = BTreeMap::new();
        while let Some(parent) = pending.pop() {
            if let Some(children) = self.children.get(parent) {
                for child in children {
                    if seen.insert(child) {
                        pending.push(child);
                        dependents.insert(child, self.member(child, layout)?);
                    }
                }
            }
        }
        Ok(dependents.into_values().collect())
    }
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum State {
    Live,
    Finished,
}

#[derive(Deserialize)]
struct Labels {
    #[serde(
        rename = "herdr.space",
        default,
        deserialize_with = "super::jsonrpc::present"
    )]
    space: Option<String>,
    #[serde(default, deserialize_with = "super::jsonrpc::present")]
    name: Option<String>,
    #[serde(
        rename = "where",
        default,
        deserialize_with = "super::jsonrpc::present"
    )]
    location: Option<String>,
}

struct TerminalFacts {
    address: String,
    state: State,
    created_ms: u64,
    labels: Labels,
    argv: Vec<String>,
    attention: Option<TerminalAttention>,
}

impl TerminalFacts {
    fn read(raw: &RawValue) -> Result<Self, Refusal> {
        #[derive(Deserialize)]
        struct Record<'a> {
            address: String,
            state: State,
            created_ms: u64,
            #[serde(borrow)]
            labels: &'a RawValue,
            #[serde(default)]
            argv: Vec<String>,
            #[serde(borrow)]
            status: Option<&'a RawValue>,
        }
        #[derive(Deserialize)]
        struct Status {
            state: String,
        }
        let invalid = Refusal::AmbiguousOwnership;
        let Record {
            address,
            state,
            created_ms,
            labels,
            argv,
            status,
        } = raw_object(raw).ok_or(invalid)?;
        let labels: Labels = raw_object(labels).ok_or(invalid)?;
        let attention = match status
            .map(|raw| raw_object::<Status>(raw).ok_or(invalid))
            .transpose()?
            .as_ref()
            .map(|status| status.state.as_str())
        {
            Some("working") => Some(TerminalAttention::Working),
            Some("blocked") => Some(TerminalAttention::Blocked),
            _ => None,
        };
        let facts = Self {
            address,
            state,
            created_ms,
            labels,
            argv,
            attention,
        };
        if !address_valid(&facts.address) || (facts.state == State::Live && facts.created_ms == 0) {
            return Err(Refusal::AmbiguousOwnership);
        }
        Ok(facts)
    }

    fn member(&self, owner: Option<String>) -> Member {
        let id = term_id(&self.address);
        let name = [
            self.labels
                .name
                .as_deref()
                .filter(|name| name.len() <= NAME_LABEL_MAX_BYTES),
            self.labels
                .location
                .as_deref()
                .filter(|location| location.len() <= NAME_LABEL_MAX_BYTES)
                .and_then(|location| location.split_once(" / ").map(|(_, tab)| tab)),
            self.argv
                .first()
                .and_then(|program| std::path::Path::new(program).file_name())
                .and_then(|name| name.to_str()),
            Some(&id.0),
        ]
        .into_iter()
        .flatten()
        .map(plain_name)
        .find(|name| !name.is_empty())
        .unwrap_or_default();
        Member {
            address: self.address.clone(),
            created_ms: self.created_ms,
            label: self.labels.space.clone(),
            owner,
            preview: ClosePreviewTerminal {
                id,
                name,
                attention: self.attention,
            },
        }
    }
}

#[derive(PartialEq, Eq)]
struct Proof {
    space: ManagedSpace,
    raw_space: String,
    members: Vec<Member>,
    dependents: Vec<Member>,
}

struct EndPlan {
    root: Member,
    dependents: Vec<Member>,
}

#[derive(PartialEq, Eq)]
struct Member {
    address: String,
    label: Option<String>,
    owner: Option<String>,
    created_ms: u64,
    preview: ClosePreviewTerminal,
}

impl Member {
    fn matches(&self, current: &Self, removed: Option<&str>) -> bool {
        self.created_ms == current.created_ms
            && self.label == current.label
            && self
                .owner
                .as_deref()
                .filter(|owner| Some(*owner) != removed)
                == current.owner.as_deref()
    }

    fn dependent(&self, layout: &Layout<'_>) -> DependentTerminal {
        // Never the ID: it means nothing to the person who confirms the list.
        let space_name = match self.owner.as_ref().or(self.label.as_ref()) {
            Some(id) => match layout.find(id).map(|entry| &entry.space) {
                Ok(space) if !space.name.is_empty() => space.name.clone(),
                Ok(space) if !space.folder.is_empty() => folder_name(&space.folder),
                Ok(_) => "Unnamed space".into(),
                Err(_) => "Unlisted space".into(),
            },
            None => "No named space".into(),
        };
        DependentTerminal {
            terminal: self.preview.clone(),
            space_name,
        }
    }

    fn remaining(&self, outcome: EndOutcome) -> CloseRemainingTerminal {
        CloseRemainingTerminal {
            id: self.preview.id.clone(),
            created_ms: self.created_ms,
            name: self.preview.name.clone(),
            outcome,
        }
    }
}

impl Proof {
    fn close_receipt_fits(&self) -> Result<(), Refusal> {
        fits(Reply::CloseIncomplete {
            space: self.space.clone(),
            ended_count: u32::MAX,
            remaining: self
                .members
                .iter()
                .chain(&self.dependents)
                .map(|member| member.remaining(EndOutcome::NotAttempted))
                .collect(),
            message: DEPENDENCY_STOP.into(),
        })
    }
}

fn take_proof(
    proof: Option<SpaceManagementProof>,
    space: &str,
    stale: Refusal,
) -> Result<Proof, Refusal> {
    let proof = proof
        .and_then(|proof| proof.downcast::<Proof>().ok())
        .ok_or(stale)?;
    if proof.space.id != space {
        return Err(stale);
    }
    Ok(*proof)
}
