import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { type DecimalU64, ModelError } from '../../src/model/ids';
import {
  PROMPT_WAIT_TIMEOUT_MS,
  TerminalActionError,
  type TerminalActionEvent,
  TerminalActionReplies,
  parseTerminalActionEvent,
  terminalActionFor,
} from '../../src/model/terminalActions';

const fixture = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '..', 'fixtures', 'terminal-actions-event.json'), 'utf8'),
) as Record<string, Record<string, unknown>>;

const req = (value: string) => value as DecimalU64;

describe('terminalActionFor', () => {
  it('ends a running terminal, removes an exited one, and offers nothing else', () => {
    expect(terminalActionFor('running')).toBe('end');
    expect(terminalActionFor('exited')).toBe('remove');
    expect(terminalActionFor('waiting')).toBeNull();
    expect(terminalActionFor('idle')).toBeNull();
    expect(terminalActionFor('unknown')).toBeNull();
  });
});

describe('parseTerminalActionEvent', () => {
  it('reads the fixture events', () => {
    expect(parseTerminalActionEvent(fixture['ended'])).toEqual({
      kind: 'ended',
      hostId: 'host-1',
      request: '9007199254740993',
      space: '/work',
      terminal: 'hc:t12',
    });
    expect(parseTerminalActionEvent(fixture['removed'])).toMatchObject({
      kind: 'removed',
      request: '9007199254740995',
    });
    expect(parseTerminalActionEvent(fixture['renamed'])).toEqual({
      kind: 'renamed',
      hostId: 'host-1',
      request: '9007199254740996',
      space: '/work',
      terminal: 'hc:t12',
    });
    expect(parseTerminalActionEvent(fixture['error'])).toEqual({
      kind: 'error',
      hostId: 'host-1',
      request: '18446744073709551615',
      code: 'still_running',
      message: 'the terminal is still running; end it first',
    });
    expect(parseTerminalActionEvent(fixture['disconnected'])).toEqual({
      kind: 'disconnected',
      hostId: 'host-1',
    });
  });

  it('reads a prompt_sent event and rejects any other outcome', () => {
    expect(parseTerminalActionEvent(fixture['prompt_sent'])).toEqual({
      kind: 'prompt_sent',
      hostId: 'host-1',
      request: '9007199254740997',
      outcome: 'sent',
    });
    for (const outcome of ['held', 'unsubmitted']) {
      expect(parseTerminalActionEvent({ ...fixture['prompt_sent'], outcome })).toMatchObject({ outcome });
    }
    for (const outcome of ['typed', undefined, 3]) {
      expect(() => parseTerminalActionEvent({ ...fixture['prompt_sent'], outcome })).toThrow(
        'terminal action event.outcome must be "sent", "held" or "unsubmitted"',
      );
    }
  });

  it('reads an image_pasted event and rejects a path that is not a string', () => {
    expect(parseTerminalActionEvent(fixture['image_pasted'])).toEqual({
      kind: 'image_pasted',
      hostId: 'host-1',
      request: '9007199254741001',
      path: '/Users/me/.local/state/herdr-core/default/files/t7/combine-paste-1.png',
    });
    for (const path of [undefined, null, 3, ['/tmp/a.png']]) {
      expect(() => parseTerminalActionEvent({ ...fixture['image_pasted'], path })).toThrow(
        'terminal action event.path must be a string',
      );
    }
  });

  it('reads a subscription_ended event', () => {
    expect(parseTerminalActionEvent(fixture['subscription_ended'])).toEqual({
      kind: 'subscription_ended',
      hostId: 'host-1',
      request: '9007199254740999',
      space: '/work',
      terminal: 'hc:t12',
      session: null,
      ended: true,
    });
    expect(
      parseTerminalActionEvent({ ...fixture['subscription_ended'], ended: false }),
    ).toMatchObject({ kind: 'subscription_ended', ended: false });
    expect(
      parseTerminalActionEvent({ ...fixture['subscription_ended'], terminal: null, session: 's12' }),
    ).toMatchObject({ kind: 'subscription_ended', terminal: null, session: 's12' });
  });

  it('rejects a non-boolean ended', () => {
    for (const ended of ['yes', 1, null, undefined]) {
      expect(() => parseTerminalActionEvent({ ...fixture['subscription_ended'], ended })).toThrow(
        'terminal action event.ended must be a boolean',
      );
    }
  });

  it('keeps request IDs above 2^53 exact', () => {
    const ended = parseTerminalActionEvent(fixture['ended']);
    expect(ended.kind === 'ended' && ended.request).toBe('9007199254740993');
    // As a JS number the ID would have read as its neighbour.
    expect(String(Number('9007199254740993'))).toBe('9007199254740992');
    const error = parseTerminalActionEvent(fixture['error']);
    expect(error.kind === 'error' && error.request).toBe('18446744073709551615');
  });

  it('refuses a bad kind or a missing key without quoting the value', () => {
    const secret = 'secret-value';
    const bad = [
      { ...fixture['ended'], kind: secret },
      { ...fixture['ended'], terminal: undefined },
      { ...fixture['ended'], space: secret.length },
      { ...fixture['subscription_ended'], terminal: undefined },
      { ...fixture['subscription_ended'], session: undefined },
      { ...fixture['error'], message: undefined },
      { kind: 'ended', hostId: 7 },
    ];
    for (const event of bad) {
      let message = '';
      try {
        parseTerminalActionEvent(event);
      } catch (cause) {
        expect(cause).toBeInstanceOf(ModelError);
        message = (cause as Error).message;
      }
      expect(message).not.toBe('');
      expect(message).not.toContain(secret);
    }
    expect(() => parseTerminalActionEvent({ kind: 'x', hostId: 'h' })).toThrow(
      'terminal action event.kind must be "ended", "removed", "renamed", "prompt_sent", "image_pasted", "subscription_ended", "item_set", "question_answered", "error" or "disconnected"',
    );
  });
});

describe('TerminalActionReplies', () => {
  afterEach(() => vi.useRealTimers());

  const ended = (hostId: string, request: string): TerminalActionEvent => ({
    kind: 'ended',
    hostId,
    request: req(request),
    space: '/w',
    terminal: 'hc:t1' as never,
  });

  it('an early reply resolves a later wait, and a reply resolves the wait that is out', async () => {
    const replies = new TerminalActionReplies();
    replies.onEvent(ended('h', '1'));
    await expect(replies.wait(replies.begin('h'), req('1'))).resolves.toEqual(ended('h', '1'));
    const waiting = replies.wait(replies.begin('h'), req('2'));
    replies.onEvent(ended('h', '2'));
    await expect(waiting).resolves.toEqual(ended('h', '2'));
  });

  it('keeps 32 early replies and forgets the oldest', async () => {
    const replies = new TerminalActionReplies();
    for (let i = 0; i < 33; i += 1) replies.onEvent(ended('h', String(100 + i)));
    vi.useFakeTimers();
    const evicted = replies.wait(replies.begin('h'), req('100'));
    const evictedResult = expect(evicted).rejects.toBeInstanceOf(TerminalActionError);
    await vi.advanceTimersByTimeAsync(30_000);
    await evictedResult;
    await expect(replies.wait(replies.begin('h'), req('101'))).resolves.toEqual(ended('h', '101'));
  });

  it('a disconnect rejects only that host’s waits', async () => {
    const replies = new TerminalActionReplies();
    const mine = replies.wait(replies.begin('h'), req('1'));
    const other = replies.wait(replies.begin('other'), req('1'));
    replies.onEvent({ kind: 'disconnected', hostId: 'h' });
    await expect(mine).rejects.toMatchObject({ code: null, message: 'The host disconnected.' });
    replies.onEvent(ended('other', '1'));
    await expect(other).resolves.toEqual(ended('other', '1'));
  });

  it('a call begun before a disconnect fails once its ID comes back, unless its own session answered it', async () => {
    const replies = new TerminalActionReplies();
    const answered = replies.begin('h');
    const interrupted = replies.begin('h');
    const otherHost = replies.begin('other');
    replies.onEvent(ended('h', '1'));
    replies.onEvent({ kind: 'disconnected', hostId: 'h' });
    // The next session reuses the IDs: neither reply can answer a call of the session before.
    replies.onEvent(ended('h', '2'));
    replies.onEvent({ kind: 'error', hostId: 'h', request: req('1'), code: 'still_running', message: 'no' });
    await expect(replies.wait(answered, req('1'))).resolves.toEqual(ended('h', '1'));
    await expect(replies.wait(interrupted, req('2'))).rejects.toMatchObject({
      code: null,
      message: 'The host disconnected.',
    });
    // Another host's call is untouched, and the next session's calls get their own replies.
    replies.onEvent(ended('other', '2'));
    await expect(replies.wait(otherHost, req('2'))).resolves.toEqual(ended('other', '2'));
    await expect(replies.wait(replies.begin('h'), req('2'))).resolves.toEqual(ended('h', '2'));
  });

  it('a malformed reply fails its call as a refusal', async () => {
    const replies = new TerminalActionReplies();
    const waiting = replies.wait(replies.begin('h'), req('3'));
    replies.onMalformed('h', req('3'));
    await expect(waiting).resolves.toMatchObject({ kind: 'error', code: 'malformed' });
  });

  it('names a custom timeout in its message', async () => {
    vi.useFakeTimers();
    const replies = new TerminalActionReplies();
    const result = expect(
      replies.wait(replies.begin('h'), req('1'), PROMPT_WAIT_TIMEOUT_MS),
    ).rejects.toMatchObject({ message: 'No reply from the host within 100 s.' });
    await vi.advanceTimersByTimeAsync(PROMPT_WAIT_TIMEOUT_MS);
    await result;
  });

  it('gives up after 30 s', async () => {
    vi.useFakeTimers();
    const replies = new TerminalActionReplies();
    const result = expect(replies.wait(replies.begin('h'), req('1'))).rejects.toMatchObject({
      code: null,
      message: 'No reply from the host within 30 s.',
    });
    await vi.advanceTimersByTimeAsync(29_999);
    replies.onEvent({ kind: 'disconnected', hostId: 'nobody' });
    await vi.advanceTimersByTimeAsync(1);
    await result;
  });
});
