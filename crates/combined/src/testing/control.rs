#![cfg(feature = "test-support")]
//! The handle a test uses to drive and observe the fake.

use combine_protocol::{Display, Fidelity, TermId};

use crate::model::{AgentStatus, Foreground, SpawnSpec};
use crate::ports::{BackendError, BackendResult, CursorRow, Half};

use super::world::{lock, Shared};
use super::{
    FakeAttachmentRef, FakeCall, FakeHold, FakePrompt, FakePut, FakePutAnswer, FakeSendAnswer,
};

/// Drives the program in each fake terminal, injects faults and reports what the fake was
/// asked to do. Clones share one world.
#[derive(Clone)]
pub struct FakeControl {
    world: Shared,
}

impl FakeControl {
    pub(crate) fn new(world: Shared) -> Self {
        FakeControl { world }
    }

    // program and terminals

    /// The program prints `bytes`.
    pub fn emit(&self, term: &TermId, bytes: &[u8]) {
        lock(&self.world).emit(term, bytes);
    }

    pub fn exit(&self, term: &TermId, exit_code: Option<i32>) {
        lock(&self.world).exit(term, exit_code);
    }

    pub fn set_cwd(&self, term: &TermId, cwd: &str) {
        lock(&self.world).set_cwd(term, cwd);
    }

    /// Sets the terminal's agent status. Does nothing unless the fake's
    /// `capabilities.agent_state` is on and the terminal runs.
    pub fn set_agent(&self, term: &TermId, agent: Option<AgentStatus>) {
        lock(&self.world).set_agent(term, agent);
    }

    /// Sets the turn of the terminal's agent status, with the same gate as `set_agent`.
    pub fn set_turn(&self, term: &TermId, turn: u64) {
        lock(&self.world).set_turn(term, turn);
    }

    /// Sets the folder the terminal's foreground program works in (`None`: the backend says
    /// none); a `Changed` follows.
    pub fn set_foreground_cwd(&self, term: &TermId, cwd: Option<&str>) {
        lock(&self.world).set_foreground_cwd(term, cwd);
    }

    /// Puts the terminal in a terminal manager's group, or in none; a `Changed` follows.
    pub fn set_group(&self, term: &TermId, group: Option<crate::model::TermGroup>) {
        lock(&self.world).set_group(term, group);
    }

    pub fn set_title(&self, term: &TermId, title: Option<String>) {
        lock(&self.world).set_title(term, title);
    }

    pub fn set_fidelity(&self, term: &TermId, fidelity: Fidelity) {
        lock(&self.world).set_fidelity(term, fidelity);
    }

    /// The same terminal as another machine has it: `fake:work/<local address>`.
    pub fn remote_twin(&self, local: &TermId) -> TermId {
        lock(&self.world).remote_twin(local)
    }

    // observation

    pub fn pty_size(&self, term: &TermId) -> Option<(u16, u16)> {
        lock(&self.world).pty_size(term)
    }

    pub fn typed_input(&self, term: &TermId) -> Vec<u8> {
        lock(&self.world).typed_input(term)
    }

    pub fn automatic_input(&self, term: &TermId) -> Vec<Vec<u8>> {
        lock(&self.world).automatic_input(term)
    }

    pub fn calls(&self) -> Vec<FakeCall> {
        lock(&self.world).calls()
    }

    /// Every spawn the fake was asked for, in order, refused ones included.
    pub fn spawn_specs(&self) -> Vec<SpawnSpec> {
        lock(&self.world).spawn_specs()
    }

    /// Every `send_prompt` the fake was asked for, in order, with how each ended.
    pub fn prompts(&self) -> Vec<FakePrompt> {
        lock(&self.world).prompts()
    }

    /// Every `put_file` the fake was asked for, in order, with how each ended.
    pub fn puts(&self) -> Vec<FakePut> {
        lock(&self.world).puts()
    }

    /// In attach order, closed ones included.
    pub fn attachments(&self, term: &TermId) -> Vec<FakeAttachmentRef> {
        lock(&self.world).attachments_of(term)
    }

    pub fn open_halves(&self, term: &TermId) -> usize {
        lock(&self.world).open_halves(term)
    }

    /// `Data` bytes produced but not yet released to a viewer.
    pub fn pending_output(&self, term: &TermId) -> usize {
        lock(&self.world).pending_output(term)
    }

    /// The size and display the attachment last asked for. `None` for a ref whose attach
    /// failed, which never opened an attachment.
    pub fn requested(&self, att: FakeAttachmentRef) -> Option<((u16, u16), Display)> {
        lock(&self.world).requested(att)
    }

    /// World events the adapter's filter dropped as another machine's.
    pub fn filtered_events(&self) -> usize {
        lock(&self.world).filtered_events()
    }

    // faults

    /// Holds the terminal's output back, in order, until `release_output`.
    pub fn delay_output(&self, term: &TermId) {
        lock(&self.world).delay_output(term);
    }

    pub fn release_output(&self, term: &TermId) {
        lock(&self.world).release_output(term);
    }

    pub fn force_resync(&self, att: FakeAttachmentRef) {
        lock(&self.world).force_resync(att);
    }

    pub fn fail_half(&self, att: FakeAttachmentRef, half: Half) {
        lock(&self.world).fail_half(att, half);
    }

    /// The next `count` opens of the terminal fail halfway.
    pub fn fail_next_opens(&self, term: &TermId, count: u32) {
        lock(&self.world).fail_next_opens(term, count);
    }

    /// The next spawn fails with `error`: no terminal, no event and no `FakeCall::Spawn`.
    pub fn fail_next_spawn(&self, error: BackendError) {
        lock(&self.world).fail_next_spawn(error);
    }

    /// The next kill fails with `error`: nothing changes and no `FakeCall` is recorded.
    pub fn fail_next_kill(&self, error: BackendError) {
        lock(&self.world).fail_next_kill(error);
    }

    /// The next remove fails with `error`: nothing changes and no `FakeCall` is recorded.
    pub fn fail_next_remove(&self, error: BackendError) {
        lock(&self.world).fail_next_remove(error);
    }

    /// The next `send_prompt` that has no earlier script answers `answer`.
    pub fn answer_next_send(&self, answer: FakeSendAnswer) {
        lock(&self.world).script_send(answer);
    }

    /// Every later `send_prompt` waits until the hold is released or dropped.
    pub fn hold_sends(&self) -> FakeHold {
        lock(&self.world).hold_sends()
    }

    /// From now on `foreground` answers `answer` for the terminal.
    pub fn set_foreground(&self, term: &TermId, answer: BackendResult<Option<Foreground>>) {
        lock(&self.world).script_foreground(term, answer);
    }

    /// From now on `cursor_row` answers `answer` for the terminal.
    pub fn set_cursor_row(&self, term: &TermId, answer: BackendResult<Option<CursorRow>>) {
        lock(&self.world).script_cursor_row(term, answer);
    }

    /// Every later `cursor_row` call waits until the hold is released or dropped.
    pub fn hold_looks(&self) -> FakeHold {
        lock(&self.world).hold_looks()
    }

    /// How many times `cursor_row` was called.
    pub fn looks(&self) -> usize {
        lock(&self.world).looks()
    }

    /// Every later `foreground` call waits until the hold is released or dropped.
    pub fn hold_foreground(&self) -> FakeHold {
        lock(&self.world).hold_foreground()
    }

    /// The next `put_file` that has no earlier script answers `answer`.
    pub fn answer_next_put(&self, answer: FakePutAnswer) {
        lock(&self.world).script_put(answer);
    }

    /// Every later `put_file` waits until `release_puts`.
    pub fn hold_puts(&self) {
        lock(&self.world).hold_puts();
    }

    /// Lets the held `put_file` calls go on, and stops holding later ones.
    pub fn release_puts(&self) {
        lock(&self.world).release_puts();
    }

    /// The backend removes the terminal: a `Lost` event, and it leaves the list. Lose only a
    /// terminal no test attached.
    pub fn lose(&self, term: &TermId) {
        lock(&self.world).lose(term);
    }

    pub fn become_release(&self, version: &str) {
        lock(&self.world).become_release(version);
    }

    pub fn restart_backend(&self) {
        lock(&self.world).restart_backend();
    }

    pub fn crash_backend(&self) {
        lock(&self.world).crash_backend();
    }

    pub fn set_late_old_generation_events(&self, on: bool) {
        lock(&self.world).set_late_old_generation_events(on);
    }

    pub fn set_paint_after_resize(&self, on: bool) {
        lock(&self.world).set_paint_after_resize(on);
    }

    /// One reopen attempt for each reopening attachment, in id order. True if any happened.
    pub fn step(&self) -> bool {
        lock(&self.world).step()
    }
}
