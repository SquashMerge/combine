import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  READ_CLIPBOARD_IMAGE_COMMAND,
  TERMINAL_AUTOMATIC_REPLY_COMMAND,
  TERMINAL_INPUT_COMMAND,
  TERMINAL_OPEN_STREAM_COMMAND,
  TERMINAL_PASTE_IMAGE_COMMAND,
  TERMINAL_REGISTER_PAGE_COMMAND,
  TERMINAL_RESIZE_COMMAND,
} from '../../src/ipc/names';
import {
  CLIPBOARD_READ_RUNNING,
  createTauriTerminalPort,
  startTerminalPage,
} from '../../src/ipc/tauriTerminal';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { TerminalStreamEvent } from '../../src/model/terminal';
import { TerminalActionError } from '../../src/model/terminalActions';

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  channels: [] as { onmessage: (message: unknown) => void; cleaned: number }[],
  listen: vi.fn(),
}));

vi.mock('@tauri-apps/api/event', () => ({ listen: mocks.listen }));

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

/** Delivers a `terminal-actions` event to the listener the port registered. */
const actions = { emit: (_payload: unknown): void => undefined };

/** Rust's page rule: the last registration is current, and a reload ends it. */
const rust = { page: null as string | null };

beforeEach(() => {
  mocks.invoke.mockReset();
  mocks.channels.length = 0;
  mocks.listen.mockReset();
  mocks.listen.mockImplementation(async (_name: string, h: (event: { payload: unknown }) => void) => {
    actions.emit = (payload) => h({ payload });
    return () => undefined;
  });
  rust.page = null;
  mocks.invoke.mockImplementation(async (command: string, args?: unknown) => answer(command, args));
});

/** What Rust answers: a registration becomes the current page, and an open naming any other is
 * refused; every open that passes is stream 7. */
function answer(command: string, args?: unknown): string | undefined {
  const page = (args as { page?: string } | undefined)?.page;
  if (command === TERMINAL_REGISTER_PAGE_COMMAND) {
    rust.page = page ?? null;
    return undefined;
  }
  if (command === TERMINAL_OPEN_STREAM_COMMAND) {
    if (page !== rust.page) throw 'stale page';
    return '7';
  }
  return undefined;
}

/** A port for a fresh document. */
function port() {
  return createTauriTerminalPort(startTerminalPage());
}

const PAGE_ID = /^[0-9a-f]{32}$/;

describe('readClipboardImage', () => {
  const png = [...new TextEncoder().encode('image/png')];

  it('invokes read_clipboard_image with no arguments and reads its raw reply', async () => {
    mocks.invoke.mockImplementation(async () => new Uint8Array([1, 9, ...png, 4, 5]).buffer);
    const terminals = port();
    await expect(terminals.readClipboardImage()).resolves.toEqual({
      kind: 'image',
      type: 'image/png',
      bytes: new Uint8Array([4, 5]),
    });
    expect(mocks.invoke.mock.calls.at(-1)).toEqual([READ_CLIPBOARD_IMAGE_COMMAND]);
  });

  it('takes the reply as a byte view or as an array of bytes', async () => {
    mocks.invoke.mockImplementation(async () => new Uint8Array([9, 0, 0]).subarray(1, 2));
    await expect(port().readClipboardImage()).resolves.toEqual({ kind: 'none' });
    mocks.invoke.mockImplementation(async () => [2, 9, ...png, 0, 0, 0, 0, 0, 0x7a, 0x12, 0x01]);
    await expect(port().readClipboardImage()).resolves.toEqual({
      kind: 'tooLarge',
      type: 'image/png',
      size: 8_000_001,
    });
  });

  it('runs one native read at a time: a read while one is unanswered is refused', async () => {
    let answer: (reply: ArrayBuffer) => void = () => undefined;
    mocks.invoke.mockImplementation(async (command: string) =>
      command === READ_CLIPBOARD_IMAGE_COMMAND
        ? new Promise<ArrayBuffer>((resolve) => {
            answer = resolve;
          })
        : undefined,
    );
    const terminals = port();
    const first = terminals.readClipboardImage();
    await expect(terminals.readClipboardImage()).rejects.toThrow(CLIPBOARD_READ_RUNNING);
    const reads = mocks.invoke.mock.calls.filter(
      ([command]) => command === READ_CLIPBOARD_IMAGE_COMMAND,
    );
    expect(reads).toHaveLength(1);
    answer(new Uint8Array([0]).buffer);
    await expect(first).resolves.toEqual({ kind: 'none' });
    const second = terminals.readClipboardImage();
    answer(new Uint8Array([0]).buffer);
    await expect(second).resolves.toEqual({ kind: 'none' });
    mocks.invoke.mockImplementation(async () => {
      throw 'refused';
    });
    await expect(terminals.readClipboardImage()).rejects.toThrow('refused');
    mocks.invoke.mockImplementation(async () => new Uint8Array([0]).buffer);
    await expect(terminals.readClipboardImage()).resolves.toEqual({ kind: 'none' });
  });

  it('rejects when the app refuses or answers with something else', async () => {
    mocks.invoke.mockImplementation(async () => {
      throw 'the clipboard read stopped';
    });
    await expect(port().readClipboardImage()).rejects.toThrow('the clipboard read stopped');
    for (const reply of [null, 'none', { kind: 'none' }, [256], [-1]]) {
      mocks.invoke.mockImplementation(async () => reply);
      await expect(port().readClipboardImage(), JSON.stringify(reply)).rejects.toThrow();
    }
  });
});

describe('createTauriTerminalPort', () => {
  it('picks a 128-bit page ID, registers it at once, and names it in every open', async () => {
    const page = startTerminalPage();
    expect(page.id).toMatch(PAGE_ID);
    expect(startTerminalPage().id).not.toBe(page.id);
    expect(mocks.invoke.mock.calls[0]).toEqual([
      TERMINAL_REGISTER_PAGE_COMMAND,
      { page: page.id, origin: performance.timeOrigin },
    ]);
    mocks.invoke.mockClear();
    rust.page = page.id;

    const terminals = createTauriTerminalPort(page);
    await terminals.openStream(hostId, () => undefined);
    await terminals.openStream(hostId, () => undefined);
    expect(mocks.invoke.mock.calls).toEqual([
      [TERMINAL_OPEN_STREAM_COMMAND, { hostId, page: page.id, channel: mocks.channels[0] }],
      [TERMINAL_OPEN_STREAM_COMMAND, { hostId, page: page.id, channel: mocks.channels[1] }],
    ]);
  });

  it('an open waits for the registration, and fails, letting its channel go, when it failed', async () => {
    let fail: (reason: unknown) => void = () => undefined;
    mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
      if (command === TERMINAL_REGISTER_PAGE_COMMAND) {
        return new Promise((_, reject) => {
          fail = reject;
        });
      }
      return answer(command, args);
    });
    const opening = port().openStream(hostId, () => undefined);
    await Promise.resolve();
    expect(mocks.invoke.mock.calls.map(([command]) => command)).toEqual([
      TERMINAL_REGISTER_PAGE_COMMAND,
    ]);
    fail('no hosts service');
    await expect(opening).rejects.toThrow('no hosts service');
    expect(mocks.channels[0]!.cleaned).toBe(1);
    expect(mocks.invoke.mock.calls.map(([command]) => command)).toEqual([
      TERMINAL_REGISTER_PAGE_COMMAND,
    ]);
  });

  // opencode-128's scenario: the old document's open is still on its way when the page reloads.
  // The old document can't be handed the new page: it only ever names its own ID.
  it("an old document's open that crosses a reload is refused and lets its channel go", async () => {
    const old = startTerminalPage();
    const oldPort = createTauriTerminalPort(old);
    await old.registered;
    let deliver: () => void = () => undefined;
    mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
      if (command === TERMINAL_OPEN_STREAM_COMMAND && (args as { page: string }).page === old.id) {
        await new Promise<void>((resolve) => {
          deliver = resolve;
        });
      }
      return answer(command, args);
    });
    const crossing = oldPort.openStream(hostId, () => undefined);
    await vi.waitFor(() => expect(mocks.channels).toHaveLength(1));

    // The reload: Rust ends the page, and the new document registers its own.
    rust.page = null;
    const fresh = startTerminalPage();
    await fresh.registered;
    deliver();

    await expect(crossing).rejects.toThrow('stale page');
    expect(mocks.channels[0]!.cleaned).toBe(1);
    await createTauriTerminalPort(fresh).openStream(hostId, () => undefined);
    expect(mocks.channels[1]!.cleaned).toBe(0);
  });

  it('a listener that throws does not stop later events from being delivered', async () => {
    const errors = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const events: TerminalStreamEvent[] = [];
    await port().openStream(hostId, (event) => {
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
    await port().openStream(hostId, (event) => events.push(event));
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
    await port().openStream(hostId, (event) => events.push(event));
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
    const stream = await port().openStream(hostId, () => undefined);
    expect(mocks.invoke).toHaveBeenCalledWith(TERMINAL_OPEN_STREAM_COMMAND, {
      hostId,
      page: expect.stringMatching(PAGE_ID),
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
    mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
      if (command !== TERMINAL_OPEN_STREAM_COMMAND) return answer(command, args);
      mocks.channels[0]!.onmessage({ type: 'connection', connected: false, instance: null });
      return '7';
    });
    await port().openStream(hostId, (event) => events.push(event));
    expect(events).toEqual([{ type: 'connection', connected: false, instance: null }]);
  });

  it('releases the channel when open_stream is refused, so a retry leaves nothing behind', async () => {
    const events: TerminalStreamEvent[] = [];
    let refuse = true;
    mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
      if (command === TERMINAL_OPEN_STREAM_COMMAND && refuse) {
        refuse = false;
        throw 'stale page';
      }
      return answer(command, args);
    });
    await expect(
      port().openStream(hostId, (event) => events.push(event)),
    ).rejects.toThrow('stale page');
    const refused = mocks.channels[0]!;
    expect(refused.cleaned).toBe(1);
    refused.onmessage({ type: 'connection', connected: true, instance: 'core-a' });
    expect(events).toEqual([]);

    await port().openStream(hostId, (event) => events.push(event));
    const opened = mocks.channels[1]!;
    expect(opened.cleaned).toBe(0);
    opened.onmessage({ type: 'connection', connected: true, instance: 'core-a' });
    expect(events).toEqual([{ type: 'connection', connected: true, instance: 'core-a' }]);
  });

  it('turns a bare string rejection into an Error with the same message', async () => {
    const stream = await port().openStream(hostId, () => undefined);
    mocks.invoke.mockRejectedValue('not connected');
    for (const call of [
      () => stream.input(u64('1'), new Uint8Array([1])),
      () => stream.focus(u64('1')),
    ]) {
      const error: unknown = await call().catch((e: unknown) => e);
      expect(error).toBeInstanceOf(Error);
      expect((error as Error).message).toBe('not connected');
    }
    const open: unknown = await port()
      .openStream(hostId, () => undefined)
      .catch((e: unknown) => e);
    expect(open).toBeInstanceOf(Error);
    expect((open as Error).message).toBe('not connected');
    const original = new Error('boom');
    mocks.invoke.mockRejectedValue(original);
    await expect(stream.focus(u64('1'))).rejects.toBe(original);
  });
});

const pasted = (request: string) => ({
  kind: 'image_pasted',
  hostId,
  request,
  path: '/tmp/combine-paste-1.png',
});

describe('pasteImage', () => {
  /** Answers the paste's invoke with `request`, and runs `during` before the ID comes back. */
  function pasteAnswers(request: string, during: () => void = () => undefined) {
    mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
      if (command !== TERMINAL_PASTE_IMAGE_COMMAND) return answer(command, args);
      during();
      return request;
    });
  }

  it('sends the raw bytes under the three headers and resolves with the path', async () => {
    const stream = await port().openStream(hostId, () => undefined);
    pasteAnswers('41');
    const bytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47]);
    const pasting = stream.pasteImage(u64('4'), 'png', bytes);
    await vi.waitFor(() => expect(mocks.invoke).toHaveBeenCalledWith(
      TERMINAL_PASTE_IMAGE_COMMAND,
      bytes,
      {
        headers: {
          'Combine-Stream': '7',
          'Combine-Attachment': '4',
          'Combine-Image-Format': 'png',
        },
      },
    ));
    await vi.waitFor(() => expect(mocks.listen).toHaveBeenCalled());
    actions.emit(pasted('41'));
    await expect(pasting).resolves.toBe('/tmp/combine-paste-1.png');
  });

  it('names a jpeg in the format header', async () => {
    const stream = await port().openStream(hostId, () => undefined);
    pasteAnswers('42', () => actions.emit(pasted('42')));
    await stream.pasteImage(u64('4'), 'jpeg', new Uint8Array([1]));
    const call = mocks.invoke.mock.calls.find(([command]) => command === TERMINAL_PASTE_IMAGE_COMMAND);
    expect(call?.[2]).toEqual({
      headers: {
        'Combine-Stream': '7',
        'Combine-Attachment': '4',
        'Combine-Image-Format': 'jpeg',
      },
    });
  });

  it('takes a reply that arrives before the request ID does', async () => {
    const stream = await port().openStream(hostId, () => undefined);
    pasteAnswers('43', () => actions.emit(pasted('43')));
    await expect(stream.pasteImage(u64('4'), 'png', new Uint8Array([1]))).resolves.toBe(
      '/tmp/combine-paste-1.png',
    );
  });

  it('rejects with the host\'s refusal as a TerminalActionError', async () => {
    const stream = await port().openStream(hostId, () => undefined);
    pasteAnswers('44', () =>
      actions.emit({
        kind: 'error',
        hostId,
        request: '44',
        code: 'not_owner',
        message: 'Take input first.',
      }),
    );
    const failure: unknown = await stream
      .pasteImage(u64('4'), 'png', new Uint8Array([1]))
      .catch((e: unknown) => e);
    expect(failure).toBeInstanceOf(TerminalActionError);
    expect(failure).toMatchObject({ code: 'not_owner', message: 'Take input first.' });
  });

  it('rejects when the host disconnects before it answers', async () => {
    const stream = await port().openStream(hostId, () => undefined);
    pasteAnswers('45');
    const pasting = stream.pasteImage(u64('4'), 'png', new Uint8Array([1]));
    const rejected = pasting.catch((e: unknown) => e);
    await vi.waitFor(() => expect(mocks.listen).toHaveBeenCalled());
    await new Promise((done) => setTimeout(done, 0));
    actions.emit({ kind: 'disconnected', hostId });
    const failure = await rejected;
    expect(failure).toBeInstanceOf(TerminalActionError);
    expect(failure).toMatchObject({ code: null, message: 'The host disconnected.' });
  });

  it('rejects an unexpected reply and a failed invoke without a code', async () => {
    const stream = await port().openStream(hostId, () => undefined);
    pasteAnswers('46', () =>
      actions.emit({ kind: 'prompt_sent', hostId, request: '46', outcome: 'sent' }),
    );
    await expect(stream.pasteImage(u64('4'), 'png', new Uint8Array([1]))).rejects.toMatchObject({
      code: null,
      message: 'Unexpected reply from the host.',
    });
    mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
      if (command === TERMINAL_PASTE_IMAGE_COMMAND) throw 'unknown attachment';
      return answer(command, args);
    });
    const failure: unknown = await stream
      .pasteImage(u64('4'), 'png', new Uint8Array([1]))
      .catch((e: unknown) => e);
    expect(failure).toBeInstanceOf(TerminalActionError);
    expect(failure).toMatchObject({ code: null, message: 'unknown attachment' });
  });

  it('the 60 s wait starts at the send, so a held invoke times out and its late reply is dropped', async () => {
    const stream = await port().openStream(hostId, () => undefined);
    let returnId: (id: string) => void = () => undefined;
    mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
      if (command !== TERMINAL_PASTE_IMAGE_COMMAND) return answer(command, args);
      return new Promise<string>((done) => {
        returnId = done;
      });
    });
    vi.useFakeTimers();
    try {
      let outcome: unknown = 'pending';
      const pasting = stream.pasteImage(u64('4'), 'png', new Uint8Array([1])).then(
        (path) => {
          outcome = { path };
        },
        (e: unknown) => {
          outcome = e;
        },
      );
      await vi.advanceTimersByTimeAsync(0);
      expect(mocks.invoke).toHaveBeenCalledWith(TERMINAL_PASTE_IMAGE_COMMAND, expect.anything(), expect.anything());
      await vi.advanceTimersByTimeAsync(59_999);
      expect(outcome).toBe('pending');
      await vi.advanceTimersByTimeAsync(1);
      expect(outcome).toBeInstanceOf(TerminalActionError);
      expect(outcome).toMatchObject({ code: null, message: 'No reply from the host within 60 s.' });
      returnId('47');
      actions.emit(pasted('47'));
      await vi.advanceTimersByTimeAsync(0);
      await pasting;
      expect(outcome).toBeInstanceOf(TerminalActionError);
    } finally {
      vi.useRealTimers();
    }
  });

  it('the wait for the reply is what is left of the 60 s after a slow send', async () => {
    const stream = await port().openStream(hostId, () => undefined);
    let returnId: (id: string) => void = () => undefined;
    mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
      if (command !== TERMINAL_PASTE_IMAGE_COMMAND) return answer(command, args);
      return new Promise<string>((done) => {
        returnId = done;
      });
    });
    vi.useFakeTimers();
    try {
      let outcome: unknown = 'pending';
      void stream.pasteImage(u64('4'), 'png', new Uint8Array([1])).then(
        (path) => {
          outcome = { path };
        },
        (e: unknown) => {
          outcome = e;
        },
      );
      await vi.advanceTimersByTimeAsync(40_000);
      returnId('48');
      await vi.advanceTimersByTimeAsync(19_999);
      expect(outcome).toBe('pending');
      await vi.advanceTimersByTimeAsync(1);
      expect(outcome).toMatchObject({ code: null, message: 'No reply from the host within 60 s.' });
    } finally {
      vi.useRealTimers();
    }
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
    const stream = await port().openStream(hostId, () => undefined);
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
    await stream.pasteImage(u64('4'), 'png', new Uint8Array([1])).catch(() => undefined);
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
