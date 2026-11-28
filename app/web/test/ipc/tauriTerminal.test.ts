import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  TERMINAL_AUTOMATIC_REPLY_COMMAND,
  TERMINAL_INPUT_COMMAND,
  TERMINAL_OPEN_STREAM_COMMAND,
  TERMINAL_PAGE_COMMAND,
  TERMINAL_RESIZE_COMMAND,
} from '../../src/ipc/names';
import { createTauriTerminalPort } from '../../src/ipc/tauriTerminal';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { TerminalStreamEvent } from '../../src/model/terminal';

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  channels: [] as { onmessage: (message: unknown) => void; cleaned: number }[],
}));

vi.mock('@tauri-apps/api/core', () => ({
  invoke: mocks.invoke,
  Channel: class {
    onmessage: (message: unknown) => void = () => undefined;
    cleaned = 0;
    constructor() {
      mocks.channels.push(this);
    }
    cleanupCallback(): void {
      this.cleaned += 1;
    }
  },
}));

const hostId = 'host-1' as HostId;
const u64 = (value: string) => value as DecimalU64;

function frame(attachment: bigint, epoch: bigint, seq: bigint, payload: number[]): Uint8Array {
  const bytes = new Uint8Array(24 + payload.length);
  const view = new DataView(bytes.buffer);
  view.setBigUint64(0, attachment, false);
  view.setBigUint64(8, epoch, false);
  view.setBigUint64(16, seq, false);
  bytes.set(payload, 24);
  return bytes;
}

beforeEach(() => {
  mocks.invoke.mockReset();
  mocks.channels.length = 0;
  mocks.invoke.mockImplementation(async (command: string) => answer(command));
});

/** What Rust answers by default: page generation 3, and stream 7 for every open. */
function answer(command: string): string | undefined {
  if (command === TERMINAL_PAGE_COMMAND) return '3';
  if (command === TERMINAL_OPEN_STREAM_COMMAND) return '7';
  return undefined;
}

describe('createTauriTerminalPort', () => {
  it('reads the page generation once, when created, and names it in every open', async () => {
    const port = createTauriTerminalPort();
    expect(mocks.invoke.mock.calls).toEqual([[TERMINAL_PAGE_COMMAND]]);
    await port.openStream(hostId, () => undefined);
    await port.openStream(hostId, () => undefined);
    const opens = mocks.invoke.mock.calls.filter(([command]) => command !== TERMINAL_PAGE_COMMAND);
    expect(opens).toEqual([
      [TERMINAL_OPEN_STREAM_COMMAND, { hostId, page: '3', channel: mocks.channels[0] }],
      [TERMINAL_OPEN_STREAM_COMMAND, { hostId, page: '3', channel: mocks.channels[1] }],
    ]);
    const pages = mocks.invoke.mock.calls.filter(([command]) => command === TERMINAL_PAGE_COMMAND);
    expect(pages).toHaveLength(1);
  });

  it('an open fails, and lets its channel go, when the page generation could not be read', async () => {
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === TERMINAL_PAGE_COMMAND) throw 'no hosts service';
      return answer(command);
    });
    const port = createTauriTerminalPort();
    await expect(port.openStream(hostId, () => undefined)).rejects.toThrow('no hosts service');
    expect(mocks.channels[0]!.cleaned).toBe(1);
    expect(mocks.invoke.mock.calls.map(([command]) => command)).toEqual([TERMINAL_PAGE_COMMAND]);
  });

  it('a listener that throws does not stop later events from being delivered', async () => {
    const errors = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const events: TerminalStreamEvent[] = [];
    await createTauriTerminalPort().openStream(hostId, (event) => {
      events.push(event);
      if (events.length === 1) throw new Error('listener failed');
    });
    const channel = mocks.channels[0]!;
    const bytes = frame(1n, 2n, 3n, [104]);
    expect(() => channel.onmessage(bytes.buffer)).not.toThrow();
    channel.onmessage(bytes.buffer);
    expect(events).toHaveLength(2);
    expect(errors).toHaveBeenCalledTimes(1);
    errors.mockRestore();
  });

  it('routes ArrayBuffer messages to data events', async () => {
    const events: TerminalStreamEvent[] = [];
    await createTauriTerminalPort().openStream(hostId, (event) => events.push(event));
    const channel = mocks.channels[0]!;
    const bytes = frame(1n, 2n, 18446744073709551615n, [104, 105]);
    channel.onmessage(bytes.buffer);
    const padded = new Uint8Array(bytes.length + 3);
    padded.set(bytes, 3);
    channel.onmessage(padded.subarray(3));
    expect(events).toHaveLength(2);
    for (const event of events) {
      expect(event).toEqual({
        type: 'data',
        cursor: { attachment: '1', epoch: '2', seq: '18446744073709551615' },
        bytes: new Uint8Array([104, 105]),
      });
    }
  });

  it('parses JSON messages as control events', async () => {
    const events: TerminalStreamEvent[] = [];
    const error = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    await createTauriTerminalPort().openStream(hostId, (event) => events.push(event));
    const channel = mocks.channels[0]!;
    channel.onmessage({ type: 'connection', connected: true, instance: 'core-a' });
    channel.onmessage({ type: 'nonsense' });
    channel.onmessage(new ArrayBuffer(3));
    channel.onmessage({ type: 'connection', connected: true, instance: 7 });
    expect(events).toEqual([{ type: 'connection', connected: true, instance: 'core-a' }]);
    expect(error).toHaveBeenCalledTimes(3);
    error.mockRestore();
  });

  it('sends input as a raw body with stream and attachment headers', async () => {
    const stream = await createTauriTerminalPort().openStream(hostId, () => undefined);
    expect(mocks.invoke).toHaveBeenCalledWith(TERMINAL_OPEN_STREAM_COMMAND, {
      hostId,
      page: '3',
      channel: mocks.channels[0],
    });
    const body = new Uint8Array([1, 2, 3]);
    await stream.input(u64('9007199254740993'), body);
    expect(mocks.invoke).toHaveBeenLastCalledWith(TERMINAL_INPUT_COMMAND, body, {
      headers: { 'Combine-Stream': '7', 'Combine-Attachment': '9007199254740993' },
    });
    await stream.automaticReply(u64('9007199254740993'), u64('4'), u64('5'), body);
    expect(mocks.invoke).toHaveBeenLastCalledWith(TERMINAL_AUTOMATIC_REPLY_COMMAND, body, {
      headers: {
        'Combine-Stream': '7',
        'Combine-Attachment': '9007199254740993',
        'Combine-Epoch': '4',
        'Combine-Ownership-Generation': '5',
      },
    });
    await stream.resize(u64('3'), { cols: 80, rows: 24 }, u64('5'));
    expect(mocks.invoke).toHaveBeenLastCalledWith(TERMINAL_RESIZE_COMMAND, {
      stream: '7',
      attachment: '3',
      cols: 80,
      rows: 24,
      ownershipGeneration: '5',
    });
  });

  it('delivers events that arrive before open_stream resolves', async () => {
    const events: TerminalStreamEvent[] = [];
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command !== TERMINAL_OPEN_STREAM_COMMAND) return answer(command);
      mocks.channels[0]!.onmessage({ type: 'connection', connected: false, instance: null });
      return '7';
    });
    await createTauriTerminalPort().openStream(hostId, (event) => events.push(event));
    expect(events).toEqual([{ type: 'connection', connected: false, instance: null }]);
  });

  it('releases the channel when open_stream is refused, so a retry leaves nothing behind', async () => {
    const events: TerminalStreamEvent[] = [];
    let refuse = true;
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === TERMINAL_OPEN_STREAM_COMMAND && refuse) {
        refuse = false;
        throw 'stale page';
      }
      return answer(command);
    });
    await expect(
      createTauriTerminalPort().openStream(hostId, (event) => events.push(event)),
    ).rejects.toThrow('stale page');
    const refused = mocks.channels[0]!;
    expect(refused.cleaned).toBe(1);
    refused.onmessage({ type: 'connection', connected: true, instance: 'core-a' });
    expect(events).toEqual([]);

    await createTauriTerminalPort().openStream(hostId, (event) => events.push(event));
    const opened = mocks.channels[1]!;
    expect(opened.cleaned).toBe(0);
    opened.onmessage({ type: 'connection', connected: true, instance: 'core-a' });
    expect(events).toEqual([{ type: 'connection', connected: true, instance: 'core-a' }]);
  });

  it('turns a bare string rejection into an Error with the same message', async () => {
    const stream = await createTauriTerminalPort().openStream(hostId, () => undefined);
    mocks.invoke.mockRejectedValue('not connected');
    for (const call of [
      () => stream.input(u64('1'), new Uint8Array([1])),
      () => stream.focus(u64('1')),
    ]) {
      const error: unknown = await call().catch((e: unknown) => e);
      expect(error).toBeInstanceOf(Error);
      expect((error as Error).message).toBe('not connected');
    }
    const open: unknown = await createTauriTerminalPort()
      .openStream(hostId, () => undefined)
      .catch((e: unknown) => e);
    expect(open).toBeInstanceOf(Error);
    expect((open as Error).message).toBe('not connected');
    const original = new Error('boom');
    mocks.invoke.mockRejectedValue(original);
    await expect(stream.focus(u64('1'))).rejects.toBe(original);
  });
});
