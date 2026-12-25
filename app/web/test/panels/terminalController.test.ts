import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { TermId } from '../../src/model/ids';
import { parseTermId } from '../../src/model/ids';
import { ImageRefusedError, type ClipboardImageRead } from '../../src/model/imagePaste';
import { DEFAULT_LOOK, displayColours, resolveLook, type TerminalLook } from '../../src/model/look';
import { AttachmentMachine, REVEAL_CAP_MS } from '../../src/panels/attachmentMachine';
import { FocusRequest } from '../../src/panels/focusRequest';
import { TerminalController } from '../../src/panels/terminalController';
import { TerminalImageMemory } from '../../src/panels/terminalImageMemory';
import { displayFrom } from '../../src/renderers/terminal/geometry';
import { TERMINAL_HISTORY_LINES } from '../../src/renderers/terminal/settings';
import { TerminalImages } from '../../src/renderers/terminal/terminalImages';
import { fakeXtermFactory, type FakeXterm } from '../support/fakeXterm';
import {
  HOST_ID,
  MemoryTerminalPort,
  attachedEvent,
  closedEvent,
  connectionEvent,
  cursor,
  dataEvent,
  errorEvent,
  gapEvent,
  lostEvent,
  ownershipEvent,
  resizedEvent,
  resumedEvent,
  resyncedEvent,
  startedEvent,
  type MemoryTerminalStream,
  type StartedOptions,
} from '../support/memoryTerminalPort';

const TERM: TermId = parseTermId('term-1');

async function flush(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
}

interface Rig {
  port: MemoryTerminalPort;
  fake: ReturnType<typeof fakeXtermFactory>;
  controller: TerminalController;
  host: HTMLElement;
  stream(): MemoryTerminalStream;
  ops(): string[];
  acks(): string[];
  open(): Promise<void>;
  /** Shows the panel and walks it to a live attachment 7 at epoch 1 with an applied `started`. */
  goLive(started?: StartedOptions): Promise<void>;
}

function rig(look?: TerminalLook): Rig {
  const port = new MemoryTerminalPort();
  const fake = fakeXtermFactory();
  const controller = new TerminalController({
    port,
    hostId: HOST_ID,
    termId: TERM,
    createAdapter: fake.factory,
    look,
  });
  const host = document.createElement('div');
  const stream = (): MemoryTerminalStream => {
    const first = port.streams[0];
    if (first === undefined) throw new Error('stream not open');
    return first;
  };
  return {
    port,
    fake,
    controller,
    host,
    stream,
    ops: () => stream().sent.map((command) => command.op),
    acks: () =>
      stream()
        .commands('ack')
        .map((command) => (command.op === 'ack' ? `${command.cursor.epoch}:${command.cursor.seq}` : '')),
    open: () => controller.start(host),
    async goLive(started) {
      await controller.start(host);
      controller.setVisible(true);
      stream().emit(attachedEvent(1, 7));
      stream().emit(startedEvent(cursor(7, 1, 0), started));
      await Promise.resolve();
      vi.advanceTimersByTime(16);
    },
  };
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe('terminalController attach and detach', () => {
  it('show while connected sends attach with the fit size and display', async () => {
    const t = rig();
    await t.open();
    t.controller.setContainerSize(800, 340);
    t.controller.setVisible(true);
    expect(t.stream().sent).toEqual([
      {
        op: 'attach',
        terminal: TERM,
        options: {
          cols: 100,
          rows: 20,
          display: displayFrom(displayColours(DEFAULT_LOOK.terminal), { width: 8, height: 17 }),
          observe: false,
          history: TERMINAL_HISTORY_LINES,
        },
        instance: null,
      },
    ]);
    expect(t.controller.getView().phase).toBe('attaching');
  });

  it('show while disconnected sends nothing until the connection returns', async () => {
    const t = rig();
    t.port.setConnected(HOST_ID, false);
    await t.open();
    t.controller.setVisible(true);
    expect(t.stream().sent).toEqual([]);
    expect(t.controller.getView().phase).toBe('waiting');
    t.port.setConnected(HOST_ID, true);
    expect(t.ops()).toEqual(['attach']);
  });

  it('hide sends detach and disposes the instance', async () => {
    const t = rig();
    await t.goLive();
    t.controller.setVisible(false);
    expect(t.stream().commands('detach')).toEqual([{ op: 'detach', attachment: '7' }]);
    expect(t.fake.instances[0]?.disposed).toBe(true);
    expect(t.controller.getView()).toMatchObject({ phase: 'detaching', hasInstance: false });
  });

  it('hide before attached sends detach once attached names the attachment', async () => {
    const t = rig();
    await t.open();
    t.controller.setVisible(true);
    t.controller.setVisible(false);
    expect(t.ops()).toEqual(['attach']);
    t.stream().emit(attachedEvent(1, 7));
    expect(t.stream().commands('detach')).toEqual([{ op: 'detach', attachment: '7' }]);
  });

  it('an attach error after a hide finishes without detaching', async () => {
    const t = rig();
    await t.open();
    t.controller.setVisible(true);
    t.controller.setVisible(false);
    t.stream().emit(errorEvent({ code: 'unknown_terminal', request: 1 }));
    expect(t.ops()).toEqual(['attach']);
    expect(t.controller.getView().phase).toBe('hidden');
  });

  it('a detach before started finishes on the in-order gap', async () => {
    const t = rig();
    await t.open();
    t.controller.setVisible(true);
    t.stream().emit(attachedEvent(1, 7));
    t.controller.setVisible(false);
    expect(t.ops()).toEqual(['attach', 'detach']);
    t.stream().emit(gapEvent(7, null));
    expect(t.controller.getView().phase).toBe('hidden');
    expect(t.ops()).toEqual(['attach', 'detach']);
  });

  it('a drop while detaching abandons the attachment and attaches fresh if shown again', async () => {
    const t = rig();
    await t.goLive();
    t.controller.setVisible(false);
    t.port.setConnected(HOST_ID, false);
    expect(t.controller.getView().phase).toBe('hidden');
    t.controller.setVisible(true);
    expect(t.controller.getView().phase).toBe('waiting');
    t.port.setConnected(HOST_ID, true);
    expect(t.stream().commands('attach')).toHaveLength(2);
    expect(t.stream().commands('resume')).toHaveLength(0);
    expect(t.controller.getView().phase).toBe('attaching');
  });

  it('hide before attached, drop, show and reconnect attaches once and stays attached', async () => {
    const t = rig();
    await t.open();
    t.controller.setVisible(true);
    t.controller.setVisible(false);
    t.port.setConnected(HOST_ID, false);
    t.controller.setVisible(true);
    t.port.setConnected(HOST_ID, true);
    expect(t.stream().commands('attach')).toHaveLength(2);
    t.stream().emit(attachedEvent(2, 8));
    t.stream().emit(startedEvent(cursor(8, 1, 0)));
    await Promise.resolve();
    expect(t.stream().commands('detach')).toEqual([]);
    expect(t.controller.getView().phase).toBe('live');
    expect(t.fake.instances).toHaveLength(1);
  });

  it('detaching discards events and acks only the final closed', async () => {
    const t = rig();
    await t.goLive();
    t.controller.setVisible(false);
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'late'));
    vi.advanceTimersByTime(100);
    expect(t.fake.instances[0]?.writes).toHaveLength(0);
    expect(t.acks()).toEqual(['1:0']);
    t.stream().emit(closedEvent(cursor(7, 1, 2), 'detached'));
    expect(t.acks()).toEqual(['1:0', '1:2']);
    expect(t.controller.getView().phase).toBe('hidden');
  });

  it('show during detaching attaches after the final event', async () => {
    const t = rig();
    await t.goLive();
    t.controller.setVisible(false);
    t.controller.setVisible(true);
    expect(t.stream().commands('attach')).toHaveLength(1);
    t.stream().emit(closedEvent(cursor(7, 1, 1), 'detached'));
    expect(t.stream().commands('attach')).toHaveLength(2);
    expect(t.controller.getView().phase).toBe('attaching');
  });

  it('a rejected attach waits for the next connection', async () => {
    const t = rig();
    await t.open();
    t.stream().rejectNext('attach', 'not connected');
    t.controller.setVisible(true);
    await flush();
    expect(t.controller.getView()).toMatchObject({ phase: 'waiting', connected: false });
    t.port.setConnected(HOST_ID, false);
    t.port.setConnected(HOST_ID, true);
    expect(t.stream().commands('attach')).toHaveLength(2);
  });

  it('a rejection other than not connected shows send_failed', async () => {
    const t = rig();
    await t.open();
    t.stream().rejectNext('attach', 'boom');
    t.controller.setVisible(true);
    await flush();
    expect(t.controller.getView()).toMatchObject({
      phase: 'ended',
      status: { kind: 'error', code: 'send_failed' },
    });
  });

  it('a late rejection of an earlier attach leaves the newer attach alone', async () => {
    const t = rig();
    await t.open();
    const first = t.stream().holdNext('attach');
    t.controller.setVisible(true);
    t.port.setConnected(HOST_ID, false);
    t.port.setConnected(HOST_ID, true);
    expect(t.stream().commands('attach')).toHaveLength(2);
    first.reject('not connected');
    await flush();
    expect(t.controller.getView()).toMatchObject({ phase: 'attaching', connected: true });
    t.stream().emit(attachedEvent(2, 8));
    t.stream().emit(startedEvent(cursor(8, 1, 0)));
    await Promise.resolve();
    expect(t.controller.getView().phase).toBe('live');
    expect(t.stream().commands('attach')).toHaveLength(2);
    expect(t.stream().commands('detach')).toEqual([]);
  });

  it('stop resolves and records close after the connection drops', async () => {
    const t = rig();
    await t.goLive();
    t.port.setConnected(HOST_ID, false);
    await t.controller.stop();
    expect(t.ops().at(-1)).toBe('close');
  });

  it('stop before start resolves does not reject while disconnected', async () => {
    const t = rig();
    t.port.setConnected(HOST_ID, false);
    const starting = t.controller.start(t.host);
    const stopping = t.controller.stop();
    await expect(starting).resolves.toBeUndefined();
    await expect(stopping).resolves.toBeUndefined();
    expect(t.ops()).toEqual(['close']);
  });

  it('stop sends detach from the webview and closes the stream once hidden', async () => {
    const t = rig();
    await t.goLive();
    const held = t.stream().holdNext('ack');
    let stopped = false;
    const stopping = t.controller.stop().then(() => {
      stopped = true;
    });
    expect(t.stream().commands('detach')).toEqual([{ op: 'detach', attachment: '7' }]);
    t.controller.setVisible(true);
    expect(t.stream().commands('attach')).toHaveLength(1);
    await flush();
    expect(t.ops()).not.toContain('close');
    t.stream().emit(closedEvent(cursor(7, 1, 1), 'detached'));
    await flush();
    expect(t.acks()).toEqual(['1:0', '1:1']);
    expect(t.ops()).not.toContain('close');
    held.resolve();
    await stopping;
    expect(stopped).toBe(true);
    expect(t.ops().slice(-2)).toEqual(['ack', 'close']);
    expect(t.stream().listenerCount()).toBe(0);
  });
});

describe('terminalController apply and ack', () => {
  it('applies events in cursor order, one at a time', async () => {
    const t = rig();
    await t.goLive();
    const adapter = t.fake.instances[0];
    for (const seq of [1, 2, 3]) t.stream().emit(dataEvent(cursor(7, 1, seq), `d${seq}`));
    expect(adapter?.writes).toHaveLength(1);
    adapter?.completeWrite();
    expect(adapter?.writes).toHaveLength(2);
    adapter?.completeWrite();
    adapter?.completeWrite();
    const text = adapter?.writes.map((write) => new TextDecoder().decode(write.bytes));
    expect(text).toEqual(['d1', 'd2', 'd3']);
  });

  it('acks only after the renderer reports the write applied', async () => {
    const t = rig();
    await t.goLive();
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'one'));
    vi.advanceTimersByTime(100);
    expect(t.acks()).toEqual(['1:0']);
    t.fake.instances[0]?.completeWrite();
    vi.advanceTimersByTime(16);
    expect(t.acks()).toEqual(['1:0', '1:1']);
  });

  it('coalesces acks to the latest applied cursor every 16 ms', async () => {
    const t = rig();
    await t.goLive();
    for (const seq of [1, 2, 3]) t.stream().emit(dataEvent(cursor(7, 1, seq), 'x'));
    t.fake.instances[0]?.completeAll();
    vi.advanceTimersByTime(15);
    expect(t.acks()).toEqual(['1:0']);
    vi.advanceTimersByTime(1);
    expect(t.acks()).toEqual(['1:0', '1:3']);
  });

  it('a drop while attaching attaches fresh on reconnect, never resumes', async () => {
    const t = rig();
    await t.open();
    t.controller.setVisible(true);
    t.stream().emit(attachedEvent(1, 7));
    t.port.setConnected(HOST_ID, false);
    t.port.setConnected(HOST_ID, true);
    expect(t.ops()).toEqual(['attach', 'attach']);
  });

  it('drops events at or before the last received cursor', async () => {
    const t = rig();
    await t.goLive();
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'one'));
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'one'));
    t.stream().emit(dataEvent(cursor(7, 1, 0), 'older'));
    const adapter = t.fake.instances[0];
    adapter?.completeAll();
    expect(adapter?.writes).toHaveLength(1);
  });
});

describe('terminalController epochs and instances', () => {
  it('a new epoch disposes the instance and creates one at the Started size', async () => {
    const t = rig();
    await t.goLive();
    t.stream().emit(startedEvent(cursor(7, 2, 0), { cols: 100, rows: 30 }));
    await Promise.resolve();
    expect(t.fake.instances).toHaveLength(2);
    expect(t.fake.instances[0]?.disposed).toBe(true);
    expect(t.fake.instances[1]?.size).toEqual({ cols: 100, rows: 30 });
    expect(t.controller.getView().ptySize).toEqual({ cols: 100, rows: 30 });
  });

  it('the old instance is disposed before the new one is created', async () => {
    const t = rig();
    await t.goLive();
    t.stream().emit(startedEvent(cursor(7, 2, 0)));
    await Promise.resolve();
    expect(t.fake.log).toEqual(['create 0', 'dispose 0', 'create 1']);
  });

  describe('re-focus of a new instance (#293)', () => {
    let windowFocused = true;
    beforeEach(() => {
      windowFocused = true;
      vi.spyOn(document, 'hasFocus').mockImplementation(() => windowFocused);
    });
    afterEach(() => {
      vi.restoreAllMocks();
    });

    /** Live as the owner with DOM focus in the instance, then a new epoch replaces it. */
    async function newEpochWhileFocused(t: Rig): Promise<void> {
      await goLiveWithOwner(t, 7);
      t.fake.instances[0]?.emitFocus();
      t.stream().emit(startedEvent(cursor(7, 2, 0)));
      await Promise.resolve();
    }

    it('takes the focus at once, sending focus, while the window has the focus', async () => {
      const t = rig();
      await newEpochWhileFocused(t);
      expect(t.fake.instances[1]?.focused).toBe(true);
      expect(t.stream().commands('focus')).toHaveLength(2);
    });

    it('without window focus, neither focuses nor sends focus', async () => {
      const t = rig();
      windowFocused = false;
      await newEpochWhileFocused(t);
      expect(t.fake.instances[1]?.focused).toBe(false);
      expect(t.stream().commands('focus')).toHaveLength(1);
    });

    it('takes the focus when the window gets it back, if nothing else has it', async () => {
      const t = rig();
      windowFocused = false;
      await newEpochWhileFocused(t);
      windowFocused = true;
      window.dispatchEvent(new FocusEvent('focus'));
      expect(t.fake.instances[1]?.focused).toBe(true);
      expect(t.stream().commands('focus')).toHaveLength(2);
      // Once only.
      t.fake.instances[1]!.focused = false;
      window.dispatchEvent(new FocusEvent('focus'));
      expect(t.fake.instances[1]?.focused).toBe(false);
    });

    it('leaves the focus where it is when something else took it first', async () => {
      const t = rig();
      windowFocused = false;
      await newEpochWhileFocused(t);
      const other = document.createElement('input');
      document.body.appendChild(other);
      other.focus();
      window.dispatchEvent(new FocusEvent('focus'));
      expect(t.fake.instances[1]?.focused).toBe(false);
      expect(t.stream().commands('focus')).toHaveLength(1);
      other.remove();
    });

    it('a re-focus that waits is dropped with its instance', async () => {
      const t = rig();
      windowFocused = false;
      await newEpochWhileFocused(t);
      t.controller.setVisible(false);
      window.dispatchEvent(new FocusEvent('focus'));
      expect(t.fake.instances[1]?.focused).toBe(false);
      expect(t.stream().commands('focus')).toHaveLength(1);
    });

    it('an instance that had no DOM focus is not focused', async () => {
      const t = rig();
      await goLiveWithOwner(t, 7);
      t.stream().emit(startedEvent(cursor(7, 2, 0)));
      await Promise.resolve();
      window.dispatchEvent(new FocusEvent('focus'));
      expect(t.fake.instances[1]?.focused).toBe(false);
      expect(t.stream().commands('focus')).toEqual([]);
    });
  });

  it('an in-order gap keeps the old screen dimmed until the new Started', async () => {
    const t = rig();
    await t.goLive();
    t.stream().emit(gapEvent(7, null));
    expect(t.controller.getView()).toMatchObject({ phase: 'attaching', stale: true, hasInstance: true });
    expect(t.fake.instances[0]?.disposed).toBe(false);
    expect(t.stream().commands('attach')).toHaveLength(2);
    t.stream().emit(attachedEvent(2, 8));
    t.stream().emit(startedEvent(cursor(8, 1, 0)));
    await Promise.resolve();
    expect(t.controller.getView()).toMatchObject({ phase: 'live', stale: false });
    expect(t.fake.instances).toHaveLength(2);
    expect(t.fake.instances[0]?.disposed).toBe(true);
  });

  it('events arriving while the instance is stale are dropped, not written to it', async () => {
    const t = rig();
    await t.goLive();
    t.stream().emit(gapEvent(7, null));
    t.stream().emit(attachedEvent(2, 8));
    t.stream().emit(dataEvent(cursor(8, 1, 1), 'early'));
    expect(t.fake.instances[0]?.writes).toHaveLength(0);
    expect(t.controller.getView()).toMatchObject({ phase: 'attaching', stale: true });
  });

  it('events of another epoch are dropped, not applied', async () => {
    const t = rig();
    await t.goLive();
    t.stream().emit(dataEvent(cursor(7, 2, 1), 'stray'));
    expect(t.fake.instances[0]?.writes).toHaveLength(0);
    expect(t.controller.getView().phase).toBe('live');
  });

  it('callbacks and write completions from a disposed instance are ignored', async () => {
    const t = rig();
    await t.goLive();
    const old = t.fake.instances[0];
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'one'));
    t.controller.setVisible(false);
    old?.emitCellSize({ width: 10, height: 20 });
    old?.completeAll();
    vi.advanceTimersByTime(100);
    expect(t.controller.getView().cell).toEqual({ width: 8, height: 17 });
    expect(t.acks()).toEqual(['1:0']);
  });

  it('a hide before a queued createInstance runs leaves no instance', async () => {
    const t = rig();
    await t.open();
    t.controller.setVisible(true);
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(startedEvent(cursor(7, 1, 0)));
    t.controller.setVisible(false);
    await flush();
    expect(t.fake.instances).toHaveLength(0);
    expect(t.controller.getView().hasInstance).toBe(false);
  });
});

describe('terminalController requested focus (#295)', () => {
  let windowFocused = true;
  beforeEach(() => {
    windowFocused = true;
    vi.spyOn(document, 'hasFocus').mockImplementation(() => windowFocused);
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  /** Shown and attaching, with no instance yet: as a panel just mounted for a user's choice. */
  async function attaching(t: Rig): Promise<void> {
    await t.open();
    t.controller.setVisible(true);
  }

  /** The attach answers and its `started` creates the instance. */
  async function started(t: Rig, epoch = 1): Promise<void> {
    if (epoch === 1) t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(startedEvent(cursor(7, epoch, 0)));
    await Promise.resolve();
  }

  it('waits for the instance, which takes it as it is created and sends focus', async () => {
    const t = rig();
    await attaching(t);
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    expect(request.pending).toBe(true);
    await started(t);
    expect(t.fake.instances[0]?.focused).toBe(true);
    expect(t.stream().commands('focus')).toEqual([{ op: 'focus', attachment: '7' }]);
    expect(request.pending).toBe(false);
  });

  it('a live instance takes it at once', async () => {
    const t = rig();
    await t.goLive();
    t.controller.requestFocus(new FocusRequest());
    expect(t.fake.instances[0]?.focused).toBe(true);
    expect(t.stream().commands('focus')).toHaveLength(1);
  });

  it('is taken once: a rebuilt instance after the user moved the focus away takes none', async () => {
    const t = rig();
    await attaching(t);
    t.controller.requestFocus(new FocusRequest());
    await started(t);
    t.fake.instances[0]!.focused = false;
    await started(t, 2);
    expect(t.fake.instances[1]?.focused).toBe(false);
    expect(t.stream().commands('focus')).toHaveLength(1);
  });

  it('a stream that says the host is not connected drops it, so the reconnect takes no focus', async () => {
    const t = rig();
    await attaching(t);
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    t.port.setConnected(HOST_ID, false);
    expect(request.pending).toBe(false);
    t.port.setConnected(HOST_ID, true);
    t.stream().emit(attachedEvent(2, 7));
    t.stream().emit(startedEvent(cursor(7, 1, 0)));
    await Promise.resolve();
    expect(t.fake.instances[0]?.focused).toBe(false);
    expect(t.stream().commands('focus')).toEqual([]);
  });

  it('a stream that opens not connected drops it', async () => {
    const t = rig();
    t.port.setConnected(HOST_ID, false);
    const opening = t.controller.start(t.host);
    t.controller.setVisible(true);
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    await opening;
    expect(request.pending).toBe(false);
  });

  it('an attach that ends without an instance drops it', async () => {
    const t = rig();
    await attaching(t);
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    t.stream().emit(errorEvent({ code: 'unknown_terminal', request: 1 }));
    expect(t.controller.getView().phase).toBe('ended');
    expect(request.pending).toBe(false);
  });

  it('stopping or hiding the panel drops it, and a stopped panel takes none', async () => {
    const hidden = rig();
    await attaching(hidden);
    const first = new FocusRequest();
    hidden.controller.requestFocus(first);
    hidden.controller.setVisible(false);
    expect(first.pending).toBe(false);

    const t = rig();
    await attaching(t);
    const second = new FocusRequest();
    t.controller.requestFocus(second);
    void t.controller.stop();
    expect(second.pending).toBe(false);
    const late = new FocusRequest();
    t.controller.requestFocus(late);
    expect(late.pending).toBe(false);
  });

  it('dropFocusRequest cancels it: the panel no longer shows its terminal', async () => {
    const t = rig();
    await attaching(t);
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    t.controller.dropFocusRequest(request);
    expect(request.pending).toBe(false);
    await started(t);
    expect(t.fake.instances[0]?.focused).toBe(false);
  });

  it('a request that lapsed at a later pointer press is not taken', async () => {
    const t = rig();
    await attaching(t);
    t.controller.requestFocus(new FocusRequest());
    document.body.dispatchEvent(new Event('pointerdown', { bubbles: true }));
    await started(t);
    expect(t.fake.instances[0]?.focused).toBe(false);
    expect(t.stream().commands('focus')).toEqual([]);
  });

  it('without window focus the instance takes none, and none later', async () => {
    const t = rig();
    await attaching(t);
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    windowFocused = false;
    await started(t);
    expect(request.pending).toBe(false);
    windowFocused = true;
    window.dispatchEvent(new FocusEvent('focus'));
    expect(t.fake.instances[0]?.focused).toBe(false);
    expect(t.stream().commands('focus')).toEqual([]);
  });

  it('a gap before the first started retires the attach it waited for: the automatic reattach takes none', async () => {
    const t = rig();
    await attaching(t);
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(gapEvent(7, null));
    expect(t.ops().filter((op) => op === 'attach')).toHaveLength(2);
    expect(request.pending).toBe(false);
    t.stream().emit(attachedEvent(2, 8));
    t.stream().emit(startedEvent(cursor(8, 1, 0)));
    await Promise.resolve();
    expect(t.fake.instances[0]?.focused).toBe(false);
    expect(t.stream().commands('focus')).toEqual([]);
  });

  it('a request that comes while the attach is in flight is for that attach', async () => {
    const t = rig();
    await attaching(t);
    t.stream().emit(attachedEvent(1, 7));
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    t.stream().emit(startedEvent(cursor(7, 1, 0)));
    await Promise.resolve();
    expect(t.fake.instances[0]?.focused).toBe(true);
    expect(t.stream().commands('focus')).toEqual([{ op: 'focus', attachment: '7' }]);
  });

  it('a panel whose attach ended with no instance takes none, nor its later attach', async () => {
    const t = rig();
    await attaching(t);
    t.stream().emit(errorEvent({ code: 'unknown_terminal', request: 1 }));
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    expect(request.pending).toBe(false);
  });

  it('a panel whose open stream says the host is not connected takes none, so the reconnect takes none', async () => {
    const t = rig();
    t.port.setConnected(HOST_ID, false);
    await attaching(t);
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    expect(request.pending).toBe(false);
    t.port.setConnected(HOST_ID, true);
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(startedEvent(cursor(7, 1, 0)));
    await Promise.resolve();
    expect(t.fake.instances[0]?.focused).toBe(false);
    expect(t.stream().commands('focus')).toEqual([]);
  });

  it('a panel whose stream reports the host not connected takes none, even with the instance it kept', async () => {
    const t = rig();
    await t.goLive();
    t.port.setConnected(HOST_ID, false);
    expect(t.controller.getView().hasInstance).toBe(true);
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    expect(request.pending).toBe(false);
    expect(t.fake.instances[0]?.focused).toBe(false);
  });

  it('a newer request replaces an older one', async () => {
    const t = rig();
    await attaching(t);
    const older = new FocusRequest();
    const newer = new FocusRequest();
    t.controller.requestFocus(older);
    t.controller.requestFocus(newer);
    expect(older.pending).toBe(false);
    await started(t);
    expect(newer.pending).toBe(false);
    expect(t.fake.instances[0]?.focused).toBe(true);
  });
});

describe('terminalController selection takes input and shows the final size (#311)', () => {
  let windowFocused = true;
  beforeEach(() => {
    windowFocused = true;
    vi.spyOn(document, 'hasFocus').mockImplementation(() => windowFocused);
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  /** The PTY's size before this panel takes it: herdr-core's headless size. */
  const PTY = { cols: 200, rows: 120 };
  const FIT = { cols: 100, rows: 20 };

  /** Shown, measured to fit 100x20, and attaching, as a panel just mounted for a choice. */
  async function attaching(t: Rig, { focused = false } = {}): Promise<void> {
    t.controller.setContainerSize(800, 340);
    t.controller.setFocused(focused);
    await t.open();
    t.controller.setVisible(true);
  }

  async function started(t: Rig, size = PTY): Promise<void> {
    t.stream().emit(startedEvent(cursor(7, 1, 0), size));
    await Promise.resolve();
  }

  const claims = (t: Rig) => t.ops().filter((op) => op === 'resize' || op === 'requestOwnership');

  it('the cause: the instance is created at the size `started` names, and only the claim resizes it', async () => {
    const t = rig();
    await attaching(t, { focused: true });
    expect(t.stream().commands('attach')[0]).toMatchObject({ options: FIT });
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 1, null));
    // The claim goes at the first `ownership`, before `started`.
    expect(t.stream().commands('resize')).toEqual([
      { op: 'resize', attachment: '7', size: FIT, ownershipGeneration: '1' },
    ]);
    expect(t.stream().commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '7', ifVacant: '1' },
    ]);
    await started(t);
    const instance = t.fake.instances[0]!;
    expect(instance.size).toEqual(PTY);
    expect(t.controller.getView()).toMatchObject({ ptySize: PTY, held: true });
    // The first paint, at the old size, is written unseen.
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'first paint'));
    instance.completeAll();
    expect(t.controller.getView().held).toBe(true);
    t.stream().emit(ownershipEvent(7, 2, 7));
    expect(t.controller.getView().held).toBe(true);
    t.stream().emit(resizedEvent(cursor(7, 1, 2), FIT.cols, FIT.rows));
    expect(instance.resizes).toEqual([FIT]);
    // At the fit size, but the redraw for it isn't written yet.
    expect(t.controller.getView().held).toBe(true);
    t.stream().emit(dataEvent(cursor(7, 1, 3), 'redraw'));
    expect(t.controller.getView().held).toBe(true);
    instance.completeAll();
    expect(t.controller.getView()).toMatchObject({ ptySize: FIT, held: false, letterboxed: false });
  });

  it("a choice on a terminal another viewer owns takes input at the first ownership: resize, then request_ownership with no if_vacant", async () => {
    const t = rig();
    await attaching(t);
    t.controller.requestFocus(new FocusRequest());
    t.stream().emit(attachedEvent(1, 7));
    expect(claims(t)).toEqual([]);
    t.stream().emit(ownershipEvent(7, 4, 9));
    expect(claims(t)).toEqual(['resize', 'requestOwnership']);
    expect(t.stream().commands('resize')).toEqual([
      { op: 'resize', attachment: '7', size: FIT, ownershipGeneration: '4' },
    ]);
    expect(t.stream().commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '7', ifVacant: null },
    ]);
    await started(t);
    const instance = t.fake.instances[0]!;
    expect(instance.focused).toBe(true);
    expect(t.controller.getView().held).toBe(true);
    t.stream().emit(ownershipEvent(7, 5, 7));
    t.stream().emit(resizedEvent(cursor(7, 1, 1), FIT.cols, FIT.rows));
    t.stream().emit(dataEvent(cursor(7, 1, 2), 'redraw'));
    instance.completeAll();
    expect(t.controller.getView()).toMatchObject({ held: false, ownership: 'self' });
    // Used up: a later owner change takes nothing back.
    t.stream().emit(ownershipEvent(7, 6, 9));
    expect(claims(t)).toEqual(['resize', 'requestOwnership']);
  });

  it('a choice whose ownership comes after started takes input once the instance took the focus', async () => {
    const t = rig();
    await attaching(t);
    t.controller.requestFocus(new FocusRequest());
    t.stream().emit(attachedEvent(1, 7));
    await started(t);
    expect(t.fake.instances[0]?.focused).toBe(true);
    expect(t.controller.getView().held).toBe(true);
    t.stream().emit(ownershipEvent(7, 4, 9));
    expect(t.stream().commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '7', ifVacant: null },
    ]);
    expect(t.controller.getView().held).toBe(true);
  });

  it('a choice on a live panel that another viewer owns takes input at once, after the focus', async () => {
    const t = rig();
    await goLiveWithOwner(t, 9, 4);
    t.controller.setContainerSize(800, 340);
    t.controller.requestFocus(new FocusRequest());
    expect(t.ops().filter((op) => op === 'focus' || op === 'resize' || op === 'requestOwnership')).toEqual([
      'focus',
      'resize',
      'requestOwnership',
    ]);
    expect(t.stream().commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '7', ifVacant: null },
    ]);
  });

  it('a choice on a terminal this panel already owns sends neither resize nor request_ownership', async () => {
    const t = rig();
    await goLiveWithOwner(t, 7, 4);
    t.controller.setContainerSize(800, 340);
    t.controller.requestFocus(new FocusRequest());
    expect(t.fake.instances[0]?.focused).toBe(true);
    expect(claims(t)).toEqual([]);
  });

  it('a choice on a terminal with no owner leaves it to the conditional claim', async () => {
    const unfocused = rig();
    await attaching(unfocused);
    unfocused.controller.requestFocus(new FocusRequest());
    unfocused.stream().emit(attachedEvent(1, 7));
    unfocused.stream().emit(ownershipEvent(7, 4, null));
    expect(claims(unfocused)).toEqual([]);

    const focused = rig();
    await attaching(focused, { focused: true });
    focused.controller.requestFocus(new FocusRequest());
    focused.stream().emit(attachedEvent(1, 7));
    focused.stream().emit(ownershipEvent(7, 4, null));
    expect(focused.stream().commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '7', ifVacant: '4' },
    ]);
  });

  it('without a choice a terminal another viewer owns is left alone and shown at once, letterboxed', async () => {
    const t = rig();
    await attaching(t, { focused: true });
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 4, 9));
    await started(t);
    expect(claims(t)).toEqual([]);
    expect(t.controller.getView()).toMatchObject({ held: false, letterboxed: true, ptySize: PTY });
  });

  it('a held instance is revealed after the cap with no resized', async () => {
    const t = rig();
    await attaching(t, { focused: true });
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 1, null));
    await started(t);
    expect(t.controller.getView().held).toBe(true);
    vi.advanceTimersByTime(REVEAL_CAP_MS - 1);
    expect(t.controller.getView().held).toBe(true);
    vi.advanceTimersByTime(1);
    expect(t.controller.getView()).toMatchObject({ held: false, ptySize: PTY });
  });

  it('a claim another viewer overtakes reveals at once, letterboxed at its size', async () => {
    const t = rig();
    await attaching(t, { focused: true });
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 1, null));
    await started(t);
    expect(t.controller.getView().held).toBe(true);
    t.stream().emit(ownershipEvent(7, 2, 9));
    expect(t.controller.getView()).toMatchObject({ held: false, letterboxed: true });
  });

  it('a PTY already at the fit size is revealed once output after the grant is written', async () => {
    const t = rig();
    await attaching(t, { focused: true });
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 1, null));
    await started(t, FIT);
    t.stream().emit(ownershipEvent(7, 2, 7));
    expect(t.controller.getView().held).toBe(true);
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'first paint'));
    t.fake.instances[0]!.completeAll();
    expect(t.controller.getView().held).toBe(false);
  });

  it('a PTY already at the fit size does not count a paint written before the grant', async () => {
    const t = rig();
    await attaching(t, { focused: true });
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 1, null));
    await started(t, FIT);
    const instance = t.fake.instances[0]!;
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'first paint'));
    instance.completeAll();
    t.stream().emit(ownershipEvent(7, 2, 7));
    expect(t.controller.getView().held).toBe(true);
    t.stream().emit(dataEvent(cursor(7, 1, 2), 'after the grant'));
    instance.completeAll();
    expect(t.controller.getView().held).toBe(false);
  });

  it('with no output after the grant, a PTY already at the fit size is revealed at the cap', async () => {
    const t = rig();
    await attaching(t, { focused: true });
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 1, null));
    await started(t, FIT);
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'first paint'));
    t.fake.instances[0]!.completeAll();
    t.stream().emit(ownershipEvent(7, 2, 7));
    vi.advanceTimersByTime(REVEAL_CAP_MS - 1);
    expect(t.controller.getView().held).toBe(true);
    vi.advanceTimersByTime(1);
    expect(t.controller.getView().held).toBe(false);
  });

  it("a gap before the show's first started: the replacement attach's instance is never held", async () => {
    const t = rig();
    await attaching(t, { focused: true });
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(gapEvent(7, null));
    expect(t.stream().commands('attach')).toHaveLength(2);
    t.stream().emit(attachedEvent(2, 8));
    t.stream().emit(ownershipEvent(8, 1, null));
    expect(t.stream().commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '8', ifVacant: '1' },
    ]);
    t.stream().emit(startedEvent(cursor(8, 1, 0), PTY));
    await Promise.resolve();
    expect(t.fake.instances).toHaveLength(1);
    expect(t.controller.getView().held).toBe(false);
  });

  it("a drop and reconnect before the show's first started: the reconnect's instance is never held", async () => {
    const t = rig();
    await attaching(t, { focused: true });
    t.stream().emit(attachedEvent(1, 7));
    t.port.setConnected(HOST_ID, false);
    t.port.setConnected(HOST_ID, true);
    expect(t.stream().commands('attach')).toHaveLength(2);
    t.stream().emit(attachedEvent(2, 8));
    t.stream().emit(ownershipEvent(8, 1, null));
    expect(t.stream().commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '8', ifVacant: '1' },
    ]);
    t.stream().emit(startedEvent(cursor(8, 1, 0), PTY));
    await Promise.resolve();
    expect(t.fake.instances).toHaveLength(1);
    expect(t.controller.getView().held).toBe(false);
  });

  it('a show whose stream connects only later still holds its own first instance', async () => {
    const t = rig();
    t.port.setConnected(HOST_ID, false);
    await attaching(t, { focused: true });
    expect(t.stream().commands('attach')).toHaveLength(0);
    t.port.setConnected(HOST_ID, true);
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 1, null));
    await started(t);
    expect(t.controller.getView().held).toBe(true);
  });

  it('a request that took the focus keeps its choice when the panel is no longer handed it', async () => {
    const t = rig();
    await attaching(t);
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    t.stream().emit(attachedEvent(1, 7));
    await started(t);
    expect(request.tookFocus).toBe(true);
    t.controller.releaseFocusRequest(request);
    t.stream().emit(ownershipEvent(7, 4, 9));
    expect(t.stream().commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '7', ifVacant: null },
    ]);
  });

  it('a request released before it took the focus is withdrawn: no input', async () => {
    const t = rig();
    await attaching(t);
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    t.stream().emit(attachedEvent(1, 7));
    t.controller.releaseFocusRequest(request);
    expect(request.pending).toBe(false);
    t.stream().emit(ownershipEvent(7, 4, 9));
    await started(t);
    expect(t.fake.instances[0]?.focused).toBe(false);
    expect(claims(t)).toEqual([]);
  });

  it('a request that took the focus still ends with a hide', async () => {
    const t = rig();
    await attaching(t);
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    t.stream().emit(attachedEvent(1, 7));
    await started(t);
    t.controller.releaseFocusRequest(request);
    t.controller.setVisible(false);
    t.controller.setVisible(true);
    t.stream().emit(gapEvent(7, null));
    t.stream().emit(attachedEvent(2, 8));
    t.stream().emit(ownershipEvent(8, 4, 9));
    expect(claims(t)).toEqual([]);
  });

  it('a rebuilt instance is never held', async () => {
    const t = rig();
    await attaching(t, { focused: true });
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 1, 9));
    await started(t);
    expect(t.controller.getView().held).toBe(false);
    t.stream().emit(startedEvent(cursor(7, 2, 0), PTY));
    await Promise.resolve();
    expect(t.fake.instances).toHaveLength(2);
    expect(t.controller.getView().held).toBe(false);
  });

  it('a request that lapsed before the first ownership takes no input', async () => {
    const t = rig();
    await attaching(t);
    t.controller.requestFocus(new FocusRequest());
    document.body.dispatchEvent(new Event('pointerdown', { bubbles: true }));
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 4, 9));
    expect(claims(t)).toEqual([]);
  });

  it('a request that no longer stands by the newest events takes no input', async () => {
    const t = rig();
    await attaching(t);
    let stands = true;
    t.controller.requestFocus(new FocusRequest(undefined, () => stands));
    t.stream().emit(attachedEvent(1, 7));
    stands = false;
    t.stream().emit(ownershipEvent(7, 4, 9));
    expect(claims(t)).toEqual([]);
  });

  it('a request that found the focus elsewhere takes no input', async () => {
    const t = rig();
    await attaching(t);
    t.controller.requestFocus(new FocusRequest());
    t.stream().emit(attachedEvent(1, 7));
    windowFocused = false;
    await started(t);
    expect(t.fake.instances[0]?.focused).toBe(false);
    t.stream().emit(ownershipEvent(7, 4, 9));
    expect(claims(t)).toEqual([]);
  });

  it('a gap before the first started retires the choice: the automatic reattach takes no input', async () => {
    const t = rig();
    await attaching(t);
    t.controller.requestFocus(new FocusRequest());
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(gapEvent(7, null));
    t.stream().emit(attachedEvent(2, 8));
    t.stream().emit(ownershipEvent(8, 4, 9));
    expect(claims(t)).toEqual([]);
  });

  it('a reconnect takes no input', async () => {
    const t = rig();
    await attaching(t);
    t.controller.requestFocus(new FocusRequest());
    t.port.setConnected(HOST_ID, false);
    t.port.setConnected(HOST_ID, true);
    t.stream().emit(attachedEvent(2, 7));
    t.stream().emit(ownershipEvent(7, 4, 9));
    expect(claims(t)).toEqual([]);
  });

  it('dropFocusRequest withdraws the choice', async () => {
    const t = rig();
    await attaching(t);
    const request = new FocusRequest();
    t.controller.requestFocus(request);
    t.controller.dropFocusRequest(request);
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 4, 9));
    expect(claims(t)).toEqual([]);
  });
});

describe('terminalController resize', () => {
  it('a container resize never resizes the instance', async () => {
    const t = rig();
    await t.goLive();
    t.controller.setContainerSize(1000, 500);
    vi.advanceTimersByTime(500);
    expect(t.fake.instances[0]?.resizes).toEqual([]);
    expect(t.stream().commands('resize')).toEqual([]);
  });

  it('resized is applied only after earlier writes complete', async () => {
    const t = rig();
    await t.goLive();
    const adapter = t.fake.instances[0];
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'one'));
    t.stream().emit(resizedEvent(cursor(7, 1, 2), 100, 30));
    expect(adapter?.resizes).toEqual([]);
    adapter?.completeWrite();
    expect(adapter?.resizes).toEqual([{ cols: 100, rows: 30 }]);
    expect(t.controller.getView().ptySize).toEqual({ cols: 100, rows: 30 });
    vi.advanceTimersByTime(16);
    expect(t.acks()).toEqual(['1:0', '1:2']);
  });
});

describe('terminalController status and lifetime', () => {
  it('an attach error shows its code', async () => {
    const t = rig();
    await t.open();
    t.controller.setVisible(true);
    t.stream().emit(errorEvent({ code: 'unknown_terminal', request: 1 }));
    expect(t.controller.getView()).toMatchObject({
      phase: 'ended',
      status: { kind: 'error', code: 'unknown_terminal' },
    });
  });

  it('resynced shows output skipped', async () => {
    const t = rig();
    await t.goLive();
    expect(t.controller.getView().outputSkipped).toBe(false);
    t.stream().emit(resyncedEvent(cursor(7, 1, 1)));
    expect(t.controller.getView().outputSkipped).toBe(true);
  });

  it('inexact fidelity and unordered resizes are shown', async () => {
    const t = rig();
    await t.goLive({ fidelity: 'inexact', orderedResizes: false });
    expect(t.controller.getView()).toMatchObject({ fidelity: 'inexact', unorderedResizes: true });
  });

  it('only a visible panel holds an instance', async () => {
    const t = rig();
    await t.open();
    expect(t.fake.instances).toHaveLength(0);
    t.controller.setVisible(true);
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(startedEvent(cursor(7, 1, 0)));
    await Promise.resolve();
    expect(t.fake.instances.filter((instance) => !instance.disposed)).toHaveLength(1);
    t.controller.setVisible(false);
    expect(t.fake.instances.filter((instance) => !instance.disposed)).toHaveLength(0);
    expect(t.controller.getView().hasInstance).toBe(false);
  });

  it('events delivered before openStream resolves are handled in order', async () => {
    const t = rig();
    t.port.onOpen = (stream) => stream.emit(connectionEvent(false));
    const starting = t.controller.start(t.host);
    t.controller.setVisible(true);
    await starting;
    expect(t.ops()).toEqual(['attach']);
    expect(t.controller.getView()).toMatchObject({ phase: 'waiting', connected: false });
  });

  it('notifies listeners only when the view changes and keeps the snapshot stable', async () => {
    const t = rig();
    await t.open();
    const listener = vi.fn();
    t.controller.subscribe(listener);
    const before = t.controller.getView();
    t.port.setConnected(HOST_ID, true);
    expect(listener).not.toHaveBeenCalled();
    expect(t.controller.getView()).toBe(before);
    t.controller.setVisible(true);
    expect(listener).toHaveBeenCalled();
    expect(t.controller.getView()).not.toBe(before);
  });
});

/** Goes live, applies data up to `seq`, drops the connection and brings it back, which resumes. */
async function resumeAfterDrop(t: Rig, seq = 1): Promise<void> {
  await t.goLive();
  for (let n = 1; n <= seq; n++) t.stream().emit(dataEvent(cursor(7, 1, n), `d${n}`));
  t.fake.instances[0]?.completeAll();
  t.port.setConnected(HOST_ID, false);
  t.port.setConnected(HOST_ID, true);
}

describe('terminalController resume', () => {
  it('resumes from the last applied cursor after a drop', async () => {
    const t = rig();
    await resumeAfterDrop(t, 2);
    expect(t.stream().commands('resume')).toEqual([{ op: 'resume', cursor: cursor(7, 1, 2), instance: null }]);
    expect(t.stream().commands('attach')).toHaveLength(1);
    expect(t.controller.getView()).toMatchObject({ phase: 'resuming', hasInstance: true, stale: false });
    t.stream().emit(resumedEvent(2, 7, null));
    expect(t.controller.getView().phase).toBe('live');
    expect(t.fake.instances).toHaveLength(1);
  });

  it('resume waits until the apply queue drains', async () => {
    const t = rig();
    await t.goLive();
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'one'));
    t.stream().emit(dataEvent(cursor(7, 1, 2), 'two'));
    t.port.setConnected(HOST_ID, false);
    t.port.setConnected(HOST_ID, true);
    expect(t.stream().commands('resume')).toEqual([]);
    expect(t.controller.getView().phase).toBe('waiting');
    t.fake.instances[0]?.completeWrite();
    expect(t.stream().commands('resume')).toEqual([]);
    t.fake.instances[0]?.completeWrite();
    expect(t.stream().commands('resume')).toEqual([{ op: 'resume', cursor: cursor(7, 1, 2), instance: null }]);
    expect(t.controller.getView().phase).toBe('resuming');
    expect(t.stream().commands('attach')).toHaveLength(1);
  });

  it('acks replayed events once applied', async () => {
    const t = rig();
    await resumeAfterDrop(t, 1);
    t.stream().emit(resumedEvent(2, 7, cursor(7, 1, 3)));
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'dup'));
    t.stream().emit(dataEvent(cursor(7, 1, 2), 'two'));
    t.stream().emit(dataEvent(cursor(7, 1, 3), 'three'));
    vi.advanceTimersByTime(100);
    expect(t.acks()).toEqual(['1:0']);
    t.fake.instances[0]?.completeAll();
    vi.advanceTimersByTime(16);
    expect(t.acks()).toEqual(['1:0', '1:3']);
    expect(t.fake.instances[0]?.writes.map((write) => new TextDecoder().decode(write.bytes))).toEqual([
      'd1',
      'two',
      'three',
    ]);
  });

  it('a rejected resume waits for the next connection and resumes again', async () => {
    const t = rig();
    await t.goLive();
    t.port.setConnected(HOST_ID, false);
    t.stream().rejectNext('resume', 'not connected');
    t.port.setConnected(HOST_ID, true);
    await flush();
    expect(t.stream().commands('resume')).toHaveLength(1);
    expect(t.controller.getView()).toMatchObject({ phase: 'waiting', connected: false });
    t.port.setConnected(HOST_ID, false);
    t.port.setConnected(HOST_ID, true);
    expect(t.stream().commands('resume')).toHaveLength(2);
    expect(t.controller.getView().phase).toBe('resuming');
    expect(t.stream().commands('attach')).toHaveLength(1);
  });

  it('a resume answered with gap attaches fresh', async () => {
    const t = rig();
    await resumeAfterDrop(t);
    t.stream().emit(gapEvent(7, 2));
    expect(t.stream().commands('attach')).toHaveLength(2);
    expect(t.controller.getView()).toMatchObject({ phase: 'attaching', stale: true, hasInstance: true });
    expect(t.fake.instances[0]?.disposed).toBe(false);
    t.stream().emit(attachedEvent(3, 8));
    t.stream().emit(startedEvent(cursor(8, 1, 0)));
    await Promise.resolve();
    expect(t.controller.getView()).toMatchObject({ phase: 'live', stale: false });
    expect(t.fake.instances[0]?.disposed).toBe(true);
  });

  it('a resume answered with an error attaches fresh', async () => {
    const t = rig();
    await resumeAfterDrop(t);
    t.stream().emit(errorEvent({ code: 'unknown_attachment', request: 2 }));
    expect(t.stream().commands('attach')).toHaveLength(2);
    expect(t.controller.getView()).toMatchObject({ phase: 'attaching', stale: true, status: null });
  });

  it('a reply with nothing outstanding is ignored', async () => {
    const t = rig();
    await t.goLive();
    t.stream().emit(resumedEvent(5, 7, null));
    t.stream().emit(gapEvent(7, 6));
    t.stream().emit(errorEvent({ code: 'unknown_attachment', request: 7 }));
    expect(t.controller.getView()).toMatchObject({ phase: 'live', hasInstance: true });
    expect(t.stream().commands('attach')).toHaveLength(1);
    t.port.setConnected(HOST_ID, false);
    t.port.setConnected(HOST_ID, true);
    t.stream().emit(resumedEvent(8, 7, null));
    t.stream().emit(gapEvent(7, 9));
    expect(t.controller.getView().phase).toBe('live');
    expect(t.stream().commands('attach')).toHaveLength(1);
  });

  it('request ids that differ from the panel count still answer the outstanding request', async () => {
    const t = rig();
    await t.open();
    t.controller.setVisible(true);
    t.stream().emit(attachedEvent(17, 7));
    t.stream().emit(startedEvent(cursor(7, 1, 0)));
    await Promise.resolve();
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'one'));
    t.fake.instances[0]?.completeAll();
    t.port.setConnected(HOST_ID, false);
    t.port.setConnected(HOST_ID, true);
    expect(t.controller.getView().phase).toBe('resuming');
    t.stream().emit(resumedEvent(42, 7, null));
    expect(t.controller.getView().phase).toBe('live');
    expect(t.stream().commands('attach')).toHaveLength(1);
  });

  it('a resume rejected for another reason attaches fresh', async () => {
    const t = rig();
    await t.goLive();
    t.port.setConnected(HOST_ID, false);
    t.stream().rejectNext('resume', 'boom');
    t.port.setConnected(HOST_ID, true);
    await flush();
    expect(t.stream().commands('resume')).toHaveLength(1);
    expect(t.stream().commands('attach')).toHaveLength(2);
    expect(t.controller.getView()).toMatchObject({ phase: 'attaching', stale: true, hasInstance: true });
  });

  it('hide while resuming detaches once resumed names the attachment', async () => {
    const t = rig();
    await resumeAfterDrop(t);
    t.controller.setVisible(false);
    expect(t.stream().commands('detach')).toEqual([]);
    expect(t.controller.getView()).toMatchObject({ phase: 'detaching', hasInstance: false });
    expect(t.fake.instances[0]?.disposed).toBe(true);
    t.stream().emit(resumedEvent(2, 7, null));
    expect(t.stream().commands('detach')).toEqual([{ op: 'detach', attachment: '7' }]);
  });

  it('hide while resuming finishes on gap{request} without detaching, and a later show attaches', async () => {
    const t = rig();
    await resumeAfterDrop(t);
    t.controller.setVisible(false);
    t.stream().emit(gapEvent(7, 2));
    expect(t.controller.getView().phase).toBe('hidden');
    expect(t.stream().commands('detach')).toEqual([]);
    t.controller.setVisible(true);
    expect(t.stream().commands('attach')).toHaveLength(2);
    expect(t.controller.getView().phase).toBe('attaching');
  });

  it('isReplay holds through replay_through and clears once it is applied', () => {
    const machine = new AttachmentMachine(TERM);
    const events = [attachedEvent(1, 7), startedEvent(cursor(7, 1, 0))];
    machine.handle({ kind: 'show' });
    machine.handle({ kind: 'event', event: connectionEvent(true) });
    for (const event of events) machine.handle({ kind: 'event', event });
    machine.handle({ kind: 'applied', cursor: cursor(7, 1, 0) });
    machine.handle({ kind: 'event', event: connectionEvent(false) });
    machine.handle({ kind: 'event', event: connectionEvent(true) });
    expect(machine.view().phase).toBe('resuming');
    expect(machine.isReplay(cursor(7, 1, 1))).toBe(false);
    machine.handle({ kind: 'event', event: resumedEvent(2, 7, cursor(7, 1, 2)) });
    expect(machine.isReplay(cursor(7, 1, 2))).toBe(true);
    expect(machine.isReplay(cursor(7, 1, 3))).toBe(false);
    for (const seq of [1, 2]) {
      machine.handle({ kind: 'event', event: dataEvent(cursor(7, 1, seq), 'x') });
      machine.handle({ kind: 'applied', cursor: cursor(7, 1, seq) });
    }
    expect(machine.isReplay(cursor(7, 1, 2))).toBe(false);
  });
});

describe('terminalController end states', () => {
  it('closed exited shows exited and keeps the screen', async () => {
    const t = rig();
    await t.goLive();
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'one'));
    t.fake.instances[0]?.completeAll();
    t.stream().emit(closedEvent(cursor(7, 1, 2), 'exited'));
    expect(t.acks()).toEqual(['1:0', '1:2']);
    vi.advanceTimersByTime(100);
    expect(t.acks()).toEqual(['1:0', '1:2']);
    expect(t.controller.getView()).toMatchObject({
      phase: 'ended',
      status: { kind: 'exited' },
      hasInstance: true,
      canReattach: false,
    });
    expect(t.fake.instances[0]?.disposed).toBe(false);
  });

  it('closed detached outside detaching ends with closed status and is acked', async () => {
    const t = rig();
    await t.goLive();
    t.stream().emit(closedEvent(cursor(7, 1, 1), 'detached'));
    expect(t.acks()).toEqual(['1:0', '1:1']);
    expect(t.controller.getView()).toMatchObject({ phase: 'ended', status: { kind: 'closed' } });
    expect(t.stream().commands('detach')).toEqual([]);
  });

  it('lost shows lost with reattach and never retries on its own', async () => {
    const t = rig();
    await t.goLive();
    t.stream().emit(lostEvent(cursor(7, 1, 1)));
    expect(t.acks()).toEqual(['1:0', '1:1']);
    expect(t.controller.getView()).toMatchObject({
      phase: 'ended',
      status: { kind: 'lost' },
      canReattach: true,
    });
    vi.advanceTimersByTime(10_000);
    t.port.setConnected(HOST_ID, false);
    t.port.setConnected(HOST_ID, true);
    await flush();
    expect(t.stream().commands('attach')).toHaveLength(1);
    expect(t.stream().commands('resume')).toEqual([]);
    expect(t.controller.getView().phase).toBe('ended');
  });

  it('reattach does nothing after exited or closed', async () => {
    for (const reason of ['exited', 'detached'] as const) {
      const t = rig();
      await t.goLive();
      t.stream().emit(closedEvent(cursor(7, 1, 1), reason));
      const before = t.controller.getView();
      t.controller.reattach();
      expect(t.controller.getView()).toBe(before);
      expect(t.stream().commands('attach')).toHaveLength(1);
    }
  });

  it('reattach after lost attaches fresh with the old screen dimmed', async () => {
    const t = rig();
    await t.goLive();
    t.stream().emit(lostEvent(cursor(7, 1, 1)));
    t.controller.reattach();
    expect(t.stream().commands('attach')).toHaveLength(2);
    expect(t.controller.getView()).toMatchObject({
      phase: 'attaching',
      stale: true,
      hasInstance: true,
      status: null,
    });
    expect(t.fake.instances[0]?.disposed).toBe(false);
    t.stream().emit(attachedEvent(2, 8));
    t.stream().emit(startedEvent(cursor(8, 1, 0)));
    await Promise.resolve();
    expect(t.controller.getView()).toMatchObject({ phase: 'live', stale: false });
    expect(t.fake.instances[0]?.disposed).toBe(true);
  });
});

const decoder = new TextDecoder();

/** Goes live and makes attachment `owner` the owner at `generation`. */
async function goLiveWithOwner(
  t: Rig,
  owner: number | null,
  generation = 1,
  started?: StartedOptions,
): Promise<void> {
  await t.goLive(started);
  t.stream().emit(ownershipEvent(7, generation, owner));
}

describe('terminalController ownership and resize', () => {
  it('the owner sends a debounced resize of floor(container / cell) with its generation', async () => {
    const t = rig();
    await goLiveWithOwner(t, 7, 3);
    t.controller.setContainerSize(400, 200);
    vi.advanceTimersByTime(50);
    t.controller.setContainerSize(805, 349);
    vi.advanceTimersByTime(99);
    expect(t.stream().commands('resize')).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(t.stream().commands('resize')).toEqual([
      { op: 'resize', attachment: '7', size: { cols: 100, rows: 20 }, ownershipGeneration: '3' },
    ]);
    expect(t.fake.instances[0]?.resizes).toEqual([]);
  });

  it('the owner sends no resize when the fit equals the PTY size', async () => {
    const t = rig();
    await goLiveWithOwner(t, 7, 1, { cols: 100, rows: 20 });
    t.controller.setContainerSize(800, 340);
    vi.advanceTimersByTime(500);
    expect(t.stream().commands('resize')).toEqual([]);
  });

  it('a non-owner never sends resize and its view is letterboxed', async () => {
    const t = rig();
    await goLiveWithOwner(t, 8);
    t.controller.setContainerSize(800, 340);
    vi.advanceTimersByTime(500);
    expect(t.stream().commands('resize')).toEqual([]);
    expect(t.controller.getView()).toMatchObject({ ownership: 'other', letterboxed: true });
    t.stream().emit(ownershipEvent(7, 2, null));
    t.controller.setContainerSize(900, 340);
    vi.advanceTimersByTime(500);
    expect(t.stream().commands('resize')).toEqual([]);
    expect(t.controller.getView()).toMatchObject({ ownership: 'none', letterboxed: true });
  });

  it('show sends nothing about ownership', async () => {
    const t = rig();
    await t.goLive();
    vi.advanceTimersByTime(500);
    expect(t.ops().filter((op) => op !== 'attach' && op !== 'ack')).toEqual([]);
    expect(t.controller.getView().ownership).toBe('unknown');
  });

  it('dom focus sends focus for the owner and for a non-owner', async () => {
    const t = rig();
    await goLiveWithOwner(t, 7);
    t.fake.instances[0]?.emitFocus();
    expect(t.stream().commands('focus')).toHaveLength(1);
    t.stream().emit(ownershipEvent(7, 2, 8));
    t.fake.instances[0]?.emitFocus();
    expect(t.stream().commands('focus')).toEqual([
      { op: 'focus', attachment: '7' },
      { op: 'focus', attachment: '7' },
    ]);
  });

  it('non-owner typing sends input and never request_ownership', async () => {
    const t = rig();
    await goLiveWithOwner(t, 8);
    t.fake.instances[0]?.emitInput('ls');
    const inputs = t.stream().commands('input');
    expect(inputs).toHaveLength(1);
    expect(inputs[0]).toMatchObject({ op: 'input', attachment: '7' });
    expect(inputs[0]?.op === 'input' && decoder.decode(inputs[0].bytes)).toBe('ls');
    expect(t.stream().commands('requestOwnership')).toEqual([]);
  });

  it('the owner sends focus reports as automatic replies, never as input (#293)', async () => {
    const t = rig();
    await goLiveWithOwner(t, 7, 3);
    t.fake.instances[0]?.emitFocusReport('\x1b[I');
    t.fake.instances[0]?.emitFocusReport('\x1b[O');
    const replies = t.stream().commands('automaticReply');
    expect(replies).toMatchObject([
      { op: 'automaticReply', attachment: '7', epoch: '1', ownershipGeneration: '3' },
      { op: 'automaticReply', attachment: '7', epoch: '1', ownershipGeneration: '3' },
    ]);
    expect(replies.map((reply) => reply.op === 'automaticReply' && decoder.decode(reply.bytes))).toEqual([
      '\x1b[I',
      '\x1b[O',
    ]);
    expect(t.stream().commands('input')).toEqual([]);
  });

  it('a non-owner drops focus reports', async () => {
    const t = rig();
    await goLiveWithOwner(t, 8);
    t.fake.instances[0]?.emitFocusReport('\x1b[I');
    t.fake.instances[0]?.emitFocusReport('\x1b[O');
    expect(t.stream().commands('input')).toEqual([]);
    expect(t.stream().commands('automaticReply')).toEqual([]);
    expect(t.stream().commands('requestOwnership')).toEqual([]);
  });

  it("a non-owner's mouse motion sends nothing; its click and wheel are input (#293)", async () => {
    const t = rig();
    await goLiveWithOwner(t, 8);
    t.fake.instances[0]?.emitMouseMotion('\x1b[<35;5;3M');
    t.fake.instances[0]?.emitMouseMotion('\x1b[MC%#');
    expect(t.stream().commands('input')).toEqual([]);
    expect(t.stream().commands('requestOwnership')).toEqual([]);
    t.fake.instances[0]?.emitInput('\x1b[<0;5;3M');
    t.fake.instances[0]?.emitInput('\x1b[<64;5;3M');
    expect(
      t.stream().commands('input').map((command) => command.op === 'input' && decoder.decode(command.bytes)),
    ).toEqual(['\x1b[<0;5;3M', '\x1b[<64;5;3M']);
  });

  it("the owner's mouse motion goes as an automatic reply, never as input (#293)", async () => {
    const t = rig();
    await goLiveWithOwner(t, 7, 3);
    t.fake.instances[0]?.emitMouseMotion('\x1b[<35;5;3M');
    const replies = t.stream().commands('automaticReply');
    expect(replies).toMatchObject([
      { op: 'automaticReply', attachment: '7', epoch: '1', ownershipGeneration: '3' },
    ]);
    expect(replies[0]?.op === 'automaticReply' && decoder.decode(replies[0].bytes)).toBe('\x1b[<35;5;3M');
    expect(t.stream().commands('input')).toEqual([]);
  });

  it('take input sends request_ownership', async () => {
    const t = rig();
    await goLiveWithOwner(t, 8);
    expect(t.controller.getView().canTakeInput).toBe(true);
    t.controller.takeInput();
    expect(t.stream().commands('requestOwnership')).toEqual([
      { op: 'requestOwnership', attachment: '7', ifVacant: null },
    ]);
    t.stream().emit(ownershipEvent(7, 2, 7));
    expect(t.controller.getView().canTakeInput).toBe(false);
    t.controller.takeInput();
    expect(t.stream().commands('requestOwnership')).toHaveLength(1);
  });

  it("the owner mark follows the daemon's ownership events", async () => {
    const t = rig();
    await t.goLive();
    expect(t.controller.getView()).toMatchObject({ ownership: 'unknown', letterboxed: true });
    t.stream().emit(ownershipEvent(7, 1, null));
    expect(t.controller.getView().ownership).toBe('none');
    t.stream().emit(ownershipEvent(7, 2, 8));
    expect(t.controller.getView().ownership).toBe('other');
    t.stream().emit(ownershipEvent(7, 3, 7));
    expect(t.controller.getView()).toMatchObject({ ownership: 'self', letterboxed: false });
    t.stream().emit(ownershipEvent(9, 4, null));
    expect(t.controller.getView().ownership).toBe('self');
    t.port.setConnected(HOST_ID, false);
    expect(t.controller.getView()).toMatchObject({ ownership: 'unknown', letterboxed: true });
  });

  it('stale_generation is not a failure; the owner re-sends after the next ownership', async () => {
    const t = rig();
    await goLiveWithOwner(t, 7, 1);
    t.controller.setContainerSize(805, 349);
    vi.advanceTimersByTime(100);
    expect(t.stream().commands('resize')).toHaveLength(1);
    t.stream().emit(errorEvent({ code: 'stale_generation', attachment: 7 }));
    t.stream().emit(errorEvent({ code: 'unknown_attachment', attachment: 7 }));
    expect(t.controller.getView().status).toBeNull();
    vi.advanceTimersByTime(500);
    expect(t.stream().commands('resize')).toHaveLength(1);
    t.stream().emit(ownershipEvent(7, 2, 7));
    vi.advanceTimersByTime(100);
    expect(t.stream().commands('resize')).toEqual([
      { op: 'resize', attachment: '7', size: { cols: 100, rows: 20 }, ownershipGeneration: '1' },
      { op: 'resize', attachment: '7', size: { cols: 100, rows: 20 }, ownershipGeneration: '2' },
    ]);
  });

  it('another attachment error sets a status that the next ownership clears', async () => {
    const t = rig();
    await goLiveWithOwner(t, 8);
    t.stream().emit(errorEvent({ code: 'bad_input', attachment: 9 }));
    expect(t.controller.getView().status).toBeNull();
    t.stream().emit(errorEvent({ code: 'bad_input', attachment: 7 }));
    expect(t.controller.getView().status).toEqual({ kind: 'error', code: 'bad_input' });
    t.stream().emit(ownershipEvent(7, 2, 8));
    expect(t.controller.getView().status).toBeNull();
  });

  it('an applied started starts the owner resize timer', () => {
    const machine = new AttachmentMachine(TERM);
    const timerStarts = (effects: ReturnType<AttachmentMachine['handle']>): number =>
      effects.filter((effect) => effect.kind === 'startTimer' && effect.timer === 'resize').length;
    machine.handle({ kind: 'show' });
    machine.handle({ kind: 'event', event: connectionEvent(true) });
    machine.handle({ kind: 'event', event: attachedEvent(1, 7) });
    expect(timerStarts(machine.handle({ kind: 'event', event: ownershipEvent(7, 1, 7) }))).toBe(0);
    machine.handle({ kind: 'event', event: startedEvent(cursor(7, 1, 0)) });
    expect(machine.view().phase).toBe('live');
    expect(timerStarts(machine.handle({ kind: 'applied', cursor: cursor(7, 1, 0) }))).toBe(1);
  });
});

describe('terminalController display facts', () => {
  const cellOf = (width: number, height: number) => displayFrom(displayColours(DEFAULT_LOOK.terminal), { width, height });

  it('attach options carry the display from the theme and measured cell', () => {
    const machine = new AttachmentMachine(TERM);
    machine.handle({ kind: 'cellSize', cell: { width: 9.4, height: 18.2 } });
    machine.handle({ kind: 'containerSize', width: 940, height: 364 });
    machine.handle({ kind: 'event', event: connectionEvent(true) });
    const effects = machine.handle({ kind: 'show' });
    expect(effects).toContainEqual({
      kind: 'attach',
      terminal: TERM,
      options: {
        cols: 100,
        rows: 20,
        display: cellOf(9, 18),
        observe: false,
        history: TERMINAL_HISTORY_LINES,
      },
      instance: null,
    });
  });

  it('a cell size change sends one debounced set_display', async () => {
    const t = rig();
    await t.goLive();
    const adapter = t.fake.instances[0];
    adapter?.emitCellSize({ width: 9, height: 18 });
    vi.advanceTimersByTime(100);
    adapter?.emitCellSize({ width: 10, height: 18 });
    vi.advanceTimersByTime(249);
    expect(t.stream().commands('setDisplay')).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(t.stream().commands('setDisplay')).toEqual([
      { op: 'setDisplay', attachment: '7', display: cellOf(10, 18) },
    ]);
    vi.advanceTimersByTime(1000);
    expect(t.stream().commands('setDisplay')).toHaveLength(1);
  });

  it('a late font converges the cell, display facts and owner fit with the container held fixed', async () => {
    const t = rig();
    await goLiveWithOwner(t, 7, 2);
    const adapter = t.fake.instances[0];
    t.controller.setContainerSize(800, 330);
    adapter?.emitCellSize({ width: 8, height: 15 });
    vi.advanceTimersByTime(250);
    expect(t.stream().commands('resize')).toEqual([
      { op: 'resize', attachment: '7', size: { cols: 100, rows: 22 }, ownershipGeneration: '2' },
    ]);
    expect(t.stream().commands('setDisplay')).toEqual([
      { op: 'setDisplay', attachment: '7', display: cellOf(8, 15) },
    ]);
    expect(adapter?.resizes).toEqual([]);

    adapter?.emitCellSize({ width: 8, height: 17 });
    vi.advanceTimersByTime(250);
    expect(t.stream().commands('resize')).toEqual([
      { op: 'resize', attachment: '7', size: { cols: 100, rows: 22 }, ownershipGeneration: '2' },
      { op: 'resize', attachment: '7', size: { cols: 100, rows: 19 }, ownershipGeneration: '2' },
    ]);
    expect(t.stream().commands('setDisplay')).toEqual([
      { op: 'setDisplay', attachment: '7', display: cellOf(8, 15) },
      { op: 'setDisplay', attachment: '7', display: cellOf(8, 17) },
    ]);
    expect(adapter?.resizes).toEqual([]);
  });

  it('set_display is never sent while not attached', async () => {
    const machine = new AttachmentMachine(TERM);
    const sentDisplay = (effects: ReturnType<AttachmentMachine['handle']>): boolean =>
      effects.some((effect) => effect.kind === 'setDisplay');
    machine.handle({ kind: 'show' });
    machine.handle({ kind: 'cellSize', cell: { width: 9, height: 18 } });
    expect(machine.view().phase).toBe('waiting');
    expect(sentDisplay(machine.handle({ kind: 'timer', timer: 'display' }))).toBe(false);
    machine.handle({ kind: 'event', event: connectionEvent(true) });
    expect(machine.view().phase).toBe('attaching');
    machine.handle({ kind: 'cellSize', cell: { width: 10, height: 18 } });
    expect(sentDisplay(machine.handle({ kind: 'timer', timer: 'display' }))).toBe(false);
    const named = machine.handle({ kind: 'event', event: attachedEvent(1, 7) });
    expect(named).toContainEqual({ kind: 'startTimer', timer: 'display', ms: 250 });
    expect(sentDisplay(machine.handle({ kind: 'timer', timer: 'display' }))).toBe(true);

    const t = rig();
    await t.goLive();
    t.fake.instances[0]?.emitCellSize({ width: 9, height: 18 });
    t.port.setConnected(HOST_ID, false);
    vi.advanceTimersByTime(1000);
    expect(t.stream().commands('setDisplay')).toEqual([]);
    t.controller.setVisible(false);
    vi.advanceTimersByTime(1000);
    expect(t.stream().commands('setDisplay')).toEqual([]);
  });

  it('an unchanged display is not re-sent', async () => {
    const t = rig();
    await t.goLive();
    const adapter = t.fake.instances[0];
    adapter?.emitCellSize({ width: 8, height: 17 });
    adapter?.emitCellSize({ width: 8.2, height: 16.8 });
    vi.advanceTimersByTime(1000);
    expect(t.stream().commands('setDisplay')).toEqual([]);
    adapter?.emitCellSize({ width: 9, height: 17 });
    vi.advanceTimersByTime(250);
    adapter?.emitCellSize({ width: 9.2, height: 17 });
    vi.advanceTimersByTime(1000);
    expect(t.stream().commands('setDisplay')).toHaveLength(1);
  });

  it('a display that changed while disconnected is sent once resumed', async () => {
    const t = rig();
    await t.goLive();
    t.fake.instances[0]?.emitCellSize({ width: 9, height: 18 });
    t.port.setConnected(HOST_ID, false);
    t.port.setConnected(HOST_ID, true);
    t.stream().emit(resumedEvent(2, 7, null));
    vi.advanceTimersByTime(250);
    expect(t.stream().commands('setDisplay')).toEqual([
      { op: 'setDisplay', attachment: '7', display: cellOf(9, 18) },
    ]);
  });
});

describe('terminalController automatic replies', () => {
  const REPLY = '\x1b[1;1R';

  async function liveOwnerWithWrite(t: Rig, owner: number): Promise<void> {
    await goLiveWithOwner(t, owner, 4);
    t.stream().emit(dataEvent(cursor(7, 1, 1), 'query'));
  }

  it('the owner forwards a DECXCPR reply with its epoch and generation', async () => {
    const t = rig();
    await liveOwnerWithWrite(t, 7);
    t.fake.instances[0]?.emitAutomaticReply(REPLY);
    const replies = t.stream().commands('automaticReply');
    expect(replies).toHaveLength(1);
    expect(replies[0]).toMatchObject({
      op: 'automaticReply',
      attachment: '7',
      epoch: '1',
      ownershipGeneration: '4',
    });
    expect(replies[0]?.op === 'automaticReply' && decoder.decode(replies[0].bytes)).toBe(REPLY);
    expect(t.stream().commands('input')).toEqual([]);
  });

  it('a non-owner drops DECXCPR replies', async () => {
    const t = rig();
    await liveOwnerWithWrite(t, 8);
    t.fake.instances[0]?.emitAutomaticReply(REPLY);
    expect(t.stream().commands('automaticReply')).toEqual([]);
    expect(t.stream().commands('input')).toEqual([]);
  });

  it('replies produced while applying replayed events are dropped', async () => {
    const t = rig();
    await resumeAfterDrop(t, 1);
    t.stream().emit(resumedEvent(2, 7, cursor(7, 1, 3)));
    t.stream().emit(ownershipEvent(7, 4, 7));
    t.stream().emit(dataEvent(cursor(7, 1, 2), 'two'));
    t.stream().emit(dataEvent(cursor(7, 1, 3), 'three'));
    t.fake.instances[0]?.emitAutomaticReply(REPLY);
    t.fake.instances[0]?.completeWrite();
    t.fake.instances[0]?.emitAutomaticReply(REPLY);
    expect(t.stream().commands('automaticReply')).toEqual([]);
  });

  it('replies after replay_through are forwarded', async () => {
    const t = rig();
    await resumeAfterDrop(t, 1);
    t.stream().emit(resumedEvent(2, 7, cursor(7, 1, 2)));
    t.stream().emit(ownershipEvent(7, 4, 7));
    t.stream().emit(dataEvent(cursor(7, 1, 2), 'two'));
    t.fake.instances[0]?.completeAll();
    t.stream().emit(dataEvent(cursor(7, 1, 3), 'live'));
    t.fake.instances[0]?.emitAutomaticReply(REPLY);
    expect(t.stream().commands('automaticReply')).toMatchObject([
      { op: 'automaticReply', attachment: '7', epoch: '1', ownershipGeneration: '4' },
    ]);
  });
});

describe('terminalController resize guards (test-verifier)', () => {
  it('ownership moving away during the resize debounce sends no resize', async () => {
    const t = rig();
    await goLiveWithOwner(t, 7, 1);
    t.controller.setContainerSize(805, 349);
    vi.advanceTimersByTime(50);
    t.stream().emit(ownershipEvent(7, 2, 8));
    vi.advanceTimersByTime(500);
    expect(t.controller.getView().ownership).toBe('other');
    expect(t.stream().commands('resize')).toEqual([]);
  });

  it('a resize already sent at this generation and size is not sent again', async () => {
    const t = rig();
    await goLiveWithOwner(t, 7, 1);
    t.controller.setContainerSize(805, 349);
    vi.advanceTimersByTime(100);
    expect(t.stream().commands('resize')).toHaveLength(1);
    // Same fit (100x20) from a different container size; the PTY has not answered with Resized.
    t.controller.setContainerSize(807, 351);
    vi.advanceTimersByTime(500);
    expect(t.stream().commands('resize')).toHaveLength(1);
  });

  it('a fresh attachment forgets the sent resize and sends again at the same generation', async () => {
    const t = rig();
    await goLiveWithOwner(t, 7, 1);
    t.controller.setContainerSize(805, 349);
    vi.advanceTimersByTime(100);
    expect(t.stream().commands('resize')).toHaveLength(1);
    t.stream().emit(gapEvent(7, null));
    expect(t.stream().commands('attach')).toHaveLength(2);
    t.stream().emit(attachedEvent(2, 8));
    t.stream().emit(ownershipEvent(8, 1, 8));
    t.stream().emit(startedEvent(cursor(8, 1, 0)));
    await Promise.resolve();
    vi.advanceTimersByTime(16);
    t.controller.setContainerSize(806, 350);
    vi.advanceTimersByTime(500);
    expect(t.stream().commands('resize')).toEqual([
      { op: 'resize', attachment: '7', size: { cols: 100, rows: 20 }, ownershipGeneration: '1' },
      { op: 'resize', attachment: '8', size: { cols: 100, rows: 20 }, ownershipGeneration: '1' },
    ]);
  });
});

describe('terminalController stream failure', () => {
  it('a refused stream shows the failure and retry opens it', async () => {
    const t = rig();
    t.port.failNextOpen('link down');
    await t.controller.start(t.host);
    t.controller.setVisible(true);
    expect(t.controller.getView()).toMatchObject({
      status: { kind: 'streamFailed', message: 'link down' },
      canRetry: true,
    });
    expect(t.port.streams).toEqual([]);
    t.controller.retryStream();
    await flush();
    expect(t.controller.getView()).toMatchObject({ status: null, canRetry: false });
    expect(t.port.streams).toHaveLength(1);
    expect(t.ops()).toEqual(['attach']);
    t.controller.retryStream();
    await flush();
    expect(t.port.streams).toHaveLength(1);
  });

  it('retry while the stream is opening does nothing', async () => {
    const t = rig();
    t.port.failNextOpen('link down');
    await t.controller.start(t.host);
    t.controller.retryStream();
    t.controller.retryStream();
    await flush();
    expect(t.port.streams).toHaveLength(1);
  });

  it('a stopped controller never retries', async () => {
    const t = rig();
    t.port.failNextOpen('link down');
    await t.controller.start(t.host);
    await t.controller.stop();
    t.controller.retryStream();
    await flush();
    expect(t.port.streams).toEqual([]);
  });

  it('events from a refused attempt are dropped', async () => {
    const t = rig();
    t.port.failNextOpen('link down');
    await t.controller.start(t.host);
    t.controller.setVisible(true);
    const refused = t.port.refusedListeners[0];
    if (refused === undefined) throw new Error('no refused attempt');
    t.controller.retryStream();
    await flush();
    expect(t.controller.getView().connected).toBe(true);
    refused(connectionEvent(false));
    refused(attachedEvent(9, 99));
    await flush();
    expect(t.controller.getView().connected).toBe(true);
    expect(t.controller.getView().phase).toBe('attaching');
  });
});

describe('terminalController claim', () => {
  it('a focused panel on a terminal with no owner stores its fit, then requests input', async () => {
    const t = rig();
    await t.controller.start(t.host);
    t.controller.setContainerSize(800, 340);
    t.controller.setFocused(true);
    t.controller.setVisible(true);
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(startedEvent(cursor(7, 1, 0)));
    await Promise.resolve();
    t.stream().emit(ownershipEvent(7, 3, null));
    expect(t.stream().sent.map((command) => command.op).filter((op) => op !== 'attach')).toEqual([
      'resize',
      'requestOwnership',
    ]);
    expect(t.stream().commands('resize')).toEqual([
      { op: 'resize', attachment: '7', size: { cols: 100, rows: 20 }, ownershipGeneration: '3' },
    ]);
  });
});

describe('terminalController look', () => {
  const paper = resolveLook({
    settings: { version: 1, theme: 'paper' },
    herdr: null,
    systemDark: false,
    isFontAvailable: () => false,
  }).terminal;
  const larger: TerminalLook = { ...DEFAULT_LOOK.terminal, fontSize: DEFAULT_LOOK.terminal.fontSize + 3 };

  it('the first attach carries the constructed look\'s colours', async () => {
    const t = rig(paper);
    await t.controller.start(t.host);
    t.controller.setContainerSize(800, 340);
    t.controller.setVisible(true);
    const attach = t.stream().commands('attach')[0];
    expect(attach?.op === 'attach' ? attach.options.display : null).toEqual(
      displayFrom(displayColours(paper), { width: 8, height: 17 }),
    );
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(startedEvent(cursor(7, 1, 0)));
    await Promise.resolve();
    vi.advanceTimersByTime(16);
    expect(t.fake.instances[0]?.look).toBe(paper);
  });

  it('a look change reaches the live instance without a new attach', async () => {
    const t = rig();
    await t.goLive();
    const adapter = t.fake.instances[0];
    t.controller.setLook(larger);
    expect(adapter?.looks).toEqual([larger]);
    expect(t.fake.log).toContain('applyLook 0');
    expect(t.fake.instances).toHaveLength(1);
    expect(t.stream().commands('attach')).toHaveLength(1);
    t.controller.setLook({ ...larger, theme: { ...larger.theme } });
    expect(adapter?.looks).toHaveLength(1);
  });

  it('after a theme change the display facts carry the new colours', async () => {
    const t = rig();
    await t.goLive();
    t.controller.setLook(paper);
    vi.advanceTimersByTime(249);
    expect(t.stream().commands('setDisplay')).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(t.stream().commands('setDisplay')).toEqual([
      { op: 'setDisplay', attachment: '7', display: displayFrom(displayColours(paper), { width: 8, height: 17 }) },
    ]);
  });

  it('a font change re-measures, then resizes, then resends display facts', async () => {
    const t = rig();
    await goLiveWithOwner(t, 7, 2);
    const adapter = t.fake.instances[0];
    t.controller.setContainerSize(800, 340);
    vi.advanceTimersByTime(100);
    const before = t.stream().commands('resize').length;
    t.controller.setLook(larger);
    adapter?.emitCellSize({ width: 10, height: 20 });
    vi.advanceTimersByTime(99);
    expect(t.stream().commands('resize')).toHaveLength(before);
    vi.advanceTimersByTime(1);
    expect(t.stream().commands('resize').slice(before)).toEqual([
      { op: 'resize', attachment: '7', size: { cols: 80, rows: 17 }, ownershipGeneration: '2' },
    ]);
    expect(t.stream().commands('setDisplay')).toEqual([]);
    vi.advanceTimersByTime(150);
    expect(t.stream().commands('setDisplay')).toEqual([
      { op: 'setDisplay', attachment: '7', display: displayFrom(displayColours(larger), { width: 10, height: 20 }) },
    ]);
  });
});

async function settle(): Promise<void> {
  for (let i = 0; i < 20; i += 1) await Promise.resolve();
}

function image(size: number, type: string): Blob {
  return new Blob([new Uint8Array(size).fill(1)], { type });
}

describe('terminalController image paste', () => {
  async function ownerRig(convertImage?: (image: Blob) => Promise<Blob>) {
    const port = new MemoryTerminalPort();
    const fake = fakeXtermFactory();
    const controller = new TerminalController({
      port,
      hostId: HOST_ID,
      termId: TERM,
      createAdapter: fake.factory,
      convertImage,
    });
    const host = document.createElement('div');
    await controller.start(host);
    controller.setVisible(true);
    const stream = port.streams[0]!;
    stream.emit(attachedEvent(1, 7));
    stream.emit(startedEvent(cursor(7, 1, 0)));
    await Promise.resolve();
    vi.advanceTimersByTime(16);
    stream.emit(ownershipEvent(7, 1, 7));
    return { controller, fake, stream, port };
  }

  it('the owner pastes: pasteImage, then the path through xterm with no Enter', async () => {
    const t = await ownerRig();
    t.fake.instances[0]!.emitImagePaste(image(4, 'image/png'));
    expect(t.controller.getPasteNotice()).toBe('Pasting image…');
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([
      { op: 'pasteImage', attachment: '7', format: 'png', bytes: new Uint8Array(4).fill(1) },
    ]);
    expect(t.fake.instances[0]!.pastes).toEqual(['/tmp/combine-paste-1.png']);
    expect(t.controller.getPasteNotice()).toBeNull();
    expect(t.fake.instances[0]!.focused).toBe(false);
  });

  it('converts a TIFF and sends it as png', async () => {
    const t = await ownerRig(async () => image(2, 'image/png'));
    t.fake.instances[0]!.emitImagePaste(image(9, 'image/tiff'));
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([
      { op: 'pasteImage', attachment: '7', format: 'png', bytes: new Uint8Array(2).fill(1) },
    ]);
  });

  it('a rejecting converter refuses the image and sends nothing', async () => {
    const t = await ownerRig(() => Promise.reject(new Error('no')));
    t.fake.instances[0]!.emitImagePaste(image(9, 'image/tiff'));
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([]);
    expect(t.controller.getPasteNotice()).toBe(
      "Can't paste this image: image/tiff isn't PNG or JPEG, and it couldn't be converted.",
    );
  });

  it('an oversized image shows the size notice and sends nothing', async () => {
    const t = await ownerRig();
    t.fake.instances[0]!.emitImagePaste(image(8_000_001, 'image/png'));
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([]);
    expect(t.controller.getPasteNotice()).toBe(
      "Can't paste this image: it's 8.0 MB; the limit is 8 MB.",
    );
  });

  it("a non-owner's paste shows the take-input notice and sends nothing", async () => {
    const t = await ownerRig();
    t.stream.emit(ownershipEvent(7, 2, 8));
    t.fake.instances[0]!.emitImagePaste(image(4, 'image/png'));
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([]);
    expect(t.controller.getPasteNotice()).toBe(
      "Can't paste an image: this panel doesn't have input. Take input first.",
    );
  });

  it('a second paste while one is in flight shows the busy notice', async () => {
    const t = await ownerRig();
    const held = t.stream.holdNext('pasteImage');
    t.fake.instances[0]!.emitImagePaste(image(4, 'image/png'));
    await settle();
    t.fake.instances[0]!.emitImagePaste(image(4, 'image/png'));
    expect(t.controller.getPasteNotice()).toBe(
      "Can't paste an image: another image is still being pasted.",
    );
    held.resolve();
    await settle();
    expect(t.stream.commands('pasteImage')).toHaveLength(1);
  });

  /** Loses attachment 7, reattaches as attachment 8 with a fresh instance, and makes 8 the owner. */
  async function loseAndReattach(t: Awaited<ReturnType<typeof ownerRig>>): Promise<void> {
    t.stream.emit(lostEvent(cursor(7, 1, 1)));
    t.controller.reattach();
    t.stream.emit(attachedEvent(2, 8));
    t.stream.emit(startedEvent(cursor(8, 1, 0)));
    await Promise.resolve();
    vi.advanceTimersByTime(16);
    t.stream.emit(ownershipEvent(8, 2, 8));
    await settle();
  }

  const REATTACHED =
    "Couldn't paste the image: the terminal was reattached, lost or hidden while it was pasting, so nothing was typed.";

  it('a reply for a lost attachment types nothing into its replacement', async () => {
    const t = await ownerRig();
    const held = t.stream.holdNext('pasteImage');
    t.fake.instances[0]!.emitImagePaste(image(4, 'image/png'));
    await settle();
    expect(t.stream.commands('pasteImage')).toHaveLength(1);
    await loseAndReattach(t);
    expect(t.controller.getView()).toMatchObject({ phase: 'live', ownership: 'self' });
    expect(t.fake.instances).toHaveLength(2);
    held.resolve();
    await settle();
    expect(t.fake.instances[0]!.pastes).toEqual([]);
    expect(t.fake.instances[1]!.pastes).toEqual([]);
    expect(t.stream.commands('input')).toEqual([]);
    expect(t.controller.getPasteNotice()).toBe(REATTACHED);
  });

  it('an attachment replaced during conversion sends nothing', async () => {
    let finish: (png: Blob) => void = () => undefined;
    const t = await ownerRig(
      () =>
        new Promise<Blob>((resolve) => {
          finish = resolve;
        }),
    );
    t.fake.instances[0]!.emitImagePaste(image(9, 'image/tiff'));
    await settle();
    await loseAndReattach(t);
    finish(image(2, 'image/png'));
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([]);
    expect(t.fake.instances[1]!.pastes).toEqual([]);
    expect(t.controller.getPasteNotice()).toBe(REATTACHED);
  });

  it('a still-current attachment types the path even after input moved elsewhere', async () => {
    const t = await ownerRig();
    const held = t.stream.holdNext('pasteImage');
    t.fake.instances[0]!.emitImagePaste(image(4, 'image/png'));
    await settle();
    t.stream.emit(ownershipEvent(7, 2, 9));
    held.resolve();
    await settle();
    expect(t.fake.instances[0]!.pastes).toEqual(['/tmp/combine-paste-1.png']);
    expect(t.controller.getPasteNotice()).toBeNull();
  });

  it('a converter refusal shows its own notice', async () => {
    const t = await ownerRig(() =>
      Promise.reject(
        new ImageRefusedError("Can't paste this image: it's 10000 × 6000 pixels; the limit is 50 megapixels."),
      ),
    );
    t.fake.instances[0]!.emitImagePaste(image(9, 'image/tiff'));
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([]);
    expect(t.controller.getPasteNotice()).toBe(
      "Can't paste this image: it's 10000 × 6000 pixels; the limit is 50 megapixels.",
    );
  });

  it('a failed paste shows the error and a notice clears after 10 s', async () => {
    const t = await ownerRig();
    t.stream.rejectNext('pasteImage', 'host said no');
    t.fake.instances[0]!.emitImagePaste(image(4, 'image/png'));
    await settle();
    expect(t.controller.getPasteNotice()).toBe("Couldn't paste the image: host said no");
    expect(t.fake.instances[0]!.pastes).toEqual([]);
    vi.advanceTimersByTime(9_999);
    expect(t.controller.getPasteNotice()).not.toBeNull();
    vi.advanceTimersByTime(1);
    expect(t.controller.getPasteNotice()).toBeNull();
  });
});

describe('terminalController Ctrl+V', () => {
  const CONTROL_V = '\x16';
  const decoder = new TextDecoder();

  async function ownerRig(convertImage?: (image: Blob) => Promise<Blob>) {
    const port = new MemoryTerminalPort();
    const fake = fakeXtermFactory();
    const controller = new TerminalController({
      port,
      hostId: HOST_ID,
      termId: TERM,
      createAdapter: fake.factory,
      convertImage,
    });
    const host = document.createElement('div');
    await controller.start(host);
    controller.setVisible(true);
    const stream = port.streams[0]!;
    stream.emit(attachedEvent(1, 7));
    stream.emit(startedEvent(cursor(7, 1, 0)));
    await Promise.resolve();
    vi.advanceTimersByTime(16);
    stream.emit(ownershipEvent(7, 1, 7));
    const xterm = (): FakeXterm => fake.instances[fake.instances.length - 1]!;
    /** The typed input sent so far, one string per `input` command. */
    const typed = (): string[] =>
      stream.commands('input').map((command) => (command.op === 'input' ? decoder.decode(command.bytes) : ''));
    return { controller, fake, stream, port, xterm, typed };
  }

  /** Clipboard reads the test answers one by one, in order. */
  function heldReads(port: MemoryTerminalPort) {
    const pending: Array<{
      resolve(read: ClipboardImageRead): void;
      reject(error: Error): void;
    }> = [];
    port.clipboard = () =>
      new Promise<ClipboardImageRead>((resolve, reject) => {
        pending.push({ resolve, reject });
      });
    return pending;
  }

  function imageRead(size: number, type = 'image/png'): ClipboardImageRead {
    return { kind: 'image', type, bytes: new Uint8Array(size).fill(1) };
  }

  it('an image and no text pastes the image, as a pasted one, and sends no ^V', async () => {
    const t = await ownerRig();
    t.port.clipboard = () => Promise.resolve(imageRead(4));
    t.xterm().emitControlV();
    await settle();
    expect(t.port.clipboardReads).toBe(1);
    expect(t.stream.commands('pasteImage')).toEqual([
      { op: 'pasteImage', attachment: '7', format: 'png', bytes: new Uint8Array(4).fill(1) },
    ]);
    expect(t.xterm().pastes).toEqual(['/tmp/combine-paste-1.png']);
    expect(t.typed()).toEqual([]);
    expect(t.controller.getPasteNotice()).toBeNull();
    expect(t.xterm().focused).toBe(false);
  });

  it('a type other than PNG or JPEG goes through the converter', async () => {
    const t = await ownerRig(async () => new Blob([new Uint8Array([5, 5])], { type: 'image/png' }));
    t.port.clipboard = () => Promise.resolve(imageRead(9, 'image/tiff'));
    t.xterm().emitControlV();
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([
      { op: 'pasteImage', attachment: '7', format: 'png', bytes: new Uint8Array([5, 5]) },
    ]);
    expect(t.typed()).toEqual([]);
  });

  it('a JPEG goes as it is', async () => {
    const t = await ownerRig();
    t.port.clipboard = () => Promise.resolve(imageRead(3, 'image/jpeg'));
    t.xterm().emitControlV();
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([
      { op: 'pasteImage', attachment: '7', format: 'jpeg', bytes: new Uint8Array(3).fill(1) },
    ]);
  });

  it('text, an empty clipboard, a failed read or a throwing port sends ^V', async () => {
    const reads: Array<() => Promise<ClipboardImageRead>> = [
      () => Promise.resolve({ kind: 'none' }),
      () => Promise.reject(new Error('no clipboard')),
      () => {
        throw new Error('thrown');
      },
    ];
    for (const read of reads) {
      const t = await ownerRig();
      t.port.clipboard = read;
      t.xterm().emitControlV();
      await settle();
      expect(t.typed()).toEqual([CONTROL_V]);
      expect(t.stream.commands('pasteImage')).toEqual([]);
      expect(t.controller.getPasteNotice()).toBeNull();
    }
  });

  it('an image over the cap shows the size notice and sends neither the image nor ^V', async () => {
    const t = await ownerRig();
    t.port.clipboard = () => Promise.resolve({ kind: 'tooLarge', type: 'image/tiff', size: 9_500_000 });
    t.xterm().emitControlV();
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([]);
    expect(t.typed()).toEqual([]);
    expect(t.controller.getPasteNotice()).toBe("Can't paste this image: it's 9.5 MB; the limit is 8 MB.");
  });

  it('an empty image is refused as a pasted one is', async () => {
    const t = await ownerRig();
    t.port.clipboard = () => Promise.resolve(imageRead(0));
    t.xterm().emitControlV();
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([]);
    expect(t.typed()).toEqual([]);
    expect(t.controller.getPasteNotice()).toBe("Can't paste this image: it's empty.");
  });

  it('keys typed during the check wait for its ^V and keep their order', async () => {
    const t = await ownerRig();
    const reads = heldReads(t.port);
    t.xterm().emitInput('a');
    t.xterm().emitControlV();
    t.xterm().emitInput('b');
    t.xterm().emitFocusReport('\x1b[O');
    t.xterm().emitMouseMotion('\x1b[<35;5;3M');
    t.xterm().emitInput('c');
    // Typed input and the focus report, which goes as an automatic reply, in the order sent.
    const sent = (): string[] =>
      t.stream.sent.flatMap((command) =>
        command.op === 'input'
          ? [decoder.decode(command.bytes)]
          : command.op === 'automaticReply'
            ? [`reply ${decoder.decode(command.bytes)}`]
            : [],
      );
    await settle();
    expect(sent()).toEqual(['a']);
    reads[0]!.resolve({ kind: 'none' });
    await settle();
    expect(sent()).toEqual(['a', CONTROL_V, 'b', 'reply \x1b[O', 'reply \x1b[<35;5;3M', 'c']);
    t.xterm().emitInput('d');
    expect(sent()).toEqual(['a', CONTROL_V, 'b', 'reply \x1b[O', 'reply \x1b[<35;5;3M', 'c', 'd']);
  });

  it('a focus report made during a replay, held behind the check, is never sent (#293)', async () => {
    const t = await ownerRig();
    t.stream.emit(dataEvent(cursor(7, 1, 1), 'd1'));
    t.xterm().completeAll();
    t.port.setConnected(HOST_ID, false);
    t.port.setConnected(HOST_ID, true);
    t.stream.emit(resumedEvent(2, 7, cursor(7, 1, 3)));
    t.stream.emit(ownershipEvent(7, 1, 7));
    const reads = heldReads(t.port);
    t.xterm().emitControlV();
    t.stream.emit(dataEvent(cursor(7, 1, 2), 'replayed'));
    t.xterm().emitFocusReport('\x1b[O');
    t.stream.emit(dataEvent(cursor(7, 1, 3), 'replayed'));
    t.xterm().completeAll();
    reads[0]!.resolve({ kind: 'none' });
    await settle();
    expect(t.typed()).toEqual([CONTROL_V]);
    expect(t.stream.commands('automaticReply')).toEqual([]);
    // A report made once the replay is applied goes.
    t.xterm().emitFocusReport('\x1b[I');
    expect(t.stream.commands('automaticReply')).toHaveLength(1);
  });

  it('a focus report held behind the check across an ownership loss and regain is dropped (#293)', async () => {
    const t = await ownerRig();
    const reads = heldReads(t.port);
    t.xterm().emitControlV();
    t.xterm().emitFocusReport('\x1b[O');
    t.stream.emit(ownershipEvent(7, 2, 8));
    t.stream.emit(ownershipEvent(7, 3, 7));
    reads[0]!.resolve({ kind: 'none' });
    await settle();
    expect(t.typed()).toEqual([CONTROL_V]);
    expect(t.stream.commands('automaticReply')).toEqual([]);
  });

  it('motion made as a non-owner is never sent, even when input comes back before the check answers (#293)', async () => {
    const t = await ownerRig();
    t.stream.emit(ownershipEvent(7, 2, 8));
    const reads = heldReads(t.port);
    t.xterm().emitControlV();
    t.xterm().emitMouseMotion('\x1b[<35;5;3M');
    t.stream.emit(ownershipEvent(7, 3, 7));
    reads[0]!.resolve({ kind: 'none' });
    await settle();
    expect(t.typed()).toEqual([CONTROL_V]);
    expect(t.stream.commands('automaticReply')).toEqual([]);
  });

  it('keys typed during the check go after the image paste has started', async () => {
    const t = await ownerRig();
    const reads = heldReads(t.port);
    const noticeAtInput: Array<string | null> = [];
    t.port.onCommand = (_stream, command) => {
      if (command.op === 'input') noticeAtInput.push(t.controller.getPasteNotice());
    };
    t.xterm().emitControlV();
    t.xterm().emitInput('x');
    await settle();
    expect(t.typed()).toEqual([]);
    expect(t.controller.getPasteNotice()).toBeNull();
    reads[0]!.resolve(imageRead(4));
    await settle();
    expect(noticeAtInput).toEqual(['Pasting image…']);
    expect(t.typed()).toEqual(['x']);
    expect(t.stream.commands('pasteImage')).toHaveLength(1);
    expect(t.xterm().pastes).toEqual(['/tmp/combine-paste-1.png']);
  });

  it('a pasted image during the check waits behind it too', async () => {
    const t = await ownerRig();
    const reads = heldReads(t.port);
    t.xterm().emitControlV();
    t.xterm().emitImagePaste(new Blob([new Uint8Array(2).fill(1)], { type: 'image/png' }));
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([]);
    reads[0]!.resolve({ kind: 'none' });
    await settle();
    expect(t.typed()).toEqual([CONTROL_V]);
    expect(t.stream.commands('pasteImage')).toHaveLength(1);
  });

  it('a Ctrl+V held behind a check takes its answer: ^V in its place, with no second read', async () => {
    const t = await ownerRig();
    const reads = heldReads(t.port);
    t.xterm().emitControlV();
    t.xterm().emitInput('x');
    t.xterm().emitControlV();
    t.xterm().emitInput('y');
    await settle();
    reads[0]!.resolve({ kind: 'none' });
    await settle();
    expect(t.port.clipboardReads).toBe(1);
    expect(t.typed()).toEqual([CONTROL_V, 'x', CONTROL_V, 'y']);
  });

  it('with an image, only the first held Ctrl+V pastes it and the rest send nothing', async () => {
    const t = await ownerRig();
    const reads = heldReads(t.port);
    t.xterm().emitControlV();
    t.xterm().emitControlV();
    t.xterm().emitInput('x');
    t.xterm().emitControlV(true);
    await settle();
    reads[0]!.resolve(imageRead(4));
    await settle();
    expect(t.port.clipboardReads).toBe(1);
    expect(t.stream.commands('pasteImage')).toHaveLength(1);
    expect(t.typed()).toEqual(['x']);
    expect(t.controller.getPasteNotice()).toBeNull();
  });

  it('a held-down Ctrl+V reads once and never holds typing past 500 ms from the press', async () => {
    const t = await ownerRig();
    heldReads(t.port);
    t.xterm().emitControlV();
    for (let i = 1; i < 30; i += 1) {
      vi.advanceTimersByTime(20);
      t.xterm().emitControlV(true);
      await settle();
    }
    t.xterm().emitInput('x');
    expect(t.typed()).toEqual(Array(30).fill(CONTROL_V).concat('x'));
    expect(t.port.clipboardReads).toBe(1);
    expect(t.port.maxClipboardReadsInFlight).toBe(1);
  });

  it('repeats of a held Ctrl+V go before typing that follows, within 500 ms of the press', async () => {
    const t = await ownerRig();
    heldReads(t.port);
    t.xterm().emitControlV();
    for (let i = 1; i < 30; i += 1) t.xterm().emitControlV(true);
    t.xterm().emitInput('x');
    vi.advanceTimersByTime(499);
    await settle();
    expect(t.typed()).toEqual([]);
    vi.advanceTimersByTime(1);
    await settle();
    expect(t.typed()).toEqual(Array(30).fill(CONTROL_V).concat('x'));
    expect(t.port.clipboardReads).toBe(1);
  });

  it('a key repeat after the answer does what its press did, with no read', async () => {
    const t = await ownerRig();
    t.port.clipboard = () => Promise.resolve({ kind: 'none' });
    t.xterm().emitControlV();
    await settle();
    t.xterm().emitControlV(true);
    t.xterm().emitControlV(true);
    expect(t.typed()).toEqual([CONTROL_V, CONTROL_V, CONTROL_V]);
    expect(t.port.clipboardReads).toBe(1);

    const u = await ownerRig();
    u.port.clipboard = () => Promise.resolve(imageRead(4));
    u.xterm().emitControlV();
    await settle();
    u.xterm().emitControlV(true);
    u.xterm().emitControlV(true);
    await settle();
    expect(u.port.clipboardReads).toBe(1);
    expect(u.stream.commands('pasteImage')).toHaveLength(1);
    expect(u.typed()).toEqual([]);
    expect(u.controller.getPasteNotice()).toBeNull();
  });

  it('a press while a timed-out read is unanswered sends ^V at once, with no second read', async () => {
    const t = await ownerRig();
    const reads = heldReads(t.port);
    t.xterm().emitControlV();
    vi.advanceTimersByTime(500);
    await settle();
    expect(t.typed()).toEqual([CONTROL_V]);
    t.xterm().emitControlV();
    t.xterm().emitInput('a');
    expect(t.typed()).toEqual([CONTROL_V, CONTROL_V, 'a']);
    expect(t.port.clipboardReads).toBe(1);
    reads[0]!.resolve(imageRead(4));
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([]);
    t.port.clipboard = () => Promise.resolve(imageRead(4));
    t.xterm().emitControlV();
    await settle();
    expect(t.port.clipboardReads).toBe(2);
    expect(t.stream.commands('pasteImage')).toHaveLength(1);
  });

  it('a check with no answer in 500 ms sends ^V, and its late answer is dropped', async () => {
    const t = await ownerRig();
    const reads = heldReads(t.port);
    t.xterm().emitControlV();
    t.xterm().emitInput('a');
    vi.advanceTimersByTime(499);
    await settle();
    expect(t.typed()).toEqual([]);
    vi.advanceTimersByTime(1);
    await settle();
    expect(t.typed()).toEqual([CONTROL_V, 'a']);
    reads[0]!.resolve(imageRead(4));
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([]);
    expect(t.typed()).toEqual([CONTROL_V, 'a']);
    expect(t.controller.getPasteNotice()).toBeNull();
  });

  it('a tile without input gets the take-input notice for an image, and ^V for text, as Cmd+V does', async () => {
    const t = await ownerRig();
    t.stream.emit(ownershipEvent(7, 2, 8));
    t.port.clipboard = () => Promise.resolve(imageRead(4));
    t.xterm().emitControlV();
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([]);
    expect(t.typed()).toEqual([]);
    expect(t.controller.getPasteNotice()).toBe(
      "Can't paste an image: this panel doesn't have input. Take input first.",
    );
    t.port.clipboard = () => Promise.resolve({ kind: 'none' });
    t.xterm().emitControlV();
    await settle();
    expect(t.typed()).toEqual([CONTROL_V]);
  });

  it('a busy paste refuses a Ctrl+V image with the busy notice', async () => {
    const t = await ownerRig();
    const held = t.stream.holdNext('pasteImage');
    t.port.clipboard = () => Promise.resolve(imageRead(4));
    t.xterm().emitControlV();
    await settle();
    t.xterm().emitControlV();
    await settle();
    expect(t.controller.getPasteNotice()).toBe(
      "Can't paste an image: another image is still being pasted.",
    );
    held.resolve();
    await settle();
    expect(t.stream.commands('pasteImage')).toHaveLength(1);
    expect(t.typed()).toEqual([]);
  });

  it('Cmd+V, the paste event, never reads the clipboard natively', async () => {
    const t = await ownerRig();
    t.xterm().emitImagePaste(new Blob([new Uint8Array(4).fill(1)], { type: 'image/png' }));
    await settle();
    expect(t.port.clipboardReads).toBe(0);
    expect(t.stream.commands('pasteImage')).toHaveLength(1);
    expect(t.typed()).toEqual([]);
  });

  it('a new xterm instance drops what the old one held, and its input never waits for the old check', async () => {
    const t = await ownerRig();
    const reads = heldReads(t.port);
    const first = t.xterm();
    first.emitControlV();
    first.emitInput('old');
    t.stream.emit(lostEvent(cursor(7, 1, 1)));
    t.controller.reattach();
    t.stream.emit(attachedEvent(2, 8));
    t.stream.emit(startedEvent(cursor(8, 1, 0)));
    await Promise.resolve();
    vi.advanceTimersByTime(16);
    t.stream.emit(ownershipEvent(8, 2, 8));
    await settle();
    expect(t.fake.instances).toHaveLength(2);
    t.xterm().emitInput('new');
    expect(t.typed()).toEqual(['new']);
    // The old read is still unanswered, so a Ctrl+V on the new instance sends ^V at once.
    t.xterm().emitControlV();
    t.xterm().emitInput('more');
    expect(t.typed()).toEqual(['new', CONTROL_V, 'more']);
    expect(t.port.clipboardReads).toBe(1);
    reads[0]!.resolve(imageRead(4));
    vi.advanceTimersByTime(1_000);
    await settle();
    expect(t.stream.commands('pasteImage')).toEqual([]);
    expect(t.typed()).toEqual(['new', CONTROL_V, 'more']);
  });

  it("a retired check's late timeout or answer can't release a newer check", async () => {
    const t = await ownerRig();
    const reads = heldReads(t.port);
    t.xterm().emitControlV();
    t.stream.emit(lostEvent(cursor(7, 1, 1)));
    t.controller.reattach();
    t.stream.emit(attachedEvent(2, 8));
    t.stream.emit(startedEvent(cursor(8, 1, 0)));
    await Promise.resolve();
    vi.advanceTimersByTime(16);
    t.stream.emit(ownershipEvent(8, 2, 8));
    await settle();
    reads[0]!.resolve({ kind: 'none' });
    await settle();
    // The old read has settled; the new instance's check is its own.
    t.xterm().emitControlV();
    t.xterm().emitInput('b');
    reads[0]!.resolve({ kind: 'none' });
    await settle();
    expect(t.typed()).toEqual([]);
    reads[1]!.resolve({ kind: 'none' });
    await settle();
    expect(t.typed()).toEqual([CONTROL_V, 'b']);
  });

  it('stopping the panel drops what was held', async () => {
    const t = await ownerRig();
    const reads = heldReads(t.port);
    t.xterm().emitControlV();
    t.xterm().emitInput('a');
    const stopping = t.controller.stop();
    t.stream.emit(closedEvent(cursor(7, 1, 1), 'detached'));
    await settle();
    await stopping;
    reads[0]!.resolve({ kind: 'none' });
    vi.advanceTimersByTime(1_000);
    await settle();
    expect(t.typed()).toEqual([]);
  });
});

describe('terminalController a request that takes no input (#289)', () => {
  beforeEach(() => {
    vi.spyOn(document, 'hasFocus').mockImplementation(() => true);
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  const step = () => new FocusRequest(undefined, undefined, undefined, false);
  const claims = (t: Rig) => t.stream().commands('requestOwnership');

  /** Shown, sized and attaching, in the focused tile. */
  async function attaching(t: Rig): Promise<void> {
    t.controller.setContainerSize(800, 340);
    t.controller.setFocused(true);
    await t.open();
    t.controller.setVisible(true);
  }

  async function started(t: Rig): Promise<void> {
    t.stream().emit(startedEvent(cursor(7, 1, 0)));
    await Promise.resolve();
  }

  it('with no owner, waits for the conditional claim and takes the focus once it is granted', async () => {
    const t = rig();
    await attaching(t);
    const request = step();
    t.controller.requestFocus(request);
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 1, null));
    await started(t);
    expect(claims(t)).toEqual([{ op: 'requestOwnership', attachment: '7', ifVacant: '1' }]);
    expect(t.fake.instances[0]?.focused).toBe(false);
    expect(request.pending).toBe(true);
    t.stream().emit(ownershipEvent(7, 2, 7));
    expect(t.fake.instances[0]?.focused).toBe(true);
    expect(request.pending).toBe(false);
  });

  it('owned by this viewer before the instance exists, the new instance takes it', async () => {
    const t = rig();
    await attaching(t);
    t.controller.requestFocus(step());
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 1, 7));
    await started(t);
    expect(t.fake.instances[0]?.focused).toBe(true);
  });

  it('owned by another viewer, ends: no claim, no focus, even once the terminal is free', async () => {
    const t = rig();
    await attaching(t);
    const request = step();
    t.controller.requestFocus(request);
    t.stream().emit(attachedEvent(1, 7));
    t.stream().emit(ownershipEvent(7, 4, 9));
    expect(request.pending).toBe(false);
    await started(t);
    t.stream().emit(ownershipEvent(7, 5, 7));
    expect(claims(t)).toEqual([]);
    expect(t.fake.instances[0]?.focused).toBe(false);
    expect(t.stream().commands('focus')).toEqual([]);
  });

  it('a live instance takes it at once when this viewer owns the terminal, and not otherwise', async () => {
    for (const owner of [7, 9]) {
      const t = rig();
      await t.goLive();
      t.stream().emit(ownershipEvent(7, 2, owner));
      const request = step();
      t.controller.requestFocus(request);
      expect(t.fake.instances[0]?.focused).toBe(owner === 7);
      expect(request.pending).toBe(false);
      expect(claims(t)).toEqual([]);
    }
  });
});

describe('terminalController inline images (#441)', () => {
  /** Panels of one app: they share a memory. `keep` puts an image in a panel's store. */
  function app() {
    const imageMemory = new TerminalImageMemory(
      () => new TerminalImages(() => Promise.resolve({ width: 1, height: 1, close: () => {} } as ImageBitmap)),
    );
    const panel = async (options: { backendInstance?: string; instance?: string | null; termId?: string } = {}) => {
      const port = new MemoryTerminalPort(options.instance === undefined ? 'core-a' : options.instance);
      const fake = fakeXtermFactory();
      const controller = new TerminalController({
        port,
        hostId: HOST_ID,
        termId: parseTermId(options.termId ?? 'term-1'),
        backendInstance: options.backendInstance ?? null,
        createAdapter: fake.factory,
        imageMemory,
      });
      await controller.start(document.createElement('div'));
      const stream = port.streams[0]!;
      let attachment = 6;
      const show = async () => {
        attachment += 1;
        controller.setVisible(true);
        stream.emit(attachedEvent(attachment - 6, attachment));
        stream.emit(startedEvent(cursor(attachment, 1, 0)));
        await flush();
      };
      const hide = () => {
        controller.setVisible(false);
        stream.emit(closedEvent(cursor(attachment, 1, 1), 'detached'));
      };
      await show();
      const images = () => fake.instances.at(-1)?.images;
      return { controller, stream, fake, show, hide, images, port };
    };
    return { panel };
  }
  /** Puts a 1 × 1 image in the store, which then isn't empty. */
  const keep = (images: TerminalImages | undefined) =>
    images?.store(new Map([['a', 'T'], ['U', '1'], ['i', '1'], ['f', '24'], ['s', '1'], ['v', '1']]), 'AAAA');

  it('gives the terminal its images back after a hide, a gap and another panel', async () => {
    const { panel } = app();
    const p = await panel();
    const first = p.images();
    expect(first).toBeInstanceOf(TerminalImages);
    keep(first);
    p.hide();
    expect(p.fake.instances[0]?.disposed).toBe(true);
    await p.show();
    expect(p.fake.instances).toHaveLength(2);
    expect(p.images()).toBe(first);
    p.stream.emit(gapEvent(8, null));
    p.stream.emit(attachedEvent(3, 9));
    p.stream.emit(startedEvent(cursor(9, 2, 0)));
    await flush();
    expect(p.fake.instances).toHaveLength(3);
    expect(p.images()).toBe(first);
    p.hide();
    // The pinned tab names the instance itself, and it is the same terminal.
    expect((await panel({ backendInstance: 'core-a' })).images()).toBe(first);
    expect((await panel({ termId: 'term-2' })).images()).not.toBe(first);
  });

  it('keeps an empty store while an instance is replaced in place', async () => {
    const p = await app().panel();
    const first = p.images();
    p.stream.emit(startedEvent(cursor(7, 2, 0)));
    await flush();
    expect(p.fake.instances).toHaveLength(2);
    expect(p.images()).toBe(first);
  });

  it('remembers nothing while the host names no backend instance, or once it names another', async () => {
    const { panel } = app();
    expect((await panel({ instance: null })).images()).toBeUndefined();
    const p = await panel();
    const first = p.images();
    keep(first);
    p.hide();
    const next = await panel({ instance: 'core-b' });
    expect(next.images()).not.toBe(first);
    expect(first?.empty).toBe(true);
  });

  it("uses a pinned terminal's own backend instance, whatever the host serves by then", async () => {
    const { panel } = app();
    const p = await panel({ backendInstance: 'core-a' });
    const first = p.images();
    keep(first);
    p.stream.emit(startedEvent(cursor(7, 2, 0)));
    p.port.setConnected(HOST_ID, true, 'core-b');
    await flush();
    expect(p.fake.instances).toHaveLength(2);
    expect(p.images()).toBe(first);
  });

  it('drops the images of an exited terminal when its panel hides, not before', async () => {
    const p = await app().panel();
    const images = p.images();
    keep(images);
    p.stream.emit(closedEvent(cursor(7, 1, 1), 'exited'));
    expect(p.controller.getView().status).toEqual({ kind: 'exited' });
    expect(images?.empty).toBe(false);
    p.controller.setVisible(false);
    expect(images?.empty).toBe(true);
  });

  it('keeps the instance and its images through a resume', async () => {
    const p = await app().panel();
    const images = p.images();
    p.port.setConnected(HOST_ID, false);
    p.port.setConnected(HOST_ID, true);
    expect(p.stream.commands('resume')).toHaveLength(1);
    p.stream.emit(resumedEvent(2, 7, null));
    await flush();
    expect(p.fake.instances).toHaveLength(1);
    expect(p.fake.instances[0]?.disposed).toBe(false);
    expect(p.images()).toBe(images);
  });
});
