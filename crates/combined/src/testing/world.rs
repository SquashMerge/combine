#![cfg(feature = "test-support")]
//! The fake's whole state and the rules that change it. The adapter layer in `fake_backend`
//! and `fake_attachment` and the handle in `control` take the lock, call one method here and
//! release it, never holding it across an `.await`.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Waker;

use tokio::sync::watch;

use combine_protocol::{
    BackendGeneration, CloseReason, Display, Fidelity, OwnershipGeneration, TermId,
};

use super::{
    FakeAttachmentRef, FakeCall, FakeConfig, FakeHold, FakePrompt, FakePromptEnd, FakePut,
    FakePutAnswer, FakeSendAnswer, Mutation, ResyncMode, FAKE_PAINT_END, FAKE_PAINT_START,
    LATE_DATA, LATE_RESIZED,
};
use crate::model::{
    AgentStatus, Foreground, SpawnSpec, TermEvent, TermGroup, TermInfo, TermState, NAME_LABEL,
};
use crate::ports::{
    AttachEvent, AttachOptions, BackendError, BackendResult, Capabilities, CursorRow, Half,
};

pub(crate) const ID_PREFIX: &str = "fake";

/// A `DropByte` mutation only touches output at least this long.
const DROP_BYTE_THRESHOLD: usize = 1_024;

pub(crate) type Shared = Arc<Mutex<World>>;

pub(crate) fn lock(world: &Shared) -> MutexGuard<'_, World> {
    world.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn term_id(address: &str) -> TermId {
    TermId(format!("{ID_PREFIX}:{address}"))
}

/// The address of a fake ID, or `None` when the prefix or the address is wrong.
pub(crate) fn address_of(id: &TermId) -> Option<&str> {
    id.0.strip_prefix(ID_PREFIX)
        .and_then(|rest| rest.strip_prefix(':'))
        .filter(|address| !address.is_empty())
}

/// An address naming another machine's terminal, like `work/t1`.
pub(crate) fn is_remote(address: &str) -> bool {
    address.contains('/')
}

struct Terminal {
    address: String,
    cwd: String,
    argv: Vec<String>,
    labels: BTreeMap<String, String>,
    cols: u16,
    rows: u16,
    title: Option<String>,
    agent: Option<AgentStatus>,
    foreground_cwd: Option<String>,
    group: Option<TermGroup>,
    running: bool,
    fidelity: Fidelity,
    output_bytes: u64,
    delayed: bool,
    failing_opens: u32,
    active: Option<u64>,
    /// The highest ownership generation any command for this terminal has carried.
    highest_generation: u64,
    typed: Vec<u8>,
    automatic: Vec<Vec<u8>>,
}

impl Terminal {
    fn info(&self) -> TermInfo {
        TermInfo {
            id: term_id(&self.address),
            cwd: self.cwd.clone(),
            argv: self.argv.clone(),
            state: if self.running {
                TermState::Running
            } else {
                TermState::Exited { exit_code: None }
            },
            labels: self.labels.clone(),
            cols: self.cols,
            rows: self.rows,
            title: self.title.clone(),
            agent: self.agent.clone(),
            foreground_cwd: self.foreground_cwd.clone().filter(|_| self.running),
            group: self.group.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ready,
    Reopening,
    /// The program ended. Output waiting for credit still drains, then `Closed(Exited)` and
    /// the end of the stream follow. It takes no requests but display credit.
    Draining,
    Closed,
}

/// A request held for the reopen, with the ownership generation it was issued under.
struct Queued {
    request: Request,
    generation: u64,
}

enum Request {
    Write(Vec<u8>),
    Resize(u16, u16),
    Focus,
    SetDisplay(Display),
}

struct Piped {
    generation: u64,
    event: AttachEvent,
    paint: bool,
}

struct Att {
    address: String,
    observe: bool,
    state: State,
    generation: u64,
    credit: u64,
    requested: ((u16, u16), Display),
    display_open: bool,
    input_open: bool,
    fidelity: Fidelity,
    pipe: VecDeque<Piped>,
    outbox: VecDeque<(BackendGeneration, AttachEvent)>,
    waker: Option<Waker>,
    queue: VecDeque<Queued>,
    queued_input: usize,
    attempts: u32,
    mutated: bool,
}

impl Att {
    fn push_out(&mut self, generation: u64, event: AttachEvent) {
        self.outbox
            .push_back((BackendGeneration(generation), event));
        self.wake();
    }

    fn wake(&mut self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    fn pipe(&mut self, generation: u64, event: AttachEvent, paint: bool) {
        self.pipe.push_back(Piped {
            generation,
            event,
            paint,
        });
    }

    fn pipe_data_bytes(&self) -> usize {
        self.pipe
            .iter()
            .map(|item| match &item.event {
                AttachEvent::Data(bytes) => bytes.len(),
                _ => 0,
            })
            .sum()
    }

    fn halves_open(&self) -> usize {
        usize::from(self.display_open) + usize::from(self.input_open)
    }

    fn close_halves(&mut self) {
        self.display_open = false;
        self.input_open = false;
    }
}

struct Subscriber {
    queue: VecDeque<TermEvent>,
    waker: Option<Waker>,
}

pub(crate) struct World {
    config: FakeConfig,
    version: String,
    next_address: u64,
    next_attachment: u64,
    crashed: bool,
    terminals: Vec<Terminal>,
    attachments: BTreeMap<u64, Att>,
    subscribers: Vec<Subscriber>,
    calls: Vec<FakeCall>,
    spawned: Vec<SpawnSpec>,
    next_spawn_error: Option<BackendError>,
    next_kill_error: Option<BackendError>,
    next_remove_error: Option<BackendError>,
    filtered_events: usize,
    prompts: Vec<FakePrompt>,
    send_answers: VecDeque<FakeSendAnswer>,
    send_hold: Option<watch::Receiver<bool>>,
    foregrounds: BTreeMap<String, BackendResult<Option<Foreground>>>,
    foreground_hold: Option<watch::Receiver<bool>>,
    cursor_rows: BTreeMap<String, BackendResult<Option<CursorRow>>>,
    look_hold: Option<watch::Receiver<bool>>,
    looks: usize,
    puts: Vec<FakePut>,
    put_answers: VecDeque<FakePutAnswer>,
    put_hold: Option<watch::Receiver<bool>>,
    put_release: Option<FakeHold>,
}

fn paint_bytes(cols: u16, rows: u16, fidelity: Fidelity, output_bytes: u64) -> Vec<u8> {
    let fidelity = match fidelity {
        Fidelity::Exact => "exact",
        Fidelity::Inexact => "inexact",
    };
    let mut paint = FAKE_PAINT_START.to_vec();
    paint.extend_from_slice(
        format!("screen {cols}x{rows} {fidelity} after {output_bytes} bytes").as_bytes(),
    );
    paint.extend_from_slice(FAKE_PAINT_END);
    paint
}

impl World {
    pub(crate) fn new(config: FakeConfig) -> Self {
        World {
            config,
            version: "0.0.1".to_owned(),
            next_address: 1,
            next_attachment: 1,
            crashed: false,
            terminals: Vec::new(),
            attachments: BTreeMap::new(),
            subscribers: Vec::new(),
            calls: Vec::new(),
            spawned: Vec::new(),
            next_spawn_error: None,
            next_kill_error: None,
            next_remove_error: None,
            filtered_events: 0,
            prompts: Vec::new(),
            send_answers: VecDeque::new(),
            send_hold: None,
            foregrounds: BTreeMap::new(),
            foreground_hold: None,
            cursor_rows: BTreeMap::new(),
            look_hold: None,
            looks: 0,
            puts: Vec::new(),
            put_answers: VecDeque::new(),
            put_hold: None,
            put_release: None,
        }
    }

    pub(crate) fn capabilities(&self) -> Capabilities {
        Capabilities {
            resync_signal: self.config.resync == ResyncMode::Signal,
            ..self.config.capabilities
        }
    }

    // ---- lookups ----

    fn index(&self, address: &str) -> Option<usize> {
        self.terminals
            .iter()
            .position(|terminal| terminal.address == address)
    }

    fn index_of(&self, term: &TermId) -> usize {
        address_of(term)
            .and_then(|address| self.index(address))
            .unwrap_or_else(|| panic!("the fake has no terminal {}", term.0))
    }

    fn attachment_ids(&self, address: &str) -> Vec<u64> {
        self.attachments
            .iter()
            .filter(|(_, att)| att.address == address)
            .map(|(id, _)| *id)
            .collect()
    }

    /// The index of a running terminal on this machine.
    pub(crate) fn live_local(&self, address: &str) -> Option<usize> {
        self.index(address)
            .filter(|&index| self.terminals[index].running && !is_remote(address))
    }

    // ---- events and subscribers ----

    fn raise(&mut self, address: &str, event: TermEvent) {
        for subscriber in &mut self.subscribers {
            if is_remote(address) {
                self.filtered_events += 1;
                continue;
            }
            subscriber.queue.push_back(event.clone());
            if let Some(waker) = subscriber.waker.take() {
                waker.wake();
            }
        }
    }

    pub(crate) fn subscribe(&mut self) -> usize {
        self.subscribers.push(Subscriber {
            queue: VecDeque::new(),
            waker: None,
        });
        self.subscribers.len() - 1
    }

    pub(crate) fn poll_subscriber(
        &mut self,
        subscriber: usize,
        waker: &Waker,
    ) -> Option<TermEvent> {
        let subscriber = &mut self.subscribers[subscriber];
        let event = subscriber.queue.pop_front();
        if event.is_none() {
            subscriber.waker = Some(waker.clone());
        }
        event
    }

    // ---- terminals ----

    pub(crate) fn list(&self) -> Vec<TermInfo> {
        self.terminals
            .iter()
            .filter(|terminal| terminal.running && !is_remote(&terminal.address))
            .map(Terminal::info)
            .collect()
    }

    pub(crate) fn spawn(&mut self, spec: SpawnSpec) -> BackendResult<TermId> {
        self.spawned.push(spec.clone());
        if let Some(error) = self.next_spawn_error.take() {
            return Err(error);
        }
        if spec.cols == 0 || spec.rows == 0 {
            return Err(BackendError::InvalidRequest(
                "a terminal needs at least one column and one row".to_string(),
            ));
        }
        let address = format!("t{}", self.next_address);
        self.next_address += 1;
        // As a manager's adapter does: a usable group key puts the new terminal in that group,
        // with the space's name the others give it.
        let group = spec
            .group
            .filter(|group| TermGroup::usable_key(&group.key))
            .map(|group| TermGroup {
                tab_name: None,
                ..group
            });
        let terminal = Terminal {
            address: address.clone(),
            cwd: spec.cwd,
            argv: spec.argv,
            labels: spec.labels,
            cols: spec.cols,
            rows: spec.rows,
            title: None,
            agent: None,
            foreground_cwd: None,
            group,
            running: true,
            fidelity: if self.crashed {
                Fidelity::Inexact
            } else {
                Fidelity::Exact
            },
            output_bytes: 0,
            delayed: false,
            failing_opens: 0,
            active: None,
            highest_generation: 0,
            typed: Vec::new(),
            automatic: Vec::new(),
        };
        let info = terminal.info();
        self.terminals.push(terminal);
        let id = term_id(&address);
        self.calls.push(FakeCall::Spawn { term: id.clone() });
        self.raise(&address, TermEvent::Created(info));
        Ok(id)
    }

    pub(crate) fn remote_twin(&mut self, local: &TermId) -> TermId {
        let local = &self.terminals[self.index_of(local)];
        let address = format!("work/{}", local.address);
        let id = term_id(&address);
        if self.index(&address).is_some() {
            return id;
        }
        let twin = Terminal {
            address: address.clone(),
            cwd: local.cwd.clone(),
            argv: local.argv.clone(),
            labels: local.labels.clone(),
            cols: local.cols,
            rows: local.rows,
            title: None,
            agent: None,
            foreground_cwd: None,
            group: None,
            running: true,
            fidelity: local.fidelity,
            output_bytes: 0,
            delayed: false,
            failing_opens: 0,
            active: None,
            highest_generation: 0,
            typed: Vec::new(),
            automatic: Vec::new(),
        };
        let info = twin.info();
        self.terminals.push(twin);
        self.raise(&address, TermEvent::Created(info));
        id
    }

    pub(crate) fn kill(&mut self, address: &str) {
        self.calls.push(FakeCall::Kill {
            term: term_id(address),
        });
        if let Some(index) = self.index(address) {
            self.finish(index, None);
        }
    }

    /// Takes an exited terminal off the list and raises `Lost`. A running one is refused and
    /// left as it is; an address the fake doesn't hold is already gone.
    pub(crate) fn remove(&mut self, address: &str) -> BackendResult<()> {
        self.calls.push(FakeCall::Remove {
            term: term_id(address),
        });
        let Some(index) = self.index(address) else {
            return Ok(());
        };
        if self.terminals[index].running {
            return Err(BackendError::StillRunning(term_id(address)));
        }
        self.terminals.remove(index);
        self.raise(
            address,
            TermEvent::Lost {
                id: term_id(address),
            },
        );
        Ok(())
    }

    /// As herdr-core: an empty label is no label. A `Changed` follows.
    pub(crate) fn rename(&mut self, address: &str, name: Option<&str>) -> BackendResult<()> {
        self.calls.push(FakeCall::Rename {
            term: term_id(address),
            name: name.map(str::to_owned),
        });
        let index = self
            .index(address)
            .ok_or_else(|| BackendError::UnknownTerminal(term_id(address)))?;
        let labels = &mut self.terminals[index].labels;
        match name {
            Some(name) => labels.insert(NAME_LABEL.to_owned(), name.to_owned()),
            None => labels.remove(NAME_LABEL),
        };
        let info = self.terminals[index].info();
        self.raise(address, TermEvent::Changed(info));
        Ok(())
    }

    pub(crate) fn exit(&mut self, term: &TermId, exit_code: Option<i32>) {
        let index = self.index_of(term);
        self.finish(index, exit_code);
    }

    /// The program ended: every attachment closes, in order behind its pending output.
    fn finish(&mut self, index: usize, exit_code: Option<i32>) {
        if !self.terminals[index].running {
            return;
        }
        let address = self.terminals[index].address.clone();
        self.terminals[index].running = false;
        self.terminals[index].active = None;
        self.terminals[index].agent = None;
        for id in self.attachment_ids(&address) {
            let att = self.attachments.get_mut(&id).expect("attachment");
            if matches!(att.state, State::Closed | State::Draining) {
                continue;
            }
            att.close_halves();
            att.state = State::Draining;
            att.queue.clear();
            att.queued_input = 0;
            let generation = att.generation;
            att.pipe(generation, AttachEvent::Closed(CloseReason::Exited), false);
            self.deliver(id);
        }
        self.raise(
            &address,
            TermEvent::Exited {
                id: term_id(&address),
                exit_code,
            },
        );
    }

    pub(crate) fn set_cwd(&mut self, term: &TermId, cwd: &str) {
        let index = self.index_of(term);
        self.terminals[index].cwd = cwd.to_string();
        let info = self.terminals[index].info();
        let address = self.terminals[index].address.clone();
        self.raise(&address, TermEvent::Changed(info));
    }

    /// Sets the program's agent status. Does nothing unless the fake reports agent status
    /// (`capabilities.agent_state`) and the terminal runs.
    pub(crate) fn set_agent(&mut self, term: &TermId, agent: Option<AgentStatus>) {
        if !self.config.capabilities.agent_state {
            return;
        }
        let index = self.index_of(term);
        if !self.terminals[index].running {
            return;
        }
        self.terminals[index].agent = agent;
        self.raise_changed(index);
    }

    /// Sets the turn of the current agent status, like [`World::set_agent`]; does nothing
    /// without one.
    pub(crate) fn set_turn(&mut self, term: &TermId, turn: u64) {
        if !self.config.capabilities.agent_state {
            return;
        }
        let index = self.index_of(term);
        let terminal = &mut self.terminals[index];
        let Some(agent) = terminal.agent.as_mut().filter(|_| terminal.running) else {
            return;
        };
        agent.turn = turn;
        self.raise_changed(index);
    }

    /// Sets the folder the terminal's foreground program works in, as herdr-core's
    /// `foreground` event reports it.
    pub(crate) fn set_foreground_cwd(&mut self, term: &TermId, cwd: Option<&str>) {
        let index = self.index_of(term);
        self.terminals[index].foreground_cwd = cwd.map(str::to_string);
        self.raise_changed(index);
    }

    /// Puts the terminal in a terminal manager's group, or in none.
    pub(crate) fn set_group(&mut self, term: &TermId, group: Option<TermGroup>) {
        let index = self.index_of(term);
        self.terminals[index].group = group;
        self.raise_changed(index);
    }

    pub(crate) fn set_title(&mut self, term: &TermId, title: Option<String>) {
        let index = self.index_of(term);
        self.terminals[index].title = title;
        self.raise_changed(index);
    }

    fn raise_changed(&mut self, index: usize) {
        let info = self.terminals[index].info();
        let address = self.terminals[index].address.clone();
        self.raise(&address, TermEvent::Changed(info));
    }

    pub(crate) fn set_fidelity(&mut self, term: &TermId, fidelity: Fidelity) {
        let index = self.index_of(term);
        self.terminals[index].fidelity = if self.crashed {
            Fidelity::Inexact
        } else {
            fidelity
        };
    }

    // ---- the pipe ----

    fn paint_for(&self, index: usize) -> Vec<u8> {
        let terminal = &self.terminals[index];
        paint_bytes(
            terminal.cols,
            terminal.rows,
            terminal.fidelity,
            terminal.output_bytes,
        )
    }

    /// Moves what the pipe may release to the outbox: nothing while the terminal's output is
    /// delayed, `Data` only within credit, anything else once it reaches the head.
    fn deliver(&mut self, id: u64) {
        let byte_credit = self.config.capabilities.byte_credit;
        let drop_byte = self.config.mutation == Some(Mutation::DropByte);
        let Some(att) = self.attachments.get_mut(&id) else {
            return;
        };
        let delayed = self
            .terminals
            .iter()
            .find(|terminal| terminal.address == att.address)
            .is_some_and(|terminal| terminal.delayed);
        if delayed {
            return;
        }
        while let Some(mut item) = att.pipe.pop_front() {
            let generation = item.generation;
            if let AttachEvent::Data(bytes) = &mut item.event {
                if drop_byte && !att.mutated && !item.paint && bytes.len() >= DROP_BYTE_THRESHOLD {
                    bytes.remove(bytes.len() / 2);
                    att.mutated = true;
                }
                if byte_credit {
                    if att.credit == 0 {
                        att.pipe.push_front(item);
                        break;
                    }
                    let take =
                        usize::try_from(att.credit).map_or(bytes.len(), |c| c.min(bytes.len()));
                    att.credit -= take as u64;
                    if take < bytes.len() {
                        let rest = bytes.split_off(take);
                        let head = std::mem::replace(bytes, rest);
                        att.pipe.push_front(item);
                        att.push_out(generation, AttachEvent::Data(head));
                        continue;
                    }
                }
            }
            att.push_out(generation, item.event);
        }
        if att.state == State::Draining && att.pipe.is_empty() {
            att.state = State::Closed;
        }
    }

    /// Drops the pipe's `Data`, keeping its other items, and says so: `Resynced` in signal
    /// mode, then a paint.
    fn resync(&mut self, id: u64) {
        let signal = self.config.resync == ResyncMode::Signal;
        let index = self
            .index(&self.attachments[&id].address)
            .expect("terminal");
        let paint = self.paint_for(index);
        let att = self.attachments.get_mut(&id).expect("attachment");
        let generation = att.generation;
        att.pipe
            .retain(|item| !matches!(item.event, AttachEvent::Data(_)));
        if signal {
            att.pipe(generation, AttachEvent::Resynced, false);
        }
        att.pipe(generation, AttachEvent::Data(paint), true);
    }

    pub(crate) fn force_resync(&mut self, att: FakeAttachmentRef) {
        if self
            .attachments
            .get(&att.0)
            .is_some_and(|a| a.state == State::Ready)
        {
            self.resync(att.0);
            self.deliver(att.0);
        }
    }

    pub(crate) fn emit(&mut self, term: &TermId, bytes: &[u8]) {
        let index = self.index_of(term);
        self.emit_at(index, bytes);
    }

    fn emit_at(&mut self, index: usize, bytes: &[u8]) {
        if bytes.is_empty() || !self.terminals[index].running {
            return;
        }
        self.terminals[index].output_bytes += bytes.len() as u64;
        let address = self.terminals[index].address.clone();
        let chunk_size = self.config.chunk_size.max(1);
        let limit = self.config.backend_queue_limit;
        for id in self.attachment_ids(&address) {
            let att = self.attachments.get_mut(&id).expect("attachment");
            if att.state != State::Ready {
                continue;
            }
            let generation = att.generation;
            for chunk in bytes.chunks(chunk_size) {
                att.pipe(generation, AttachEvent::Data(chunk.to_vec()), false);
            }
            if att.pipe_data_bytes() > limit {
                self.resync(id);
            }
            self.deliver(id);
        }
    }

    // ---- the PTY ----

    fn pipe_resized(&mut self, id: u64, cols: u16, rows: u16) {
        let mutation = self.config.mutation;
        let att = self.attachments.get_mut(&id).expect("attachment");
        let generation = att.generation;
        let event = AttachEvent::Resized { cols, rows };
        match mutation {
            Some(Mutation::DropResized) if !att.mutated => {
                att.mutated = true;
                return;
            }
            Some(Mutation::MoveResized) if !att.mutated => {
                let is_data = |event: &AttachEvent| matches!(event, AttachEvent::Data(_));
                if let Some(at) = att.pipe.iter().rposition(|item| is_data(&item.event)) {
                    att.mutated = true;
                    att.pipe.insert(
                        at,
                        Piped {
                            generation,
                            event,
                            paint: false,
                        },
                    );
                    return;
                }
                if let Some(at) = att.outbox.iter().rposition(|(_, event)| is_data(event)) {
                    att.mutated = true;
                    att.outbox
                        .insert(at, (BackendGeneration(generation), event));
                    att.wake();
                    return;
                }
            }
            _ => {}
        }
        att.pipe(generation, event, false);
    }

    /// Sets the PTY size. A change reaches every attachment with a ready display half.
    fn set_pty(&mut self, index: usize, cols: u16, rows: u16) {
        let terminal = &mut self.terminals[index];
        if (terminal.cols, terminal.rows) == (cols, rows) {
            return;
        }
        terminal.cols = cols;
        terminal.rows = rows;
        let address = terminal.address.clone();
        let ordered = self.config.ordered_resizes;
        let paint_after = self.config.paint_after_resize;
        for id in self.attachment_ids(&address) {
            if !self.attachments[&id].display_open {
                continue;
            }
            if ordered {
                self.pipe_resized(id, cols, rows);
            }
            if paint_after {
                let paint = self.paint_for(index);
                let att = self.attachments.get_mut(&id).expect("attachment");
                let generation = att.generation;
                att.pipe(generation, AttachEvent::Data(paint), true);
            }
            self.deliver(id);
        }
    }

    /// An attachment stops being the active viewer; with none left active the PTY goes back
    /// to its headless size.
    fn leave_active(&mut self, id: u64, restore_size: bool) {
        let address = self.attachments[&id].address.clone();
        let Some(index) = self.index(&address) else {
            return;
        };
        if self.terminals[index].active != Some(id) {
            return;
        }
        self.terminals[index].active = None;
        if restore_size {
            let (cols, rows) = self.config.headless_size;
            self.set_pty(index, cols, rows);
        }
    }

    fn become_active(&mut self, id: u64) {
        let att = &self.attachments[&id];
        let ((cols, rows), _) = att.requested;
        let index = self.index(&att.address).expect("terminal");
        self.terminals[index].active = Some(id);
        self.set_pty(index, cols, rows);
    }

    // ---- attachments ----

    fn started(&self, index: usize) -> AttachEvent {
        let terminal = &self.terminals[index];
        AttachEvent::Started {
            cols: terminal.cols,
            rows: terminal.rows,
            fidelity: terminal.fidelity,
            ordered_resizes: self.config.ordered_resizes,
        }
    }

    pub(crate) fn attach(
        &mut self,
        address: &str,
        options: AttachOptions,
    ) -> BackendResult<FakeAttachmentRef> {
        let index = self.index(address).expect("a live terminal");
        let reference = FakeAttachmentRef(self.next_attachment);
        self.next_attachment += 1;
        self.calls.push(FakeCall::Attach {
            att: reference,
            term: term_id(address),
            options: options.clone(),
        });
        if self.terminals[index].failing_opens > 0 {
            self.terminals[index].failing_opens -= 1;
            return Err(BackendError::Failed(
                "the input half failed to open".to_string(),
            ));
        }
        let terminal = &self.terminals[index];
        let paint = self.paint_for(index);
        let started = self.started(index);
        let mut att = Att {
            address: address.to_string(),
            observe: options.observe,
            state: State::Ready,
            generation: 1,
            credit: u64::from(self.config.capabilities.initial_credit),
            requested: ((options.cols, options.rows), options.display),
            display_open: true,
            input_open: !options.observe,
            fidelity: terminal.fidelity,
            pipe: VecDeque::new(),
            outbox: VecDeque::new(),
            waker: None,
            queue: VecDeque::new(),
            queued_input: 0,
            attempts: 0,
            mutated: false,
        };
        att.pipe(1, started, false);
        att.pipe(1, AttachEvent::Data(paint), true);
        self.attachments.insert(reference.0, att);
        self.deliver(reference.0);
        Ok(reference)
    }

    pub(crate) fn ordered_resizes(&self) -> bool {
        self.config.ordered_resizes
    }

    pub(crate) fn fidelity(&self, id: u64) -> Fidelity {
        self.attachments[&id].fidelity
    }

    pub(crate) fn pop_event(
        &mut self,
        id: u64,
        waker: &Waker,
    ) -> Option<Option<(BackendGeneration, AttachEvent)>> {
        let att = self.attachments.get_mut(&id)?;
        if let Some(item) = att.outbox.pop_front() {
            return Some(Some(item));
        }
        if matches!(att.state, State::Closed | State::Draining) && att.pipe.is_empty() {
            return Some(None);
        }
        att.waker = Some(waker.clone());
        None
    }

    /// What a call does to an attachment: nothing at all, wait for the reopen, or apply now.
    fn gate(&self, id: u64) -> BackendResult<Gate> {
        let att = &self.attachments[&id];
        match att.state {
            State::Closed | State::Draining => Err(BackendError::Closed),
            _ if att.observe => Ok(Gate::Skip),
            State::Reopening => Ok(Gate::Queue),
            State::Ready => Ok(Gate::Apply),
        }
    }

    fn queue_request(&mut self, id: u64, generation: u64, request: Request) -> BackendResult<()> {
        let limit = self.config.reopen_queue_limit;
        let input_limit = self.config.reopen_input_limit;
        let att = self.attachments.get_mut(&id).expect("attachment");
        let input = match &request {
            Request::Write(bytes) => bytes.len(),
            _ => 0,
        };
        if att.queue.len() >= limit || att.queued_input + input > input_limit {
            return Err(BackendError::Failed("reopen queue full".to_string()));
        }
        att.queued_input += input;
        att.queue.push_back(Queued {
            request,
            generation,
        });
        Ok(())
    }

    fn apply(&mut self, id: u64, request: Request) {
        match request {
            Request::Write(bytes) => {
                self.become_active(id);
                let index = self
                    .index(&self.attachments[&id].address)
                    .expect("terminal");
                self.terminals[index].typed.extend_from_slice(&bytes);
                self.emit_at(index, &bytes);
            }
            Request::Focus => self.become_active(id),
            Request::Resize(cols, rows) => {
                let att = self.attachments.get_mut(&id).expect("attachment");
                att.requested.0 = (cols, rows);
                let address = att.address.clone();
                let index = self.index(&address).expect("terminal");
                if self.terminals[index].active == Some(id) {
                    self.set_pty(index, cols, rows);
                }
            }
            Request::SetDisplay(display) => {
                let queries = self.config.capabilities.display_queries;
                let att = self.attachments.get_mut(&id).expect("attachment");
                att.requested.1 = display.clone();
                if queries {
                    let generation = att.generation;
                    att.pipe(generation, AttachEvent::Facts(display), false);
                    self.deliver(id);
                }
            }
        }
    }

    /// Applies a request, unless a command under a newer ownership generation has reached the
    /// terminal since it was issued. A superseded request keeps the attachment's latest
    /// requested size and display but changes nothing the new owner holds: it neither
    /// activates the attachment nor touches the PTY. Typed bytes were accepted while the
    /// attachment owned the terminal, so they are still written, once.
    fn apply_current_or_superseded(&mut self, id: u64, generation: u64, request: Request) {
        let index = self
            .index(&self.attachments[&id].address)
            .expect("terminal");
        if generation >= self.terminals[index].highest_generation {
            self.apply(id, request);
            return;
        }
        match request {
            Request::Write(bytes) => {
                self.terminals[index].typed.extend_from_slice(&bytes);
                self.emit_at(index, &bytes);
            }
            Request::Focus => {}
            Request::Resize(cols, rows) => {
                if let Some(att) = self.attachments.get_mut(&id) {
                    att.requested.0 = (cols, rows);
                }
            }
            Request::SetDisplay(display) => {
                if let Some(att) = self.attachments.get_mut(&id) {
                    att.requested.1 = display;
                }
            }
        }
    }

    fn request(&mut self, id: u64, generation: u64, request: Request) -> BackendResult<()> {
        let gate = self.gate(id)?;
        if gate != Gate::Skip {
            let index = self
                .index(&self.attachments[&id].address)
                .expect("terminal");
            let highest = &mut self.terminals[index].highest_generation;
            *highest = (*highest).max(generation);
        }
        match gate {
            Gate::Skip => Ok(()),
            Gate::Queue => self.queue_request(id, generation, request),
            Gate::Apply => {
                self.apply_current_or_superseded(id, generation, request);
                Ok(())
            }
        }
    }

    pub(crate) fn write(
        &mut self,
        att: u64,
        ownership: OwnershipGeneration,
        bytes: &[u8],
    ) -> BackendResult<()> {
        self.calls.push(FakeCall::Write {
            att: FakeAttachmentRef(att),
            bytes: bytes.to_vec(),
        });
        self.request(att, ownership.0, Request::Write(bytes.to_vec()))
    }

    pub(crate) fn write_automatic(
        &mut self,
        att: u64,
        generation: BackendGeneration,
        bytes: &[u8],
    ) -> BackendResult<()> {
        self.calls.push(FakeCall::WriteAutomatic {
            att: FakeAttachmentRef(att),
            bytes: bytes.to_vec(),
        });
        let current = self.attachments[&att].generation == generation.0;
        if self.gate(att)? == Gate::Apply && current && self.config.capabilities.automatic_replies {
            let index = self
                .index(&self.attachments[&att].address)
                .expect("terminal");
            self.terminals[index].automatic.push(bytes.to_vec());
        }
        Ok(())
    }

    pub(crate) fn resize(
        &mut self,
        att: u64,
        ownership: OwnershipGeneration,
        cols: u16,
        rows: u16,
    ) -> BackendResult<()> {
        self.calls.push(FakeCall::Resize {
            att: FakeAttachmentRef(att),
            cols,
            rows,
        });
        self.request(att, ownership.0, Request::Resize(cols, rows))
    }

    pub(crate) fn focus(&mut self, att: u64, ownership: OwnershipGeneration) -> BackendResult<()> {
        self.calls.push(FakeCall::Focus {
            att: FakeAttachmentRef(att),
        });
        self.request(att, ownership.0, Request::Focus)
    }

    pub(crate) fn set_display(
        &mut self,
        att: u64,
        ownership: OwnershipGeneration,
        display: Display,
    ) -> BackendResult<()> {
        self.calls.push(FakeCall::SetDisplay {
            att: FakeAttachmentRef(att),
            display: display.clone(),
        });
        self.request(att, ownership.0, Request::SetDisplay(display))
    }

    pub(crate) fn credit(&mut self, att: u64, bytes: u32) -> BackendResult<()> {
        self.calls.push(FakeCall::Credit {
            att: FakeAttachmentRef(att),
            bytes,
        });
        let state = self.attachments[&att].state;
        if state == State::Closed {
            return Err(BackendError::Closed);
        }
        if matches!(state, State::Ready | State::Draining) && self.config.capabilities.byte_credit {
            let entry = self.attachments.get_mut(&att).expect("attachment");
            entry.credit += u64::from(bytes);
            self.deliver(att);
        }
        Ok(())
    }

    pub(crate) fn detach(&mut self, att: u64) {
        self.calls.push(FakeCall::Detach {
            att: FakeAttachmentRef(att),
        });
        self.close(att, Some(CloseReason::Detached));
    }

    /// The viewer went away: halves close, the PTY gives up its size and the stream ends once
    /// it drains. `reason` is what the stream still says.
    pub(crate) fn close(&mut self, id: u64, reason: Option<CloseReason>) {
        let Some(att) = self.attachments.get_mut(&id) else {
            return;
        };
        if att.state == State::Closed {
            return;
        }
        att.close_halves();
        att.state = State::Closed;
        att.pipe.clear();
        att.queue.clear();
        att.queued_input = 0;
        att.wake();
        self.leave_active(id, true);
        if let Some(reason) = reason {
            let att = self.attachments.get_mut(&id).expect("attachment");
            let generation = att.generation;
            att.push_out(generation, AttachEvent::Closed(reason));
        }
    }

    // ---- faults ----

    pub(crate) fn delay_output(&mut self, term: &TermId) {
        let index = self.index_of(term);
        self.terminals[index].delayed = true;
    }

    pub(crate) fn release_output(&mut self, term: &TermId) {
        let index = self.index_of(term);
        self.terminals[index].delayed = false;
        let address = self.terminals[index].address.clone();
        for id in self.attachment_ids(&address) {
            self.deliver(id);
        }
    }

    pub(crate) fn fail_next_opens(&mut self, term: &TermId, count: u32) {
        let index = self.index_of(term);
        self.terminals[index].failing_opens = count;
    }

    pub(crate) fn fail_half(&mut self, att: FakeAttachmentRef, half: Half) {
        let Some(entry) = self.attachments.get(&att.0) else {
            return;
        };
        if entry.observe && half == Half::Input {
            return;
        }
        self.begin_reopen(att.0, true);
    }

    /// Both halves close and the undelivered pipe is discarded, the outbox kept. A reopen then
    /// waits for `step`.
    fn begin_reopen(&mut self, id: u64, restore_size: bool) {
        let att = self.attachments.get_mut(&id).expect("attachment");
        if att.state != State::Ready {
            return;
        }
        att.close_halves();
        att.pipe.clear();
        att.state = State::Reopening;
        att.attempts = 0;
        self.leave_active(id, restore_size);
    }

    fn restart_all(&mut self) {
        for id in self.attachments.keys().copied().collect::<Vec<_>>() {
            self.begin_reopen(id, false);
        }
        let live: Vec<String> = self
            .terminals
            .iter()
            .filter(|terminal| terminal.running)
            .map(|terminal| terminal.address.clone())
            .collect();
        for address in live {
            self.raise(
                &address,
                TermEvent::Restarted {
                    id: term_id(&address),
                },
            );
        }
    }

    /// As the backend removing the terminal: it is lost to every watcher and leaves the list.
    /// Lose only a terminal no test attached.
    pub(crate) fn lose(&mut self, term: &TermId) {
        let index = self.index_of(term);
        let address = self.terminals[index].address.clone();
        self.raise(
            &address,
            TermEvent::Lost {
                id: term_id(&address),
            },
        );
        self.terminals.remove(index);
    }

    pub(crate) fn version(&self) -> String {
        self.version.clone()
    }

    /// As the backend coming back as another release, with the same terminals.
    pub(crate) fn become_release(&mut self, version: &str) {
        self.version = version.to_owned();
        self.raise("", TermEvent::OtherRelease);
    }

    pub(crate) fn restart_backend(&mut self) {
        self.restart_all();
    }

    pub(crate) fn crash_backend(&mut self) {
        self.crashed = true;
        for terminal in &mut self.terminals {
            terminal.fidelity = Fidelity::Inexact;
        }
        self.restart_all();
    }

    pub(crate) fn set_late_old_generation_events(&mut self, on: bool) {
        self.config.late_old_generation_events = on;
    }

    pub(crate) fn set_paint_after_resize(&mut self, on: bool) {
        self.config.paint_after_resize = on;
    }

    /// One reopen attempt for each reopening attachment, in id order.
    pub(crate) fn step(&mut self) -> bool {
        let mut happened = false;
        let reopening: Vec<u64> = self
            .attachments
            .iter()
            .filter(|(_, att)| att.state == State::Reopening)
            .map(|(id, _)| *id)
            .collect();
        for id in reopening {
            happened = true;
            let index = self
                .index(&self.attachments[&id].address)
                .expect("terminal");
            if self.terminals[index].failing_opens > 0 {
                self.terminals[index].failing_opens -= 1;
                let max = self.config.max_reopen_attempts;
                let att = self.attachments.get_mut(&id).expect("attachment");
                att.attempts += 1;
                if att.attempts >= max {
                    let generation = att.generation;
                    att.pipe(generation, AttachEvent::Lost, false);
                    att.state = State::Closed;
                    att.queue.clear();
                    att.queued_input = 0;
                    self.deliver(id);
                    let att = self.attachments.get_mut(&id).expect("attachment");
                    att.wake();
                }
                continue;
            }
            self.reopen(id, index);
        }
        happened
    }

    fn reopen(&mut self, id: u64, index: usize) {
        let late = self.config.late_old_generation_events;
        let credit = u64::from(self.config.capabilities.initial_credit);
        let started = self.started(index);
        let paint = self.paint_for(index);
        let fidelity = self.terminals[index].fidelity;
        let att = self.attachments.get_mut(&id).expect("attachment");
        let old = att.generation;
        let new = old + 1;
        att.generation = new;
        att.display_open = true;
        att.input_open = !att.observe;
        att.credit = credit;
        att.state = State::Ready;
        att.attempts = 0;
        att.fidelity = fidelity;
        att.pipe(new, started, false);
        att.pipe(new, AttachEvent::Data(paint), true);
        if late {
            att.pipe(old, AttachEvent::Data(LATE_DATA.to_vec()), false);
            att.pipe(
                old,
                AttachEvent::Resized {
                    cols: LATE_RESIZED.0,
                    rows: LATE_RESIZED.1,
                },
                false,
            );
        }
        let queued: Vec<Queued> = att.queue.drain(..).collect();
        att.queued_input = 0;
        self.deliver(id);
        for queued in queued {
            self.apply_current_or_superseded(id, queued.generation, queued.request);
        }
        self.deliver(id);
    }

    // ---- observation ----

    pub(crate) fn pty_size(&self, term: &TermId) -> Option<(u16, u16)> {
        let terminal = &self.terminals[address_of(term).and_then(|a| self.index(a))?];
        Some((terminal.cols, terminal.rows))
    }

    pub(crate) fn typed_input(&self, term: &TermId) -> Vec<u8> {
        self.terminals[self.index_of(term)].typed.clone()
    }

    pub(crate) fn automatic_input(&self, term: &TermId) -> Vec<Vec<u8>> {
        self.terminals[self.index_of(term)].automatic.clone()
    }

    pub(crate) fn calls(&self) -> Vec<FakeCall> {
        self.calls.clone()
    }

    pub(crate) fn spawn_specs(&self) -> Vec<SpawnSpec> {
        self.spawned.clone()
    }

    pub(crate) fn fail_next_spawn(&mut self, error: BackendError) {
        self.next_spawn_error = Some(error);
    }

    pub(crate) fn fail_next_kill(&mut self, error: BackendError) {
        self.next_kill_error = Some(error);
    }

    pub(crate) fn fail_next_remove(&mut self, error: BackendError) {
        self.next_remove_error = Some(error);
    }

    pub(crate) fn take_kill_error(&mut self) -> Option<BackendError> {
        self.next_kill_error.take()
    }

    pub(crate) fn take_remove_error(&mut self) -> Option<BackendError> {
        self.next_remove_error.take()
    }

    /// Records a send as waiting, and takes the next scripted answer and the current hold.
    pub(crate) fn start_prompt(
        &mut self,
        term: &TermId,
        text: &str,
    ) -> (usize, Option<FakeSendAnswer>, Option<watch::Receiver<bool>>) {
        self.prompts.push(FakePrompt {
            term: term.clone(),
            text: text.to_string(),
            end: FakePromptEnd::Waiting,
        });
        (
            self.prompts.len() - 1,
            self.send_answers.pop_front(),
            self.send_hold.clone(),
        )
    }

    pub(crate) fn end_prompt(&mut self, index: usize, end: FakePromptEnd) {
        if let Some(prompt) = self.prompts.get_mut(index) {
            prompt.end = end;
        }
    }

    pub(crate) fn prompts(&self) -> Vec<FakePrompt> {
        self.prompts.clone()
    }

    pub(crate) fn script_foreground(
        &mut self,
        term: &TermId,
        answer: BackendResult<Option<Foreground>>,
    ) {
        let address = self.terminals[self.index_of(term)].address.clone();
        self.foregrounds.insert(address, answer);
    }

    pub(crate) fn script_cursor_row(
        &mut self,
        term: &TermId,
        answer: BackendResult<Option<CursorRow>>,
    ) {
        let address = self.terminals[self.index_of(term)].address.clone();
        self.cursor_rows.insert(address, answer);
    }

    pub(crate) fn hold_looks(&mut self) -> FakeHold {
        let (hold, receiver) = FakeHold::pair();
        self.look_hold = Some(receiver);
        hold
    }

    pub(crate) fn looks(&self) -> usize {
        self.looks
    }

    /// The scripted cursor row of `address`, hidden by default, and the current hold.
    pub(crate) fn cursor_row(
        &mut self,
        address: &str,
    ) -> (
        BackendResult<Option<CursorRow>>,
        Option<watch::Receiver<bool>>,
    ) {
        self.looks += 1;
        let answer = self.cursor_rows.get(address).cloned().unwrap_or(Ok(None));
        (answer, self.look_hold.clone())
    }

    pub(crate) fn hold_foreground(&mut self) -> FakeHold {
        let (hold, receiver) = FakeHold::pair();
        self.foreground_hold = Some(receiver);
        hold
    }

    /// The scripted foreground program of `address`, none by default, and the current hold.
    pub(crate) fn foreground(
        &self,
        address: &str,
    ) -> (
        BackendResult<Option<Foreground>>,
        Option<watch::Receiver<bool>>,
    ) {
        let answer = self.foregrounds.get(address).cloned().unwrap_or(Ok(None));
        (answer, self.foreground_hold.clone())
    }

    /// Records a put as waiting, and takes the next scripted answer and the current hold.
    pub(crate) fn start_put(
        &mut self,
        term: &TermId,
        name: &str,
        bytes: &[u8],
    ) -> (usize, Option<FakePutAnswer>, Option<watch::Receiver<bool>>) {
        self.puts.push(FakePut {
            term: term.clone(),
            name: name.to_string(),
            bytes: bytes.to_vec(),
            end: FakePromptEnd::Waiting,
        });
        (
            self.puts.len() - 1,
            self.put_answers.pop_front(),
            self.put_hold.clone(),
        )
    }

    pub(crate) fn end_put(&mut self, index: usize, end: FakePromptEnd) {
        if let Some(put) = self.puts.get_mut(index) {
            put.end = end;
        }
    }

    pub(crate) fn puts(&self) -> Vec<FakePut> {
        self.puts.clone()
    }

    pub(crate) fn script_put(&mut self, answer: FakePutAnswer) {
        self.put_answers.push_back(answer);
    }

    pub(crate) fn hold_puts(&mut self) {
        let (hold, receiver) = FakeHold::pair();
        self.put_hold = Some(receiver);
        self.put_release = Some(hold);
    }

    pub(crate) fn release_puts(&mut self) {
        self.put_hold = None;
        if let Some(hold) = self.put_release.take() {
            hold.release();
        }
    }

    pub(crate) fn script_send(&mut self, answer: FakeSendAnswer) {
        self.send_answers.push_back(answer);
    }

    pub(crate) fn hold_sends(&mut self) -> FakeHold {
        let (hold, receiver) = FakeHold::pair();
        self.send_hold = Some(receiver);
        hold
    }

    pub(crate) fn attachments_of(&self, term: &TermId) -> Vec<FakeAttachmentRef> {
        let address = &self.terminals[self.index_of(term)].address;
        self.attachment_ids(address)
            .into_iter()
            .map(FakeAttachmentRef)
            .collect()
    }

    pub(crate) fn open_halves(&self, term: &TermId) -> usize {
        let address = &self.terminals[self.index_of(term)].address;
        self.attachments
            .values()
            .filter(|att| &att.address == address)
            .map(Att::halves_open)
            .sum()
    }

    pub(crate) fn pending_output(&self, term: &TermId) -> usize {
        let address = &self.terminals[self.index_of(term)].address;
        self.attachments
            .values()
            .filter(|att| &att.address == address)
            .map(Att::pipe_data_bytes)
            .sum()
    }

    pub(crate) fn requested(&self, att: FakeAttachmentRef) -> Option<((u16, u16), Display)> {
        self.attachments
            .get(&att.0)
            .map(|att| att.requested.clone())
    }

    pub(crate) fn filtered_events(&self) -> usize {
        self.filtered_events
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    Skip,
    Queue,
    Apply,
}
