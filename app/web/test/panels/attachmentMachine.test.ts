import { describe, expect, it } from 'vitest';
import { parseDecimalU64, parseTermId } from '../../src/model/ids';
import { DEFAULT_LOOK, displayColours, resolveLook } from '../../src/model/look';
import { AttachmentMachine, type FencedReport, type MachineEffect } from '../../src/panels/attachmentMachine';
import {
  attachedEvent,
  connectionEvent,
  cursor,
  dataEvent,
  errorEvent,
  gapEvent,
  ownershipEvent,
  resumedEvent,
  startedEvent,
} from '../support/memoryTerminalPort';

const TERM = parseTermId('term-1');
const FIT = { cols: 100, rows: 20 };

interface Rig {
  machine: AttachmentMachine;
  /** Feeds an input and returns the effects it produced. */
  feed(input: Parameters<AttachmentMachine['handle']>[0]): MachineEffect[];
  ownership(generation: number, owner: number | null): MachineEffect[];
}

/** A visible, connected machine with a container that fits 100x20, live as attachment 7. */
function liveMachine({ focused = false, container = true } = {}): Rig {
  const machine = new AttachmentMachine(TERM);
  const feed: Rig['feed'] = (input) => machine.handle(input);
  feed({ kind: 'focused', focused });
  if (container) feed({ kind: 'containerSize', width: 800, height: 340 });
  feed({ kind: 'show' });
  feed({ kind: 'event', event: connectionEvent(true) });
  feed({ kind: 'event', event: attachedEvent(1, 7) });
  feed({ kind: 'event', event: startedEvent(cursor(7, 1, 0)) });
  feed({ kind: 'applied', cursor: cursor(7, 1, 0) });
  return {
    machine,
    feed,
    ownership: (generation, owner) =>
      feed({ kind: 'event', event: ownershipEvent(7, generation, owner) }),
  };
}

function claimOps(effects: MachineEffect[]): MachineEffect[] {
  return effects.filter(
    (effect) => effect.kind === 'resize' || effect.kind === 'requestOwnership',
  );
}

describe('attachmentMachine claim', () => {
  it('claims a terminal with no owner after storing its fit', () => {
    const t = liveMachine({ focused: true });
    expect(claimOps(t.ownership(4, null))).toEqual([
      { kind: 'resize', attachment: '7', size: FIT, ownershipGeneration: '4' },
      { kind: 'requestOwnership', attachment: '7', ifVacant: '4' },
    ]);
  });

  it('claims without a resize when there is no fit yet', () => {
    const t = liveMachine({ focused: true, container: false });
    expect(claimOps(t.ownership(4, null))).toEqual([
      { kind: 'requestOwnership', attachment: '7', ifVacant: '4' },
    ]);
  });

  it('claims once per generation', () => {
    const t = liveMachine({ focused: true });
    expect(claimOps(t.ownership(4, null))).toHaveLength(2);
    expect(claimOps(t.ownership(4, null))).toEqual([]);
    expect(claimOps(t.feed({ kind: 'focused', focused: true }))).toEqual([]);
    expect(claimOps(t.feed({ kind: 'show' }))).toEqual([]);
  });

  it('unfocused never claims', () => {
    const t = liveMachine();
    expect(claimOps(t.ownership(4, null))).toEqual([]);
    expect(claimOps(t.ownership(5, null))).toEqual([]);
  });

  it('claims on becoming focused', () => {
    const t = liveMachine();
    t.ownership(4, null);
    expect(claimOps(t.feed({ kind: 'focused', focused: true }))).toEqual([
      { kind: 'resize', attachment: '7', size: FIT, ownershipGeneration: '4' },
      { kind: 'requestOwnership', attachment: '7', ifVacant: '4' },
    ]);
  });

  it('claims when the owner becomes null', () => {
    const t = liveMachine({ focused: true });
    expect(claimOps(t.ownership(4, 8))).toEqual([]);
    expect(claimOps(t.ownership(5, null))).toEqual([
      { kind: 'resize', attachment: '7', size: FIT, ownershipGeneration: '5' },
      { kind: 'requestOwnership', attachment: '7', ifVacant: '5' },
    ]);
  });

  it('does not claim when another attachment owns the terminal', () => {
    const t = liveMachine({ focused: true });
    expect(claimOps(t.ownership(4, 8))).toEqual([]);
    expect(claimOps(t.feed({ kind: 'focused', focused: true }))).toEqual([]);
  });

  it('no claim before the first ownership', () => {
    const t = liveMachine({ focused: true });
    expect(t.machine.view().ownership).toBe('unknown');
    expect(claimOps(t.feed({ kind: 'containerSize', width: 900, height: 340 }))).toEqual([]);
  });

  it('claims again after a new attachment has the same generation', () => {
    const t = liveMachine({ focused: true });
    t.ownership(4, null);
    t.feed({ kind: 'event', event: gapEvent(7, null) });
    t.feed({ kind: 'event', event: attachedEvent(2, 8) });
    t.feed({ kind: 'event', event: startedEvent(cursor(8, 1, 0)) });
    t.feed({ kind: 'applied', cursor: cursor(8, 1, 0) });
    const effects = t.feed({ kind: 'event', event: ownershipEvent(8, 4, null) });
    expect(claimOps(effects)).toEqual([
      { kind: 'resize', attachment: '8', size: FIT, ownershipGeneration: '4' },
      { kind: 'requestOwnership', attachment: '8', ifVacant: '4' },
    ]);
  });

  it('claims again after a resume at the same generation', () => {
    const t = liveMachine({ focused: true });
    expect(claimOps(t.ownership(4, null))).toHaveLength(2);
    t.feed({ kind: 'event', event: connectionEvent(false) });
    const reconnect = t.feed({ kind: 'event', event: connectionEvent(true) });
    expect(reconnect.filter((effect) => effect.kind === 'resume')).toHaveLength(1);
    t.feed({ kind: 'event', event: resumedEvent(2, 7, null) });
    expect(claimOps(t.ownership(4, null))).toEqual([
      { kind: 'resize', attachment: '7', size: FIT, ownershipGeneration: '4' },
      { kind: 'requestOwnership', attachment: '7', ifVacant: '4' },
    ]);
    expect(claimOps(t.ownership(4, null))).toEqual([]);
  });

  it('claims at the first ownership, before started, once the attachment is named (#311)', () => {
    const machine = new AttachmentMachine(TERM);
    machine.handle({ kind: 'focused', focused: true });
    machine.handle({ kind: 'containerSize', width: 800, height: 340 });
    machine.handle({ kind: 'show' });
    machine.handle({ kind: 'event', event: connectionEvent(true) });
    expect(claimOps(machine.handle({ kind: 'event', event: ownershipEvent(7, 4, null) }))).toEqual([]);
    machine.handle({ kind: 'event', event: attachedEvent(1, 7) });
    expect(machine.view()).toMatchObject({ phase: 'attaching', hasInstance: false });
    expect(claimOps(machine.handle({ kind: 'event', event: ownershipEvent(7, 4, null) }))).toEqual([
      { kind: 'resize', attachment: '7', size: FIT, ownershipGeneration: '4' },
      { kind: 'requestOwnership', attachment: '7', ifVacant: '4' },
    ]);
  });

  it("a user's choice takes input before started from another viewer, once (#311)", () => {
    const machine = new AttachmentMachine(TERM);
    machine.handle({ kind: 'containerSize', width: 800, height: 340 });
    machine.handle({ kind: 'show' });
    machine.handle({ kind: 'selectInput' });
    machine.handle({ kind: 'event', event: connectionEvent(true) });
    machine.handle({ kind: 'event', event: attachedEvent(1, 7) });
    expect(claimOps(machine.handle({ kind: 'event', event: ownershipEvent(7, 4, 8) }))).toEqual([
      { kind: 'resize', attachment: '7', size: FIT, ownershipGeneration: '4' },
      { kind: 'requestOwnership', attachment: '7', ifVacant: null },
    ]);
    expect(claimOps(machine.handle({ kind: 'event', event: ownershipEvent(7, 5, 9) }))).toEqual([]);
  });

  it('take input stores the fit first', () => {
    const t = liveMachine();
    t.ownership(4, 8);
    expect(claimOps(t.feed({ kind: 'takeInput' }))).toEqual([
      { kind: 'resize', attachment: '7', size: FIT, ownershipGeneration: '4' },
      { kind: 'requestOwnership', attachment: '7', ifVacant: null },
    ]);
  });

  it('a claimed fit is not sent again by the resize timer at the same generation', () => {
    const t = liveMachine({ focused: true });
    t.ownership(4, null);
    t.ownership(4, 7);
    expect(claimOps(t.feed({ kind: 'timer', timer: 'resize' }))).toEqual([]);
  });
});

describe('attachmentMachine stream failure', () => {
  it('shows streamFailed and offers a retry until the retry starts', () => {
    const machine = new AttachmentMachine(TERM);
    machine.handle({ kind: 'show' });
    machine.handle({ kind: 'streamFailed', message: 'no link' });
    expect(machine.view()).toMatchObject({
      status: { kind: 'streamFailed', message: 'no link' },
      canRetry: true,
    });
    machine.handle({ kind: 'hide' });
    machine.handle({ kind: 'show' });
    expect(machine.view().canRetry).toBe(true);
    machine.handle({ kind: 'retryStream' });
    expect(machine.view()).toMatchObject({ status: null, canRetry: false });
  });
});

const opsOf = (effects: MachineEffect[]) =>
  effects.filter((effect) => effect.kind === 'attach' || effect.kind === 'resume');

/** A visible pinned machine for backend instance `core-a`, live as attachment 7 with a screen. */
function livePinned(): Rig {
  const machine = new AttachmentMachine(TERM, 'core-a');
  const feed: Rig['feed'] = (input) => machine.handle(input);
  feed({ kind: 'containerSize', width: 800, height: 340 });
  feed({ kind: 'show' });
  feed({ kind: 'event', event: connectionEvent(true, 'core-a') });
  feed({ kind: 'event', event: attachedEvent(1, 7) });
  feed({ kind: 'event', event: startedEvent(cursor(7, 1, 0)) });
  feed({ kind: 'applied', cursor: cursor(7, 1, 0) });
  return {
    machine,
    feed,
    ownership: (generation, owner) =>
      feed({ kind: 'event', event: ownershipEvent(7, generation, owner) }),
  };
}

describe('attachmentMachine pinned backend instance', () => {
  it('a pinned panel attaches naming its instance once a session of that instance is up', () => {
    const machine = new AttachmentMachine(TERM, 'core-a');
    machine.handle({ kind: 'show' });
    const effects = machine.handle({ kind: 'event', event: connectionEvent(true, 'core-a') });
    expect(opsOf(effects)).toMatchObject([{ kind: 'attach', terminal: TERM, instance: 'core-a' }]);
  });

  it('a pinned panel sends nothing to a session of another instance and reads as gone', () => {
    const machine = new AttachmentMachine(TERM, 'core-a');
    machine.handle({ kind: 'show' });
    expect(opsOf(machine.handle({ kind: 'event', event: connectionEvent(true, 'core-b') }))).toEqual([]);
    expect(opsOf(machine.handle({ kind: 'event', event: connectionEvent(true, null) }))).toEqual([]);
    expect(machine.view()).toMatchObject({
      phase: 'waiting',
      connected: false,
      status: { kind: 'gone', why: 'other-instance' },
    });
    machine.handle({ kind: 'hide' });
    machine.handle({ kind: 'show' });
    expect(machine.view().status).toEqual({ kind: 'gone', why: 'other-instance' });
    machine.handle({ kind: 'event', event: connectionEvent(false) });
    const effects = machine.handle({ kind: 'event', event: connectionEvent(true, 'core-a') });
    expect(opsOf(effects)).toMatchObject([{ kind: 'attach', instance: 'core-a' }]);
    expect(machine.view().status).toBeNull();
  });

  it('a live pinned panel resumes naming its instance after a reconnect to the same instance', () => {
    const t = livePinned();
    t.feed({ kind: 'event', event: connectionEvent(false) });
    const effects = t.feed({ kind: 'event', event: connectionEvent(true, 'core-a') });
    expect(opsOf(effects)).toEqual([{ kind: 'resume', cursor: cursor(7, 1, 0), instance: 'core-a' }]);
  });

  it('a live pinned panel keeps its screen and sends nothing after a reconnect to another instance', () => {
    const t = livePinned();
    t.feed({ kind: 'event', event: connectionEvent(false) });
    const effects = t.feed({ kind: 'event', event: connectionEvent(true, 'core-b') });
    expect(opsOf(effects)).toEqual([]);
    expect(effects.filter((effect) => effect.kind === 'disposeInstance')).toEqual([]);
    expect(t.machine.view()).toMatchObject({
      hasInstance: true,
      status: { kind: 'gone', why: 'other-instance' },
    });
  });

  it('backend_mismatch answering an attach ends the panel as gone, without another attach', () => {
    const machine = new AttachmentMachine(TERM, 'core-a');
    machine.handle({ kind: 'show' });
    machine.handle({ kind: 'event', event: connectionEvent(true, 'core-a') });
    const effects = machine.handle({
      kind: 'event',
      event: errorEvent({ code: 'backend_mismatch', request: 1 }),
    });
    expect(opsOf(effects)).toEqual([]);
    expect(machine.view()).toMatchObject({
      phase: 'ended',
      status: { kind: 'gone', why: 'other-instance' },
    });
    machine.handle({ kind: 'event', event: connectionEvent(false) });
    const again = machine.handle({ kind: 'event', event: connectionEvent(true, 'core-a') });
    expect(opsOf(again)).toMatchObject([{ kind: 'attach', instance: 'core-a' }]);
  });

  it('backend_mismatch answering a resume keeps the screen and does not attach fresh', () => {
    const t = livePinned();
    t.feed({ kind: 'event', event: connectionEvent(false) });
    t.feed({ kind: 'event', event: connectionEvent(true, 'core-a') });
    const effects = t.feed({
      kind: 'event',
      event: errorEvent({ code: 'backend_mismatch', request: 2 }),
    });
    expect(opsOf(effects)).toEqual([]);
    expect(t.machine.view()).toMatchObject({
      phase: 'ended',
      hasInstance: true,
      stale: true,
      status: { kind: 'gone', why: 'other-instance' },
    });
  });

  it('a panel that follows the active terminal names no instance and attaches on any session', () => {
    const machine = new AttachmentMachine(TERM);
    machine.handle({ kind: 'show' });
    const effects = machine.handle({ kind: 'event', event: connectionEvent(true, 'core-b') });
    expect(opsOf(effects)).toMatchObject([{ kind: 'attach', instance: null }]);
  });
});

describe('attachmentMachine display colours', () => {
  it('displayColours resends display facts after 250 ms', () => {
    const t = liveMachine();
    const paper = resolveLook({
      settings: { version: 1, theme: 'paper' },
      herdr: null,
      systemDark: false,
      isFontAvailable: () => false,
    }).terminal;
    const started = t.feed({ kind: 'displayColours', colours: displayColours(paper) });
    expect(started).toContainEqual({ kind: 'startTimer', timer: 'display', ms: 250 });
    const sent = t.feed({ kind: 'timer', timer: 'display' });
    expect(sent).toContainEqual(
      expect.objectContaining({
        kind: 'setDisplay',
        attachment: '7',
        display: expect.objectContaining({ background: paper.theme.background }),
      }),
    );
  });

  it('the same colours start no timer', () => {
    const t = liveMachine();
    t.feed({ kind: 'timer', timer: 'display' });
    const effects = t.feed({ kind: 'displayColours', colours: displayColours(DEFAULT_LOOK.terminal) });
    expect(effects.filter((effect) => effect.kind === 'startTimer')).toEqual([]);
  });
});

describe('attachmentMachine pasteTarget', () => {
  it('answers notAttached before there is a live attachment', () => {
    expect(new AttachmentMachine(TERM).pasteTarget()).toEqual({ refused: 'notAttached' });
  });

  it('answers notOwner for a live attachment that is not the owner, without changing state', () => {
    const t = liveMachine();
    t.ownership(4, 8);
    const before = t.machine.view();
    expect(t.machine.pasteTarget()).toEqual({ refused: 'notOwner' });
    expect(t.machine.view()).toEqual(before);
  });

  it('answers the attachment for the owner', () => {
    const t = liveMachine();
    t.ownership(4, 7);
    expect(t.machine.pasteTarget()).toEqual({ attachment: '7' });
  });
});

const encoder = new TextEncoder();
const FOCUS_IN = encoder.encode('\x1b[I');
const FOCUS_OUT = encoder.encode('\x1b[O');
const MOTION = encoder.encode('\x1b[<35;5;3M');

/** What the panel would send: everything but timers and xterm work. */
function sends(effects: MachineEffect[]): MachineEffect[] {
  return effects.filter(
    (effect) =>
      effect.kind !== 'startTimer' &&
      effect.kind !== 'cancelTimer' &&
      effect.kind !== 'write' &&
      effect.kind !== 'createInstance',
  );
}

/** As the controller does: fence the report when xterm makes it, then deliver it at once. */
function report(t: Rig, kind: FencedReport, bytes: Uint8Array): MachineEffect[] {
  const fence = t.machine.replyFence(kind);
  return fence === null ? [] : sends(t.feed({ kind: 'fencedReply', fence, bytes }));
}

function reply(epoch: string, generation: string, bytes: Uint8Array): MachineEffect {
  return {
    kind: 'automaticReply',
    attachment: parseDecimalU64('7'),
    epoch: parseDecimalU64(epoch),
    ownershipGeneration: parseDecimalU64(generation),
    bytes,
  };
}

describe('attachmentMachine focus reports (#293)', () => {
  it("the owner's focus report goes as an automatic reply with its epoch and generation, never as input", () => {
    const t = liveMachine();
    t.ownership(4, 7);
    expect(report(t, 'focusReport', FOCUS_IN)).toEqual([reply('1', '4', FOCUS_IN)]);
    expect(report(t, 'focusReport', FOCUS_OUT)).toEqual([reply('1', '4', FOCUS_OUT)]);
  });

  it('a focus report while live output is being applied still goes', () => {
    const t = liveMachine();
    t.ownership(4, 7);
    t.feed({ kind: 'event', event: dataEvent(cursor(7, 1, 1), 'live') });
    expect(report(t, 'focusReport', FOCUS_IN)).toEqual([reply('1', '4', FOCUS_IN)]);
  });

  it("a non-owner, before the first ownership or while disconnected, has no fence", () => {
    const t = liveMachine();
    expect(t.machine.replyFence('focusReport')).toBeNull();
    t.ownership(4, 8);
    expect(t.machine.replyFence('focusReport')).toBeNull();
    t.ownership(5, null);
    expect(t.machine.replyFence('focusReport')).toBeNull();
    t.ownership(6, 7);
    t.feed({ kind: 'event', event: connectionEvent(false) });
    expect(t.machine.replyFence('focusReport')).toBeNull();
  });

  it('a focus report made while replayed events are applied has no fence', () => {
    const t = liveMachine();
    t.ownership(4, 7);
    t.feed({ kind: 'event', event: dataEvent(cursor(7, 1, 1), 'd1') });
    t.feed({ kind: 'applied', cursor: cursor(7, 1, 1) });
    t.feed({ kind: 'event', event: connectionEvent(false) });
    t.feed({ kind: 'event', event: connectionEvent(true) });
    t.feed({ kind: 'event', event: resumedEvent(2, 7, cursor(7, 1, 3)) });
    t.ownership(4, 7);
    t.feed({ kind: 'event', event: dataEvent(cursor(7, 1, 2), 'replayed') });
    expect(t.machine.replyFence('focusReport')).toBeNull();
    t.feed({ kind: 'event', event: dataEvent(cursor(7, 1, 3), 'replayed') });
    t.feed({ kind: 'applied', cursor: cursor(7, 1, 2) });
    expect(t.machine.replyFence('focusReport')).toBeNull();
    t.feed({ kind: 'applied', cursor: cursor(7, 1, 3) });
    expect(report(t, 'focusReport', FOCUS_IN)).toEqual([reply('1', '4', FOCUS_IN)]);
  });

  it("a focus report while a new epoch's instance is being made has no fence; then it carries the new epoch", () => {
    const t = liveMachine();
    t.ownership(4, 7);
    t.feed({ kind: 'event', event: startedEvent(cursor(7, 2, 0)) });
    expect(t.machine.replyFence('focusReport')).toBeNull();
    t.feed({ kind: 'applied', cursor: cursor(7, 2, 0) });
    expect(report(t, 'focusReport', FOCUS_IN)).toEqual([reply('2', '4', FOCUS_IN)]);
  });

  it('a fenced report held across an ownership loss and regain is dropped, not sent under the new generation', () => {
    const t = liveMachine();
    t.ownership(4, 7);
    const fence = t.machine.replyFence('focusReport');
    expect(fence).toEqual({ attachment: '7', epoch: '1', ownershipGeneration: '4' });
    t.ownership(5, 8);
    t.ownership(6, 7);
    expect(sends(t.feed({ kind: 'fencedReply', fence: fence!, bytes: FOCUS_OUT }))).toEqual([]);
  });

  it('a fenced report held across a new epoch, a lost connection or a new attachment is dropped', () => {
    const epoch = liveMachine();
    epoch.ownership(4, 7);
    const old = epoch.machine.replyFence('focusReport')!;
    epoch.feed({ kind: 'event', event: startedEvent(cursor(7, 2, 0)) });
    epoch.feed({ kind: 'applied', cursor: cursor(7, 2, 0) });
    expect(sends(epoch.feed({ kind: 'fencedReply', fence: old, bytes: FOCUS_IN }))).toEqual([]);

    const dropped = liveMachine();
    dropped.ownership(4, 7);
    const before = dropped.machine.replyFence('focusReport')!;
    dropped.feed({ kind: 'event', event: connectionEvent(false) });
    expect(sends(dropped.feed({ kind: 'fencedReply', fence: before, bytes: FOCUS_IN }))).toEqual([]);

    const other = liveMachine();
    other.ownership(4, 7);
    const mine = other.machine.replyFence('focusReport')!;
    expect(
      sends(other.feed({ kind: 'fencedReply', fence: { ...mine, attachment: parseDecimalU64('9') }, bytes: FOCUS_IN })),
    ).toEqual([]);
  });

  it('a report fenced outside replay still goes if it is delivered while a replay is applied', () => {
    const t = liveMachine();
    t.ownership(4, 7);
    const fence = t.machine.replyFence('focusReport')!;
    t.feed({ kind: 'event', event: connectionEvent(false) });
    t.feed({ kind: 'event', event: connectionEvent(true) });
    t.feed({ kind: 'event', event: resumedEvent(2, 7, cursor(7, 1, 2)) });
    t.ownership(4, 7);
    t.feed({ kind: 'event', event: dataEvent(cursor(7, 1, 1), 'replayed') });
    expect(sends(t.feed({ kind: 'fencedReply', fence, bytes: FOCUS_IN }))).toEqual([reply('1', '4', FOCUS_IN)]);
  });
});

describe('attachmentMachine mouse motion (#293)', () => {
  const CLICK = encoder.encode('\x1b[<0;5;3M');
  const WHEEL = encoder.encode('\x1b[<64;5;3M');

  it("the owner's motion goes as an automatic reply, never as input", () => {
    const t = liveMachine();
    t.ownership(4, 7);
    expect(report(t, 'mouseMotion', MOTION)).toEqual([reply('1', '4', MOTION)]);
  });

  it("the owner's motion goes during a replay too", () => {
    const t = liveMachine();
    t.ownership(4, 7);
    t.feed({ kind: 'event', event: connectionEvent(false) });
    t.feed({ kind: 'event', event: connectionEvent(true) });
    t.feed({ kind: 'event', event: resumedEvent(2, 7, cursor(7, 1, 2)) });
    t.ownership(4, 7);
    t.feed({ kind: 'event', event: dataEvent(cursor(7, 1, 1), 'replayed') });
    expect(report(t, 'mouseMotion', MOTION)).toEqual([reply('1', '4', MOTION)]);
  });

  it("a non-owner's motion has no fence, so it is dropped and never asks for input", () => {
    const t = liveMachine({ focused: true });
    expect(t.machine.replyFence('mouseMotion')).toBeNull();
    t.ownership(4, 8);
    expect(t.machine.replyFence('mouseMotion')).toBeNull();
  });

  it('motion fenced as the owner is dropped once another viewer took input', () => {
    const t = liveMachine();
    t.ownership(4, 7);
    const fence = t.machine.replyFence('mouseMotion')!;
    t.ownership(5, 8);
    expect(sends(t.feed({ kind: 'fencedReply', fence, bytes: MOTION }))).toEqual([]);
  });

  it("a non-owner's click and wheel are still input, which asks for ownership", () => {
    const t = liveMachine();
    t.ownership(4, 8);
    expect(sends(t.feed({ kind: 'userInput', bytes: CLICK }))).toEqual([
      { kind: 'input', attachment: '7', bytes: CLICK },
    ]);
    expect(sends(t.feed({ kind: 'userInput', bytes: WHEEL }))).toEqual([
      { kind: 'input', attachment: '7', bytes: WHEEL },
    ]);
  });
});
