import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  TERMINAL_AUTOMATIC_REPLY_COMMAND,
  TERMINAL_INPUT_COMMAND,
  TERMINAL_OPEN_STREAM_COMMAND,
  TERMINAL_RESIZE_COMMAND,
} from '../../src/ipc/names';
import { createTauriTerminalPort } from '../../src/ipc/tauriTerminal';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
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
  mocks.invoke.mockImplementation(async (command: string) =>
    command === TERMINAL_OPEN_STREAM_COMMAND ? '7' : undefined,
  );
});

describe('createTauriTerminalPort', () => {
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
      if (command !== TERMINAL_OPEN_STREAM_COMMAND) return undefined;
      mocks.channels[0]!.onmessage({ type: 'connection', connected: false, instance: null });
      return '7';
    });
    await createTauriTerminalPort().openStream(hostId, (event) => events.push(event));
    expect(events).toEqual([{ type: 'connection', connected: false, instance: null }]);
  });

  it('releases the channel when open_stream is refused, so a retry leaves nothing behind', async () => {
    const events: TerminalStreamEvent[] = [];
    mocks.invoke.mockRejectedValueOnce('no host');
    await expect(
      createTauriTerminalPort().openStream(hostId, (event) => events.push(event)),
    ).rejects.toThrow('no host');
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

describe('the terminal commands\' argument names', () => {
  const fixture = JSON.parse(
    readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'terminal-args.json'), 'utf8'),
  ) as {
    commands: Record<string, { args?: Record<string, unknown>; headers?: Record<string, string> }>;
  };

  /** The names each command was invoked with: its JSON args, or a raw command's headers. */
  function sent(): Map<string, string[]> {
    const names = new Map<string, string[]>();
    for (const [command, args, options] of mocks.invoke.mock.calls as [
      string,
      unknown,
      { headers?: Record<string, string> } | undefined,
    ][]) {
      const named =
        args instanceof Uint8Array ? (options?.headers ?? {}) : ((args ?? {}) as object);
      names.set(command, Object.keys(named).sort());
    }
    return names;
  }

  it('are the names in terminal-args.json, which the Rust side is invoked with', async () => {
    const stream = await createTauriTerminalPort().openStream(hostId, () => undefined);
    const cursor = { attachment: u64('4'), epoch: u64('1'), seq: u64('2') };
    const display = {
      foreground: '#ffffff',
      background: '#000000',
      cursor_color: '#ffffff',
      cell_width: 8,
      cell_height: 17,
    };
    const options = { cols: 80, rows: 24, display, observe: false, history: 1000 };
    await stream.attach('t1' as TermId, options, 'core-a');
    await stream.resume(cursor, null);
    await stream.detach(u64('4'));
    await stream.ack(cursor);
    await stream.input(u64('4'), new Uint8Array([1]));
    await stream.automaticReply(u64('4'), u64('1'), u64('5'), new Uint8Array([1]));
    await stream.resize(u64('4'), { cols: 80, rows: 24 }, u64('5'));
    await stream.focus(u64('4'));
    await stream.setDisplay(u64('4'), display);
    await stream.requestOwnership(u64('4'), u64('5'));
    await stream.close();

    const expected = new Map(
      Object.entries(fixture.commands).map(([command, spec]) => [
        command,
        Object.keys(spec.args ?? spec.headers ?? {}).sort(),
      ]),
    );
    expect(sent()).toEqual(expected);
  });
});
