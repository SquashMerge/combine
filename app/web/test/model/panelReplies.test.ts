import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64 } from '../../src/model/ids';
import {
  EARLY_PANEL_REPLY_LIMIT,
  PAGE_REQUEST_TIMEOUT_MS,
  PANEL_FETCH_TIMEOUT_MS,
  type ExecutionManifest,
  type PanelContent,
  type PanelResultContent,
  PanelRequestError,
  PanelReplies,
  type PanelsChanged,
  parsePanelsChanged,
} from '../../src/model/panels';

const req = (n: number) => String(n) as DecimalU64;
const content: PanelContent = {
  space: '/work',
  id: 'p',
  revision: '1' as DecimalU64,
  renderer: 'markdown',
  source: '# p',
  state: 'validated',
  error: null,
};
const panel = (request: number, hostId = 'h1'): PanelsChanged => ({ kind: 'panel', hostId, request: req(request), panel: content });
const failure = (request: number): PanelsChanged => ({
  kind: 'error',
  hostId: 'h1',
  request: req(request),
  code: 'unknown_panel',
  message: 'no such panel',
});

const done = (kind: 'closed' | 'pinned', request: number, hostId = 'h1'): PanelsChanged => ({
  kind,
  hostId,
  request: req(request),
  space: '/work',
  panel: 'p',
});

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

const pageReply = (request: number, extra: object = { outcome: 'superseded' }): PanelsChanged => ({
  kind: 'page_requested', hostId: 'h1', nativeSession: '1' as DecimalU64, request: req(request), space: '/work', panel: 'issues',
  ...extra,
}) as PanelsChanged;

describe('PanelReplies', () => {
  it('resolves waitPage with the outcome and nothing else of the event', async () => {
    const replies = new PanelReplies();
    const wait = replies.waitPage('h1', req(5));
    replies.onEvent(pageReply(5, { outcome: 'refused', code: 'busy', message: 'later' }));
    await expect(wait).resolves.toEqual({ outcome: 'refused', code: 'busy', message: 'later' });
    replies.onEvent(pageReply(6, { outcome: 'published', resultId: '9' }));
    await expect(replies.waitPage('h1', req(6))).resolves.toEqual({ outcome: 'published', resultId: '9' });
  });

  it('rejects waitPage on an error reply and on a disconnect', async () => {
    const replies = new PanelReplies();
    const failed = replies.waitPage('h1', req(7));
    replies.onEvent(failure(7));
    await expect(failed).rejects.toMatchObject({ code: 'unknown_panel' });
    const dropped = replies.waitPage('h1', req(8));
    replies.onEvent({ kind: 'disconnected', hostId: 'h1', nativeSession: '1' as DecimalU64 });
    await expect(dropped).rejects.toMatchObject({ message: 'The host disconnected.' });
  });

  it('gives a page request 120 s and a panel fetch 30 s', async () => {
    const replies = new PanelReplies();
    const page = replies.waitPage('h1', req(9));
    const fetched = replies.wait('h1', req(10));
    const rejections = Promise.allSettled([page, fetched]);
    vi.advanceTimersByTime(PANEL_FETCH_TIMEOUT_MS);
    await expect(fetched).rejects.toMatchObject({ message: 'No reply from the host within 30 s.' });
    vi.advanceTimersByTime(PAGE_REQUEST_TIMEOUT_MS - PANEL_FETCH_TIMEOUT_MS);
    await expect(page).rejects.toMatchObject({ message: 'No reply from the host within 120 s.' });
    await rejections;
  });
  it('resolves a wait with the reply that follows it', async () => {
    const replies = new PanelReplies();
    const wait = replies.wait('h1', req(1));
    replies.onEvent(panel(1));
    await expect(wait).resolves.toBe(content);
  });

  it('answers a wait from a reply that came first', async () => {
    const replies = new PanelReplies();
    replies.onEvent(panel(1));
    await expect(replies.wait('h1', req(1))).resolves.toBe(content);
  });

  it('rejects with the code and message of an error', async () => {
    const replies = new PanelReplies();
    const wait = replies.wait('h1', req(2));
    replies.onEvent(failure(2));
    await expect(wait).rejects.toMatchObject({ code: 'unknown_panel', message: 'no such panel' });
  });

  it('rejects an early error when it is waited for', async () => {
    const replies = new PanelReplies();
    replies.onEvent(failure(2));
    await expect(replies.wait('h1', req(2))).rejects.toBeInstanceOf(PanelRequestError);
  });

  it('ignores list events', async () => {
    const replies = new PanelReplies();
    const wait = replies.wait('h1', req(1));
    replies.onEvent({
      kind: 'list', nativeSession: '1' as DecimalU64,
      hostId: 'h1',
      request: req(1),
      list: { space: '/work', panels: [], closedPanels: [], skipped: [], error: null },
    });
    replies.onEvent(panel(1));
    await expect(wait).resolves.toBe(content);
  });

  it('does not let selection events enter the generic early-reply buffer', async () => {
    const replies = new PanelReplies();
    replies.onEvent(parsePanelsChanged({
      kind: 'selection_reply', hostId: 'h1', nativeSession: '1', space: '/work',
      mutation: '1', key: 'selected_issue', outcome: 'applied', valueJson: '"a"',
    }));
    replies.onEvent(parsePanelsChanged({
      kind: 'selection_cleared', hostId: 'h1', nativeSession: '1', space: '/work',
      key: 'selected_issue', reason: 'no_setter',
    }));
    const waiting = replies.wait('h1', req(1));
    replies.onEvent(panel(1));
    await expect(waiting).resolves.toMatchObject({ id: 'p' });
  });

  it('waitDone resolves closed and pinned and rejects errors and panel replies', async () => {
    const replies = new PanelReplies();
    const closed = replies.waitDone('h1', req(1));
    replies.onEvent(done('closed', 1));
    await expect(closed).resolves.toBeUndefined();
    replies.onEvent(done('pinned', 2));
    await expect(replies.waitDone('h1', req(2))).resolves.toBeUndefined();

    const refused = replies.waitDone('h1', req(3));
    replies.onEvent(failure(3));
    await expect(refused).rejects.toMatchObject({ code: 'unknown_panel', message: 'no such panel' });
    replies.onEvent(failure(4));
    await expect(replies.waitDone('h1', req(4))).rejects.toMatchObject({ code: 'unknown_panel' });

    const content = replies.waitDone('h1', req(5));
    replies.onEvent(panel(5));
    await expect(content).rejects.toMatchObject({ code: null, message: 'The host sent an unexpected reply.' });
    replies.onEvent(panel(6));
    await expect(replies.waitDone('h1', req(6))).rejects.toMatchObject({ code: null });
  });

  it('wait rejects a closed or pinned reply as unexpected', async () => {
    const replies = new PanelReplies();
    const wait = replies.wait('h1', req(1));
    replies.onEvent(done('closed', 1));
    await expect(wait).rejects.toMatchObject({ code: null, message: 'The host sent an unexpected reply.' });
    replies.onEvent(done('pinned', 2));
    await expect(replies.wait('h1', req(2))).rejects.toMatchObject({ code: null });
  });

  it('a disconnect rejects a waitDone', async () => {
    const replies = new PanelReplies();
    const wait = replies.waitDone('h1', req(1));
    replies.onEvent({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: 'h1' });
    await expect(wait).rejects.toMatchObject({ message: 'The host disconnected.' });
  });

  it('keeps the newest 32 early replies', async () => {
    const replies = new PanelReplies();
    for (let n = 1; n <= EARLY_PANEL_REPLY_LIMIT + 1; n += 1) replies.onEvent(panel(n));
    const dropped = replies.wait('h1', req(1));
    const kept = replies.wait('h1', req(EARLY_PANEL_REPLY_LIMIT + 1));
    await expect(kept).resolves.toBe(content);
    vi.advanceTimersByTime(PANEL_FETCH_TIMEOUT_MS);
    await expect(dropped).rejects.toThrow('No reply from the host within 30 s.');
  });

  it('a disconnect rejects only that host and drops its early replies', async () => {
    const replies = new PanelReplies();
    const mine = replies.wait('h1', req(1));
    const other = replies.wait('h2', req(1));
    replies.onEvent(panel(5));
    replies.onEvent({ kind: 'disconnected', nativeSession: '1' as DecimalU64, hostId: 'h1' });
    await expect(mine).rejects.toMatchObject({ code: null, message: 'The host disconnected.' });
    replies.onEvent(panel(1, 'h2'));
    await expect(other).resolves.toBe(content);
    const afterwards = replies.wait('h1', req(5));
    vi.advanceTimersByTime(PANEL_FETCH_TIMEOUT_MS);
    await expect(afterwards).rejects.toThrow('No reply');
  });

  it('times out after 30 s', async () => {
    const replies = new PanelReplies();
    const wait = replies.wait('h1', req(1));
    vi.advanceTimersByTime(PANEL_FETCH_TIMEOUT_MS - 1);
    replies.onEvent(panel(1));
    await expect(wait).resolves.toBe(content);
    const late = replies.wait('h1', req(2));
    vi.advanceTimersByTime(PANEL_FETCH_TIMEOUT_MS);
    await expect(late).rejects.toMatchObject({ code: null, message: 'No reply from the host within 30 s.' });
  });

  it('settles a wait that a second wait for the same request displaces', async () => {
    const replies = new PanelReplies();
    const first = replies.wait('h1', req(1));
    const second = replies.wait('h1', req(1));
    await expect(first).rejects.toBeInstanceOf(PanelRequestError);
    replies.onEvent(panel(1));
    await expect(second).resolves.toBe(content);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('waitResult_resolves_with_the_result_and_refuses_another_reply', async () => {
    const replies = new PanelReplies();
    const result = { space: '/work', panel: 'p', resultId: '5' as DecimalU64, kindHash: null } as PanelResultContent;
    const waiting = replies.waitResult('h1', req(1));
    replies.onEvent({ kind: 'result', nativeSession: '1' as DecimalU64, hostId: 'h1', request: req(1), result });
    await expect(waiting).resolves.toBe(result);
    replies.onEvent(panel(2));
    await expect(replies.waitResult('h1', req(2))).rejects.toMatchObject({
      message: 'The host sent an unexpected reply.',
    });
  });

  it('only parses a definition once its host and request match', async () => {
    const replies = new PanelReplies();
    const hash = 'ab'.repeat(32);
    const definitionJson = '{"view":{}}';
    const parse = vi.spyOn(JSON, 'parse');
    const definition = (hostId: string, request: number) =>
      parsePanelsChanged({ kind: 'kind', nativeSession: '1' as DecimalU64, hostId, request: req(request), hash, definitionJson });
    try {
      const waiting = replies.waitKind('h1', req(1), hash);
      replies.onEvent(definition('h2', 1));
      replies.onEvent(definition('h1', 2));
      expect(parse).not.toHaveBeenCalledWith(definitionJson);
      replies.onEvent(definition('h1', 1));
      await expect(waiting).resolves.toEqual({ view: {} });
      expect(parse.mock.calls.filter(([text]) => text === definitionJson)).toHaveLength(1);
      await expect(replies.waitKind('h1', req(2), hash)).resolves.toEqual({ view: {} });
      expect(parse.mock.calls.filter(([text]) => text === definitionJson)).toHaveLength(2);
    } finally {
      parse.mockRestore();
    }
  });

  it('applies the same early reply limit and timeout to definitions', async () => {
    const replies = new PanelReplies();
    const hash = 'ab'.repeat(32);
    for (let n = 1; n <= EARLY_PANEL_REPLY_LIMIT + 1; n += 1) {
      replies.onEvent({ kind: 'kind', nativeSession: '1' as DecimalU64, hostId: 'h1', request: req(n), hash, definitionJson: '{}' });
    }
    const dropped = expect(replies.waitKind('h1', req(1), hash)).rejects.toThrow('No reply from the host within 30 s.');
    await expect(replies.waitKind('h1', req(EARLY_PANEL_REPLY_LIMIT + 1), hash)).resolves.toEqual({});
    await vi.advanceTimersByTimeAsync(PANEL_FETCH_TIMEOUT_MS);
    await dropped;
  });

  it('waitManifest_resolves_with_the_manifest_and_carries_the_daemons_error', async () => {
    const replies = new PanelReplies();
    const manifest = { space: '/work', panel: 'p', manifestHash: 'ab' } as ExecutionManifest;
    replies.onEvent({ kind: 'manifest', hostId: 'h1', request: req(1), manifest });
    await expect(replies.waitManifest('h1', req(1))).resolves.toBe(manifest);
    const waiting = replies.waitManifest('h1', req(2));
    replies.onEvent(failure(2));
    await expect(waiting).rejects.toMatchObject({ code: 'unknown_panel' });
  });

  it('waitDone_accepts_approved', async () => {
    const replies = new PanelReplies();
    const waiting = replies.waitDone('h1', req(1));
    replies.onEvent({
      kind: 'approved',
      hostId: 'h1',
      request: req(1),
      space: '/work',
      panel: 'p',
      manifestHash: 'ab',
    });
    await expect(waiting).resolves.toBeUndefined();
    replies.onEvent({
      kind: 'manifest',
      hostId: 'h1',
      request: req(2),
      manifest: { space: '/work', panel: 'p', manifestHash: 'ab' } as ExecutionManifest,
    });
    await expect(replies.waitDone('h1', req(2))).rejects.toBeInstanceOf(PanelRequestError);
  });

  it('waitCreated resolves with the new panel ID, and rejects any other reply', async () => {
    const replies = new PanelReplies();
    const created = replies.waitCreated('h1', req(1));
    replies.onEvent({ kind: 'created', hostId: 'h1', request: req(1), space: '/work', panel: 'panel-3' });
    await expect(created).resolves.toBe('panel-3');
    replies.onEvent(done('closed', 2));
    await expect(replies.waitCreated('h1', req(2))).rejects.toMatchObject({
      code: null,
      message: 'The host sent an unexpected reply.',
    });
  });

  it('waitFiles resolves with the files, and rejects any other reply', async () => {
    const replies = new PanelReplies();
    const listed = replies.waitFiles('h1', req(1));
    replies.onEvent({ kind: 'files', hostId: 'h1', request: req(1), space: '/work', files: ['a.md'], truncated: true });
    await expect(listed).resolves.toEqual({ files: ['a.md'], truncated: true });
    replies.onEvent(done('closed', 2));
    await expect(replies.waitFiles('h1', req(2))).rejects.toMatchObject({
      message: 'The host sent an unexpected reply.',
    });
  });

  it('waitCreated and waitSettingSaved reject with the daemon code of an error', async () => {
    const replies = new PanelReplies();
    const created = replies.waitCreated('h1', req(1));
    replies.onEvent({ ...failure(1), code: 'panel_limit' } as PanelsChanged);
    await expect(created).rejects.toMatchObject({ code: 'panel_limit' });
    const saved = replies.waitSettingSaved('h1', req(2));
    replies.onEvent({ ...failure(2), code: 'setting_conflict' } as PanelsChanged);
    await expect(saved).rejects.toMatchObject({ code: 'setting_conflict' });
  });

  it('waitSettingSaved resolves with whether the approval was recorded', async () => {
    const replies = new PanelReplies();
    replies.onEvent({
      kind: 'setting_saved',
      hostId: 'h1',
      request: req(3),
      space: '/work',
      key: 'gh.state',
      approved: false,
    });
    await expect(replies.waitSettingSaved('h1', req(3))).resolves.toEqual({ approved: false });
    replies.onEvent(panel(4));
    await expect(replies.waitSettingSaved('h1', req(4))).rejects.toMatchObject({ code: null });
  });

  it('ignores a space_plugins event, and does not buffer it as a reply', async () => {
    const replies = new PanelReplies();
    const wait = replies.waitCreated('h1', req(1));
    replies.onEvent({
      kind: 'space_plugins',
      hostId: 'h1',
      request: req(1),
      plugins: {
        space: '/work',
        plugins: [],
        skipped: [],
        settings: { state: 'missing', values: new Map(), reason: null },
      },
    });
    replies.onEvent({ kind: 'created', hostId: 'h1', request: req(1), space: '/work', panel: 'p' });
    await expect(wait).resolves.toBe('p');
  });
});
