import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, expect, it, vi } from 'vitest';
import { createTauriPanelPort } from '../../src/ipc/panels';
import { parseDecimalU64 } from '../../src/model/ids';
import { type DetailCall, type DetailView, type ExecutionManifest, type PanelResultContent } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { forgetPopupDiffs } from '../../src/panels/panelViewMemory';
import { DetailModal } from '../../src/shell/DetailModal';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { thread } from '../support/reviewThreads';
import { HOST_A } from '../support/snapshots';
import { FakeResizeObserver } from '../support/terminalDom';
import { diffBox, geometry } from '../support/viewGeometry';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const scope = { hostId: HOST_A, nativeSession: parseDecimalU64('1'), space: '/work' };
const zero = parseDecimalU64('0');
const hash = (slot: number) => ['ab', 'cd', 'ef'][slot]!.repeat(32);
const kind = (name: string): JsonObject => JSON.parse(readFileSync(
  resolve(import.meta.dirname, `../../../../crates/combined/src/core/kinds/${name}.json`), 'utf8',
));

const manifestHash = 'de'.repeat(32);
const ref = { backend: 'github', site: 'github.com', scope: 'elsewhere/repo', id: '17' };
const issue = { ref, title: 'Input retained when rerunning', state: 'open', assignees: [], labels: [],
  updated_at: '2026-01-01T00:00:00Z', url: 'https://github.com/elsewhere/repo/issues/17' };
const pr = { ...issue, title: 'Make the keyboard flow predictable', author: 'maintainer', head: 'topic', base: 'main',
  url: 'https://github.com/elsewhere/repo/pull/17' };

function view(slot: number, name: string, schema: string, changes: Partial<DetailView> = {}): DetailView {
  return {
    panel: `@detail/2/${slot}`, title: name === 'pr-detail' ? 'Pull request detail' : kind(name).title as string,
    error: null, state: 'validated',
    plugin: { reference: `github@2/${name}`, kind: { id: `combine/${name}`, hash: hash(slot) },
      manifestHash, refresh: { policy: 'interval', intervalSecs: 60 },
      announcement: {
        resultId: parseDecimalU64(String(10 + slot)), generation: parseDecimalU64('4'), targetGeneration: parseDecimalU64('4'),
        descriptorHash: '7a'.repeat(32), recordType: schema, bytes: 200, records: 1, errors: 0, recordsCapped: false,
        asOfMs: Date.now(), finishedMs: Date.now(), mark: 'current',
      } },
    ...changes,
  };
}

function result(source: DetailView, records: JsonObject[], extra: Record<string, unknown> = {},
  id = source.plugin.announcement!.resultId): PanelResultContent {
  const { recordType, descriptorHash } = source.plugin.announcement!;
  return {
    space: scope.space, panel: source.panel, resultId: id, descriptorHash, kindHash: source.plugin.kind!.hash,
    descriptor: parseDescriptor({ record_type: recordType })!,
    result: parseResult({ schema: recordType, records, ...extra })!, appended: zero, linesDropped: zero,
  };
}

it('32b: keeps the line through wrap in the modal, and keeps wrap, but not the line, in the next one', async () => {
  const diff = view(2, 'diff', 'combine/diff@1');
  const records = [{ path: 'src/config.ts', patch: widePatch, truncated: false }];
  const lineHeight = (row: HTMLElement) => (row.closest('[data-wrap]') === null ? 18 : 36);
  for (let opening = 0; opening < 2; opening += 1) {
    const modal = renderModal([diff]);
    const sized = geometry({
      height: 160, width: 440, line: lineHeight, size: (_index, row) => {
        const last = row.querySelector('.combine-view__diff-lines')?.lastElementChild as HTMLElement | null | undefined;
        const box = last == null ? null : diffBox(last, lineHeight);
        return box === null ? 28 : box.top + box.height;
      },
    });
    await modal.draw(diff, 'diff', records);
    const wrap = await screen.findByRole('button', { name: 'Wrap long lines' });
    expect(wrap.getAttribute('aria-pressed')).toBe(String(opening === 1));
    const list = screen.getByTestId<HTMLDivElement>('view-list');
    const line = () => list.querySelector<HTMLElement>('.combine-view__diff-row[data-new-line="30"]')!;
    const settle = () => { for (let pass = 0; pass < 3; pass += 1) sized.notify(); };
    settle();
    expect(list.scrollTop).toBe(0);
    list.scrollTop = line().getBoundingClientRect().top - 28;
    fireEvent.scroll(list);
    settle();
    expect(line().getBoundingClientRect().top).toBe(28);
    fireEvent.click(wrap);
    settle();
    expect(wrap.getAttribute('aria-pressed')).toBe(String(opening === 0));
    expect(line().getBoundingClientRect().top).toBe(28);
    modal.unmount();
    vi.restoreAllMocks();
  }
});

function renderModal(views: readonly DetailView[]) {
  vi.stubGlobal('ResizeObserver', FakeResizeObserver);
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(440);
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(160);
  const port = new MemoryPanelPort();
  const close = vi.fn();
  const claim = vi.fn(() => true);
  const dialog = (next: readonly DetailView[]) => <DetailModal scope={scope} views={next} port={port}
    onClose={close} claim={claim} />;
  const rendered = render(dialog(views));
  async function draw(source: DetailView, name: string, records: JsonObject[], extra = {}) {
    await waitFor(() => expect(port.resultSends.at(-1)?.panel).toBe(source.panel));
    await act(async () => port.resultSends.at(-1)!.resolve(result(source, records, extra)));
    await waitFor(() => expect(port.kindSends.at(-1)?.hash).toBe(source.plugin.kind!.hash));
    await act(async () => port.kindSends.at(-1)!.resolve(kind(name)));
  }
  return { ...rendered, port, close, claim, draw, update: (next: readonly DetailView[]) => rendered.rerender(dialog(next)) };
}

afterEach(() => { forgetPopupDiffs(); vi.unstubAllGlobals(); vi.restoreAllMocks(); vi.useRealTimers(); });

it.each(['github', 'jira', 'linear'] as const)('draws the existing issue detail View for the supplied %s fill', async (backend) => {
  const source = view(0, 'issue-detail', 'combine/issue_detail@1');
  source.plugin.reference = `${backend}@${backend === 'linear' ? 1 : 2}/issue-detail`;
  const modal = renderModal([source]);
  const heldIssue = { ...issue, ref: { ...ref, backend, id: backend === 'jira' ? 'APP-17' : '17' } };
  await modal.draw(source, 'issue-detail', [{ issue: heldIssue, body_markdown: '## Repro steps', comments: [] }]);
  expect(await screen.findByText(heldIssue.title)).toBeTruthy();
  expect(screen.getByRole('heading', { name: 'Repro steps' })).toBeTruthy();
  expect(screen.queryByRole('tablist')).toBeNull();
  expect(modal.port.reports).toEqual([]);
  expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Issue detail' }));
});

// Use this scenario in a layout-capable fixture at 480 × 320 CSS px: select Diff,
// scroll the detail body vertically, then the focusable Patch region horizontally.
// The heading, tabs and Close should stay put; jsdom below checks structure, not geometry.
const longTitle = 'Review the database compatibility changes for the configuration migration and follow-up import';
const longError = 'One path could not load the matching base revision. '.repeat(5).trim();
const widePatch = [
  'diff --git a/src/config.ts b/src/config.ts', '--- a/src/config.ts', '+++ b/src/config.ts', '@@ -0,0 +1,90 @@',
  ...Array.from({ length: 90 }, (_, i) => `+const field${i} = "${'configurationValue'.repeat(20)}";`),
].join('\n');

it('draws only the active shipped PR View, including a clipped wide Diff and later page', async () => {
  const detail = view(0, 'pr-detail', 'combine/pull_request_detail@1', { title: longTitle });
  const checks = view(1, 'checks', 'combine/check@1');
  const diff = view(2, 'diff', 'combine/diff@1', { state: 'failed',
    error: { code: 'loader_failed', message: longError, line: null, column: null, snippet: null } });
  diff.plugin.announcement = { ...diff.plugin.announcement!, mark: 'failed' };
  const modal = renderModal([detail, checks, diff]);
  await modal.draw(detail, 'pr-detail', [{ pull_request: pr, body_markdown: 'Careful review', comments: [] }]);
  expect(await screen.findByText(pr.title)).toBeTruthy();
  expect(modal.port.resultSends).toHaveLength(1);

  const detailTab = screen.getByRole('tab', { name: 'Detail' });
  const checksTab = screen.getByRole('tab', { name: 'Checks' });
  const diffTab = screen.getByRole('tab', { name: 'Diff' });
  detailTab.focus();
  fireEvent.keyDown(detailTab, { key: 'ArrowRight' });
  expect(document.activeElement).toBe(checksTab);
  expect(detailTab.getAttribute('aria-selected')).toBe('true');
  expect(modal.port.resultSends).toHaveLength(1);
  fireEvent.keyDown(checksTab, { key: 'Enter' });
  await modal.draw(checks, 'checks', [{ name: 'Mac checks', state: 'success', subject: { type: 'pull_request', ref } }]);
  expect(await screen.findByText('Mac checks')).toBeTruthy();
  expect(screen.queryByText(pr.title)).toBeNull();
  fireEvent.keyDown(checksTab, { key: 'End' });
  expect(document.activeElement).toBe(diffTab);
  fireEvent.keyDown(diffTab, { key: ' ' });
  await modal.draw(diff, 'diff', [{ path: 'src/config.ts', patch: widePatch, truncated: true }],
    { page: { next_cursor: 'page-2', truncated: false } });
  expect(await screen.findByText('partly loaded')).toBeTruthy();
  expect(screen.queryByText('Mac checks')).toBeNull();
  expect(screen.getByRole('heading', { name: longTitle })).toBeTruthy();
  const close = screen.getByRole('button', { name: 'Close' });
  expect([close.textContent, close.className, close.title]).toEqual(['×', 'popup-close', 'Close']);
  const body = screen.getByTestId('detail-body');
  expect(within(body).getByRole('alert').textContent).toContain(longError);
  expect(within(body).getByRole('region', { name: 'Patch: src/config.ts' }).tabIndex).toBe(0);

  diff.plugin.announcement = { ...diff.plugin.announcement!, mark: 'current' };
  const currentDiff = { ...diff, state: 'validated', error: null } satisfies DetailView;
  modal.update([detail, checks, currentDiff]);
  fireEvent.click(await screen.findByRole('button', { name: 'Load more' }));
  expect(modal.port.pageRequests[0]).toMatchObject({ panel: diff.panel, cursor: 'page-2' });
  const later = parseDecimalU64('13');
  await act(async () => modal.port.pageRequests[0]!.resolve({ outcome: 'published', resultId: later }));
  const paged = { ...currentDiff, plugin: { ...currentDiff.plugin,
    announcement: { ...currentDiff.plugin.announcement!, laterPages: [later] } } };
  modal.update([detail, checks, paged]);
  await waitFor(() => expect(modal.port.resultSends.at(-1)?.resultId).toBe(later));
  await act(async () => modal.port.resultSends.at(-1)!.resolve(result(paged,
    [{ path: 'src/import.ts', patch: '', truncated: false }], { page: { next_cursor: null, truncated: true } }, later)));
  expect(await screen.findByText('src/import.ts')).toBeTruthy();
  expect(screen.getByText('partly loaded')).toBeTruthy();
  fireEvent.click(detailTab);
  await waitFor(() => expect(modal.port.resultSends.at(-1)?.panel).toBe(detail.panel));
  expect(screen.queryByRole('region', { name: /^Patch/ })).toBeNull();
  fireEvent.click(diffTab);
  await modal.draw(paged, 'diff', [{ path: 'src/config.ts', patch: widePatch, truncated: true }],
    { page: { next_cursor: 'page-2', truncated: false } });
  await waitFor(() => expect(modal.port.resultSends.at(-1)?.resultId).toBe(later));
  await act(async () => modal.port.resultSends.at(-1)!.resolve(result(paged,
    [{ path: 'src/import.ts', patch: '', truncated: false }], { page: { next_cursor: null, truncated: true } }, later)));
  expect(await screen.findByText('src/import.ts')).toBeTruthy();
  expect(modal.port.pageRequests).toHaveLength(1);
});

it('30 and 33: shows the reviewers’ threads again, and closed, in the next popup', async () => {
  const diff = view(2, 'diff', 'combine/diff@1');
  const record = { path: 'src/config.ts', patch: widePatch, truncated: false, threads: {
    total: 1, all: { total: 1, loaded: 1 }, items: [thread('t', 1, { resolved: true })],
  } } as unknown as JsonObject;
  const card = () => document.querySelector<HTMLElement>('[data-thread="t"]');
  for (let opening = 0; opening < 2; opening += 1) {
    const modal = renderModal([diff]);
    await modal.draw(diff, 'diff', [record]);
    const reviews = await screen.findByRole('button', { name: /^Reviews/ });
    expect(card()!.dataset.finished).toBe('true');
    fireEvent.click(within(card()!).getByRole('button'));
    await waitFor(() => expect(card()!.dataset.finished).toBeUndefined());
    fireEvent.click(reviews);
    expect(card()).toBeNull();
    modal.unmount();
  }
});

it('32a: folds a file in the modal, and names and reaches its Patch region', async () => {
  const diff = view(2, 'diff', 'combine/diff@1');
  const modal = renderModal([diff]);
  await modal.draw(diff, 'diff', [{ path: 'src/config.ts', patch: widePatch, truncated: false }]);
  const header = await screen.findByRole('button', { name: 'src/config.ts' });
  const body = screen.getByTestId('detail-body');
  const panel = body.querySelector<HTMLElement>('.data-panel')!;
  // The list is the modal's one scroller, filling the panel.
  expect([panel.dataset.fill, body.querySelector<HTMLElement>('[data-testid="view-list"]')!.dataset.fill])
    .toEqual(['true', 'true']);
  const region = within(body).getByRole('region', { name: 'Patch: src/config.ts' });
  expect(region.tabIndex).toBe(0);
  act(() => region.focus());
  expect(document.activeElement).toBe(region);
  fireEvent.click(header);
  expect(header.getAttribute('aria-expanded')).toBe('false');
  expect(within(body).queryByRole('region', { name: /^Patch/ })).toBeNull();
  expect(document.activeElement).toBe(header.closest('li'));
  fireEvent.click(header);
  expect(within(body).getByRole('region', { name: 'Patch: src/config.ts' }).tabIndex).toBe(0);
});

it('32c: Escape from a line returns to its file, and the next Escape closes the modal', async () => {
  const diff = view(2, 'diff', 'combine/diff@1');
  const modal = renderModal([diff]);
  geometry({ height: 160, width: 440, line: () => 18 });
  await modal.draw(diff, 'diff', [{ path: 'src/config.ts', patch: widePatch, truncated: false }]);
  const region = await screen.findByRole('region', { name: 'Patch: src/config.ts' });
  act(() => region.focus());
  fireEvent.keyDown(region, { key: 'ArrowDown' });
  const line = document.activeElement!;
  expect(line.getAttribute('aria-label')).toMatch(/^Added, line 1:/);
  expect(fireEvent.keyDown(line, { key: 'Escape' })).toBe(false);
  expect(modal.close).not.toHaveBeenCalled();
  const file = region.closest('li')!;
  expect(document.activeElement).toBe(file);
  fireEvent.keyDown(file, { key: 'Escape' });
  expect(modal.close).toHaveBeenCalledTimes(1);
});

it('shows ordinary loading, empty and failed-without-result states without approving', async () => {
  const source = view(0, 'issue-detail', 'combine/issue_detail@1');
  const modal = renderModal([{ ...source, state: 'fetching', plugin: { ...source.plugin, announcement: null } }]);
  expect(screen.getByText('Loading…')).toBeTruthy();
  modal.update([source]);
  await modal.draw(source, 'issue-detail', []);
  expect(await screen.findByText('No issue selected.')).toBeTruthy();
  modal.update([{ ...source, state: 'failed', error: { code: 'loader_failed', message: 'no result today',
    line: null, column: null, snippet: null }, plugin: { ...source.plugin, announcement: null } }]);
  expect(screen.getByText('no result today')).toBeTruthy();
  expect(modal.port.actions).toEqual([]);
});

const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

type NativeOperation = DetailCall['type'] | 'adopt' | 'retire';

async function mountNativeDetail(
  ackDelays: Partial<Record<NativeOperation, number>> = {},
  state: 'validated' | 'untrusted' = 'validated',
) {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  vi.stubGlobal('ResizeObserver', FakeResizeObserver);
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(440);
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(160);
  const fixture = (file: string) => JSON.parse(readFileSync(resolve(import.meta.dirname, '../fixtures', file), 'utf8'));
  const { commands, detailSelectionInvoke: selection, detailModalCallInvokes: calls, detailModal: events } =
    fixture('ipc-contract.json');
  const { detail: { token: _fixtureToken, ...source }, ...mutation } = selection.args;
  const scope = { hostId: mutation.hostId, nativeSession: mutation.nativeSession, space: mutation.space };
  // Keep the fixture's request IDs for its original calls; repeated calls need distinct IDs.
  const ackFor = (operation: NativeOperation, callId: number | undefined) => {
    const { args, ack } = calls[operation];
    return callId === undefined || args.call.callId === callId ? ack : String(BigInt(ack) + BigInt(callId) * 100n);
  };
  let dispatch!: (payload: unknown) => void;
  listen.mockReset().mockImplementation(async (_name, handler) => {
    dispatch = (payload) => handler({ payload });
    return () => undefined;
  });
  let token!: string;
  invoke.mockReset().mockImplementation(async (command, args) => {
    if (command === commands.setSelection) {
      token = args.detail.token;
      return selection.ack;
    }
    const operation: NativeOperation = args.call.type;
    const delay = ackDelays[operation];
    const ack = ackFor(operation, args.call.callId);
    if (delay !== undefined) {
      return new Promise((resolve) => setTimeout(() => resolve(ack), delay));
    }
    return ack;
  });
  const emit = (event: Record<string, unknown>) => dispatch({ ...event, token });
  const deliver = (envelope: Record<string, unknown>) => act(async () => emit(envelope));
  const deliverReply = (envelope: typeof events.result, callId = envelope.event.callId, payload = {}) =>
    deliver({ ...envelope, event: { ...envelope.event, callId, payload: {
      ...envelope.event.payload, request: ackFor(envelope.event.operation, callId), ...payload,
    } } });
  const deliverError = (operation: DetailCall['type'], callId: number) => {
    const envelope = events.errors[operation];
    return deliver({ ...envelope, event: { ...envelope.event, callId } });
  };
  const call = (operation: NativeOperation, overrides: Record<string, unknown> = {}) => {
    const args = calls[operation].args;
    return [commands.detailModalCall, { ...args, token, call: { ...args.call, ...overrides } }];
  };
  const port = createTauriPanelPort();
  const update = vi.fn<(views: readonly DetailView[]) => void>();
  const owner = port.beginDetail!(scope, source, update);
  const stop = await port.onPanelsEvent((event) => { if (event.kind === 'selection_reply') owner.receipt(event); });
  const opening = owner.adopt(() => true);
  await owner.enqueue(mutation, () => true);
  const [offered] = events.stateActive.event.views;
  const { laterPages: _laterPages, ...announcement } = offered.plugin.announcement;
  const stateWith = (announcement: unknown) => ({
    ...events.stateActive, event: { type: 'state', views: [
      { ...offered, state, error: null, plugin: { ...offered.plugin, announcement } },
    ] },
  });
  emit(stateWith(state === 'validated' ? announcement : null));
  dispatch(fixture('panels-event.json').selectionApplied);
  emit(events.admissionOpened);
  const claim = vi.fn(() => owner.claim() !== null);
  const onClose = () => owner.retire();
  const dialog = (views: readonly DetailView[]) =>
    <DetailModal scope={scope} views={views} port={owner.port} claim={claim} onClose={onClose} />;
  const mounted = render(dialog(await opening));
  stop();
  update.mockImplementation((views) => mounted.rerender(dialog(views)));
  await advance(0);
  const openingCalls = [
    [commands.setSelection, { ...mutation, detail: { ...source, token } }],
    call('adopt'), ...(state === 'validated' ? [call('get_panel_result')] : []),
  ];
  expect(invoke.mock.calls).toEqual(openingCalls);

  const resultEvent = events.result.event;
  const kindEvent = events.kind.event;
  const { result } = resultEvent.payload;
  // Use the fixture's correlation and row, with a kind that renders that row.
  const replyResult = ({
    callId = resultEvent.callId, resultId = result.resultId, records = result.result.records, page,
  }: { callId?: number; resultId?: string; records?: JsonObject[]; page?: { next_cursor: string | null; truncated: boolean } } = {}) =>
    deliverReply(events.result, callId, {
      result: { ...result, resultId, kindHash: kindEvent.payload.hash, result: { ...result.result, records, page } },
    });
  const replyKind = (kind: JsonObject = {}, authored: JsonObject = {}) =>
    deliverReply(events.kind, kindEvent.callId, {
      definitionJson: JSON.stringify({
        version: 1, title: 'Issues', record: result.result.schema, ...kind,
        view: { node: 'list', item: { node: 'text', value: '/title' }, ...authored },
      }),
    });
  const reply = async () => { await replyResult(); await replyKind(); };
  return { ...mounted, owner, claim, update, openingCalls, call, reply, replyResult, replyKind,
    title: result.result.records[0].title, deliver, deliverReply, deliverError, events, announcement, stateWith };
}

it('draws a private result after the old 30 s deadline without a new snapshot or activation', async () => {
  const modal = await mountNativeDetail();
  const close = screen.getByTestId('detail-close');
  close.focus();
  expect(screen.getByText('Loading…')).toBeTruthy();
  expect(screen.queryByText(modal.title)).toBeNull();
  await advance(31_000);
  await modal.reply();
  expect(screen.getByText(modal.title)).toBeTruthy();
  await advance(30_000);
  expect(invoke.mock.calls).toEqual([...modal.openingCalls, modal.call('get_kind')]);
  expect(modal.update).not.toHaveBeenCalled();
  expect(modal.claim).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(close);
});

it('draws a paired private kind after the old 30 s deadline without a new snapshot or activation', async () => {
  const modal = await mountNativeDetail();
  const close = screen.getByTestId('detail-close');
  close.focus();
  await modal.replyResult();
  expect(invoke.mock.calls).toEqual([...modal.openingCalls, modal.call('get_kind')]);
  expect(screen.queryByText(modal.title)).toBeNull();
  await advance(31_000);
  await modal.replyKind();
  expect(screen.getByText(modal.title)).toBeTruthy();
  await advance(30_000);
  expect(invoke.mock.calls).toEqual([...modal.openingCalls, modal.call('get_kind')]);
  expect(modal.update).not.toHaveBeenCalled();
  expect(modal.claim).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(close);
});

it('retires an unanswered private result 60 s after its ack and ignores late data', async () => {
  const modal = await mountNativeDetail({ get_panel_result: 10_000 });
  const close = screen.getByTestId('detail-close');
  close.focus();
  await advance(10_000);
  await advance(59_999);
  expect(modal.owner.isLive()).toBe(true);
  expect(invoke.mock.calls).toEqual(modal.openingCalls);
  await advance(1);
  expect(modal.owner.isLive()).toBe(false);
  expect(modal.update).toHaveBeenCalledExactlyOnceWith([]);
  expect(screen.getByText('This detail is no longer available.')).toBeTruthy();
  await modal.reply();
  expect(screen.queryByText(modal.title)).toBeNull();
  expect(invoke.mock.calls).toEqual([...modal.openingCalls, modal.call('retire')]);
  expect(document.activeElement).toBe(close);
});

it('still times out a private result whose invoke has not acknowledged by 30 s', async () => {
  const modal = await mountNativeDetail({ get_panel_result: 31_000 });
  await advance(29_999);
  expect(screen.getByText('Loading…')).toBeTruthy();
  await advance(1);
  expect(screen.getByText(/Couldn't load the result: No reply from the detail view/)).toBeTruthy();
  await advance(61_000);
  await modal.reply();
  expect(modal.owner.isLive()).toBe(true);
  expect(invoke.mock.calls).toEqual(modal.openingCalls);
  expect(screen.queryByText(modal.title)).toBeNull();
});

it('cancels the result watchdog when the mounted View aborts its pull', async () => {
  const modal = await mountNativeDetail();
  modal.unmount();
  await advance(60_000);
  await modal.reply();
  expect(modal.owner.isLive()).toBe(true);
  expect(modal.update).not.toHaveBeenCalled();
  expect(invoke.mock.calls).toEqual(modal.openingCalls);
});

it('retires an unanswered private kind 60 s after its ack and ignores the stale definition', async () => {
  const modal = await mountNativeDetail({ get_kind: 10_000 });
  await modal.replyResult();
  await advance(69_999);
  expect(modal.owner.isLive()).toBe(true);
  expect(modal.update).not.toHaveBeenCalled();
  await advance(1);
  expect(modal.owner.isLive()).toBe(false);
  expect(modal.update).toHaveBeenCalledExactlyOnceWith([]);
  expect(screen.getByText('This detail is no longer available.')).toBeTruthy();
  await modal.replyKind();
  expect(screen.queryByText(modal.title)).toBeNull();
  expect(invoke.mock.calls).toEqual([...modal.openingCalls, modal.call('get_kind'), modal.call('retire')]);
});

it('does not arm a kind watchdog when the View aborts before the ack', async () => {
  const modal = await mountNativeDetail({ get_kind: 10_000 });
  await modal.replyResult();
  modal.unmount();
  await advance(10_000);
  await modal.replyKind();
  await advance(60_000);
  expect(modal.owner.isLive()).toBe(true);
  expect(modal.update).not.toHaveBeenCalled();
  expect(invoke.mock.calls).toEqual([...modal.openingCalls, modal.call('get_kind')]);
});

async function mountNativePage(ackDelay = 10_000) {
  const modal = await mountNativeDetail({ request_page: ackDelay });
  const page = modal.events.pagePublished;
  await modal.replyResult({ page: { next_cursor: 'next', truncated: false } });
  await modal.replyKind({ paging: { mode: 'append', key: '/title' } }, { paging: 'button' });
  const requestPage = vi.spyOn(modal.owner.port, 'requestPage');
  fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
  const pageCallId = 3;
  const pageCalls = [...modal.openingCalls, modal.call('get_kind'), modal.call('request_page', { callId: pageCallId })];
  expect(invoke.mock.calls).toEqual(pageCalls);
  expect(screen.getByTestId('view-load-more').getAttribute('aria-busy')).toBe('true');
  const laterId = page.event.payload.resultId;
  return { ...modal, laterId, pageCalls, requestPage,
    publishPage: () => modal.deliverReply(page, pageCallId),
    announcePage: () => modal.deliver(modal.stateWith({ ...modal.announcement, laterPages: [laterId] })),
  };
}

it('receives the original private cursor reply near its deadline and appends the later result after 30 s', async () => {
  const modal = await mountNativePage();
  const close = screen.getByTestId('detail-close');
  close.focus();
  const draw = screen.getByTestId('kind-result-view');
  await advance(119_999);
  expect(screen.getByTestId('view-load-more').getAttribute('aria-busy')).toBe('true');
  expect(invoke.mock.calls).toEqual(modal.pageCalls);
  expect(modal.update).not.toHaveBeenCalled();
  await modal.publishPage();
  await expect(modal.requestPage.mock.results[0]!.value).resolves.toEqual({
    outcome: 'published', resultId: modal.laterId,
  });
  await modal.announcePage();
  const appendedCalls = [
    ...modal.pageCalls, modal.call('get_panel_result', { callId: 4, resultId: modal.laterId }),
  ];
  expect(invoke.mock.calls).toEqual(appendedCalls);
  await advance(31_000);
  expect(screen.getByText(modal.title)).toBeTruthy();
  expect(screen.getByTestId('view-load-more').getAttribute('aria-busy')).toBe('true');
  await modal.replyResult({ callId: 4, resultId: modal.laterId, records: [{ title: 'The next issue', state: 'open' }],
    page: { next_cursor: null, truncated: false } });
  expect(screen.getByTestId('kind-result-view')).toBe(draw);
  expect(screen.getByText(modal.title)).toBeTruthy();
  expect(screen.getByText('The next issue')).toBeTruthy();
  expect(screen.queryByTestId('view-load-more')).toBeNull();
  await advance(30_000);
  expect(invoke.mock.calls).toEqual(appendedCalls);
  expect(modal.update).toHaveBeenCalledTimes(1); // Only the later-page offer.
  expect(modal.claim).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(close);
});

it('retires an acknowledged private cursor at 120 s from invoke, not from ack', async () => {
  const modal = await mountNativePage();
  await advance(119_999);
  expect(modal.owner.isLive()).toBe(true);
  expect(screen.getByTestId('view-load-more').getAttribute('aria-busy')).toBe('true');
  await advance(1);
  expect(modal.owner.isLive()).toBe(false);
  expect(screen.getByText('This detail is no longer available.')).toBeTruthy();
  await modal.publishPage();
  await modal.announcePage();
  expect(modal.update).toHaveBeenCalledExactlyOnceWith([]);
  expect(invoke.mock.calls).toEqual([...modal.pageCalls, modal.call('retire')]);
});

it('drops a pending private cursor immediately on Close without replay or a later pull', async () => {
  const modal = await mountNativePage();
  await advance(31_000);
  fireEvent.click(screen.getByTestId('detail-close'));
  expect(modal.owner.isLive()).toBe(false);
  expect(invoke.mock.calls).toEqual([...modal.pageCalls, modal.call('retire')]);
  await modal.publishPage();
  await modal.announcePage();
  await advance(120_000);
  expect(screen.getByText('This detail is no longer available.')).toBeTruthy();
  expect(modal.update).toHaveBeenCalledExactlyOnceWith([]);
  expect(modal.claim).toHaveBeenCalledTimes(1);
  expect(invoke.mock.calls).toEqual([...modal.pageCalls, modal.call('retire')]);
});

it('retains the ordinary stale and partial notices alongside the matching record', async () => {
  const source = view(0, 'issue-detail', 'combine/issue_detail@1');
  source.plugin.announcement = { ...source.plugin.announcement!, mark: 'stale', errors: 1 };
  const modal = renderModal([source]);
  await modal.draw(source, 'issue-detail', [{ issue, body_markdown: '', comments: [] }],
    { errors: [{ source: 'comments', code: 'timeout', message: 'No comment data' }] });
  expect(await screen.findByText(issue.title)).toBeTruthy();
  expect(screen.getByText('Stale')).toBeTruthy();
  expect(screen.getByText('Some sources failed: comments (timeout). No comment data')).toBeTruthy();
});

it('draws an opted-in future View but cannot use that private View as a selection sender', async () => {
  const source = view(0, 'checks', 'future/item@1', { title: 'Related item' });
  const modal = renderModal([source]);
  await waitFor(() => expect(modal.port.resultSends).toHaveLength(1));
  await act(async () => modal.port.resultSends[0]!.resolve(result(source, [{ title: 'Future item', ref }])));
  await waitFor(() => expect(modal.port.kindSends).toHaveLength(1));
  await act(async () => modal.port.kindSends[0]!.resolve({
    version: 1, record: 'future/item@1', title: 'Related item',
    selection: { sets: 'selected_issue', value: '/ref' },
    view: { node: 'list', item: { node: 'text', value: '/title' }, on: { click: [
      { type: 'select', value: '/ref' }, { type: 'set_state', key: 'private_view', value: '1' },
    ] } },
  }));
  fireEvent.click(await screen.findByText('Future item'));
  expect(modal.port.selections).toEqual([]);
  expect(modal.port.reports).toEqual([]);
  expect(screen.getByRole('heading', { name: 'Related item' })).toBeTruthy();
  const row = screen.getByRole('listitem');
  row.focus();
  fireEvent.keyDown(row, { key: 'Escape' });
  expect(modal.close).toHaveBeenCalledTimes(1);
  expect(modal.port.selections).toEqual([]);
});

it('keeps refresh on the selected private View with its current result and generation', async () => {
  const source = view(0, 'checks', 'future/one@1', { title: 'Follow-up result' });
  const modal = renderModal([source]);
  await waitFor(() => expect(modal.port.resultSends).toHaveLength(1));
  await act(async () => modal.port.resultSends[0]!.resolve(result(source, [{ title: 'Refresh this result' }])));
  await waitFor(() => expect(modal.port.kindSends).toHaveLength(1));
  await act(async () => modal.port.kindSends[0]!.resolve({
    version: 1, record: 'future/one@1', title: 'Follow-up result',
    view: { node: 'list', item: { node: 'text', value: '/title' }, on: { click: [{ type: 'refresh' }] } },
  }));
  const cell = await screen.findByText('Refresh this result');
  const targetGeneration = parseDecimalU64('7');
  modal.update([{ ...source, plugin: { ...source.plugin,
    announcement: { ...source.plugin.announcement!, targetGeneration } } }]);
  fireEvent.click(cell);
  expect(modal.port.refreshRequests).toHaveLength(1);
  expect(modal.port.refreshRequests[0]).toMatchObject({ ...scope, panel: source.panel,
    resultId: source.plugin.announcement!.resultId, targetGeneration, provenance: 'gesture' });
  await act(async () => modal.port.refreshRequests[0]!.resolve({ outcome: 'admitted' }));
  expect(modal.port.selections).toEqual([]);
  expect(modal.port.reports).toEqual([]);
});

it('does not replay a refused private View refresh without a fresh gesture', async () => {
  const modal = await mountNativeDetail();
  const refresh = vi.spyOn(modal.owner.port, 'requestPanelRefresh');
  await modal.replyResult();
  await modal.replyKind({}, { on: { click: [{ type: 'refresh' }] } });
  const row = screen.getByText(modal.title);
  const refreshCall = (callId: number) =>
    modal.call('request_panel_refresh', { callId, targetGeneration: modal.announcement.targetGeneration });
  const afterFirstGesture = [...modal.openingCalls, modal.call('get_kind'), refreshCall(3)];
  fireEvent.click(row);
  expect(invoke.mock.calls).toEqual(afterFirstGesture);
  await modal.deliverError('request_panel_refresh', 3);
  await expect(refresh.mock.results[0]!.value).rejects.toMatchObject({ code: 'unknown_panel' });
  await advance(60_000);
  expect(invoke.mock.calls).toEqual(afterFirstGesture);
  expect(screen.getByText(modal.title)).toBe(row);
  expect(modal.update).not.toHaveBeenCalled();
  fireEvent.click(row);
  expect(invoke.mock.calls).toEqual([...afterFirstGesture, refreshCall(4)]);
  await modal.deliverReply(modal.events.refreshAdmitted, 4);
  await expect(refresh.mock.results[1]!.value).resolves.toEqual({ outcome: 'admitted' });
});

it('aborts a departing tab’s kind pull and ignores a late definition while another tab draws', async () => {
  const detail = view(0, 'pr-detail', 'combine/pull_request_detail@1');
  const checks = view(1, 'checks', 'combine/check@1');
  const modal = renderModal([detail, checks]);
  await waitFor(() => expect(modal.port.resultSends.at(-1)?.panel).toBe(detail.panel));
  await act(async () => modal.port.resultSends.at(-1)!.resolve(result(detail, [
    { pull_request: pr, body_markdown: 'Late PR tab', comments: [] },
  ])));
  await waitFor(() => expect(modal.port.kindSends).toHaveLength(1));
  const late = modal.port.kindSends[0]!;
  fireEvent.click(screen.getByRole('tab', { name: 'Checks' }));
  expect(late.signal?.aborted).toBe(true);
  await act(async () => late.resolve(kind('pr-detail')));
  await modal.draw(checks, 'checks', [{ name: 'Current Checks tab', state: 'success', subject: { type: 'pull_request', ref } }]);
  expect(await screen.findByText('Current Checks tab')).toBeTruthy();
  expect(screen.queryByText('Late PR tab')).toBeNull();
  expect(screen.queryByText(pr.title)).toBeNull();
});

const shownHash = '11'.repeat(32);
function manifest(panel: string): ExecutionManifest {
  return {
    space: scope.space, panel, manifestHash: shownHash, approved: false,
    manifest: JSON.stringify({ capabilities: { cli: ['github-issue-detail'], mcp: [] }, kind: null, paging: null,
      panel_type: 'issue-detail', params: {}, plugin: { hash: 'cc'.repeat(32), name: 'github', release: '2.2.0', scope: 'host' },
      reads: [], settings: {}, space: scope.space, version: 2 }),
    params: [], unapprovedSettings: [], also: [], everySpace: false,
  };
}

function untrusted() {
  const source = view(0, 'issue-detail', 'combine/issue_detail@1');
  return { ...source, state: 'untrusted' as const, plugin: { ...source.plugin, announcement: null } };
}

it('keeps private manifest and approval refusals in the sheet without replaying either action', async () => {
  const modal = await mountNativeDetail({}, 'untrusted');
  fireEvent.click(screen.getByRole('button', { name: 'Review and approve' }));
  const dialog = screen.getByRole('dialog', { name: /^Approve / });
  const sheet = within(dialog);
  const firstRead = [...modal.openingCalls, modal.call('get_execution_manifest', { callId: 1 })];
  expect(invoke.mock.calls).toEqual(firstRead);
  await modal.deliverError('get_execution_manifest', 1);
  expect(sheet.getByRole('alert').textContent).toBe("Couldn't read what this panel would run: the detail panel is gone");
  expect(sheet.queryByRole('button', { name: 'Approve' })).toBeNull();
  await advance(60_000);
  expect(invoke.mock.calls).toEqual(firstRead);

  fireEvent.click(sheet.getByRole('button', { name: 'Try again' }));
  const retry = [...firstRead, modal.call('get_execution_manifest', { callId: 2 })];
  expect(invoke.mock.calls).toEqual(retry);
  const offered = modal.events.manifest.event.payload.manifest;
  const shown = { ...manifest(offered.panel), manifestHash: offered.manifestHash };
  await modal.deliverReply(modal.events.manifest, 2, { manifest: shown });
  const approve = sheet.getByRole('button', { name: 'Approve' }) as HTMLButtonElement;
  expect(approve.disabled).toBe(false);
  expect(dialog.textContent).toContain(shown.manifestHash);
  fireEvent.click(approve);
  const confirmation = [...retry, modal.call('approve_panel', { callId: 3, manifestHash: shown.manifestHash })];
  expect(invoke.mock.calls).toEqual(confirmation);
  await modal.deliverError('approve_panel', 3);
  expect(sheet.getByRole('alert').textContent).toBe("This panel changed while you were reading, so nothing was approved.");
  expect(sheet.getByRole('button', { name: 'Show the new version' })).toBeTruthy();
  await advance(60_000);
  expect(invoke.mock.calls).toEqual(confirmation);
  expect(modal.owner.isLive()).toBe(true);
  expect(modal.update).not.toHaveBeenCalled();
});

it('gives the manifest sheet sole focus, traps Tab and approves exactly the displayed hash', async () => {
  const source = untrusted();
  const modal = renderModal([source]);
  const opener = screen.getByRole('button', { name: 'Review and approve' });
  fireEvent.click(opener);
  expect(modal.port.actions).toHaveLength(0);
  expect(modal.port.manifestSends[0]).toMatchObject({ panel: source.panel, space: scope.space });
  const sheet = screen.getByRole('dialog', { name: /^Approve / });
  expect(document.activeElement).toBe(within(sheet).getByRole('button', { name: 'Cancel' }));
  expect(screen.getByTestId('detail-modal').closest('[inert]')).not.toBeNull();
  await act(async () => modal.port.manifestSends[0]!.resolve(manifest(source.panel)));
  expect(sheet.textContent).toContain(shownHash);
  // The text that scrolls comes first, so the keyboard can reach it.
  within(sheet).getByRole('region').focus();
  fireEvent.keyDown(document.activeElement!, { key: 'Tab', shiftKey: true });
  const approve = within(sheet).getByRole('button', { name: 'Approve' });
  expect(document.activeElement).toBe(approve);
  fireEvent.click(approve);
  expect(modal.port.actions[0]).toMatchObject({ panel: source.panel, manifestHash: shownHash });
  await act(async () => modal.port.actions[0]!.resolve());
  expect(document.activeElement).toBe(opener);
  expect(modal.close).not.toHaveBeenCalled();
});

it('passive retirement while approving neither restores focus nor takes it back on late success', async () => {
  const source = untrusted();
  const modal = renderModal([source]);
  fireEvent.click(screen.getByRole('button', { name: 'Review and approve' }));
  await act(async () => modal.port.manifestSends[0]!.resolve(manifest(source.panel)));
  fireEvent.click(screen.getByRole('button', { name: 'Approve' }));
  modal.update([]);
  expect(screen.queryByRole('dialog', { name: /^Approve / })).toBeNull();
  expect(screen.getByText('This detail is no longer available.')).toBeTruthy();
  expect(document.activeElement).toBe(document.body);
  await act(async () => modal.port.actions[0]!.resolve());
  expect(document.activeElement).toBe(document.body);
  expect(modal.claim).toHaveBeenCalledTimes(1);
  expect(modal.close).not.toHaveBeenCalled();
  fireEvent.keyDown(document.body, { key: 'Escape' });
  expect(modal.close).toHaveBeenCalledTimes(1);
});

it('does not return focus if approval success and terminal state are committed in the same batch', async () => {
  const source = untrusted();
  const modal = renderModal([source]);
  const opener = screen.getByRole('button', { name: 'Review and approve' });
  fireEvent.click(opener);
  await act(async () => modal.port.manifestSends[0]!.resolve(manifest(source.panel)));
  fireEvent.click(screen.getByRole('button', { name: 'Approve' }));
  const focus = vi.fn();
  const heading = screen.getByRole('heading', { name: 'Issue detail' });
  heading.addEventListener('focus', focus);
  opener.addEventListener('focus', focus);
  await act(async () => {
    modal.port.actions[0]!.resolve();
    await Promise.resolve(); // The explicit return is enqueued, not yet committed.
    modal.update([]);
  });
  expect(screen.getByText('This detail is no longer available.')).toBeTruthy();
  expect(screen.queryByRole('dialog', { name: /^Approve / })).toBeNull();
  expect(focus).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(document.body);
});

it('lets nested controls consume Escape and requires a down/up on the same backdrop', () => {
  const modal = renderModal([untrusted()]);
  const dialog = screen.getByTestId('detail-modal');
  const scrim = dialog.parentElement!;
  const close = screen.getByTestId('detail-close');
  close.addEventListener('keydown', (event) => event.preventDefault(), { once: true });
  fireEvent.keyDown(close, { key: 'Escape' });
  expect(modal.close).not.toHaveBeenCalled();
  fireEvent.pointerDown(dialog, { pointerId: 1, button: 0 });
  fireEvent.pointerUp(scrim, { pointerId: 1, button: 0 });
  fireEvent.click(scrim);
  expect(modal.close).not.toHaveBeenCalled();
  fireEvent.pointerDown(scrim, { pointerId: 2, button: 0 });
  fireEvent.pointerUp(scrim, { pointerId: 2, button: 0 });
  fireEvent.click(scrim);
  expect(modal.close).toHaveBeenCalledTimes(1);
});

it('offers Retry on a private View whose first run failed, through the modal port, without taking the focus', async () => {
  const failing = view(0, 'issue-detail', 'combine/issue_detail@1', { state: 'failed',
    error: { code: 'source_timeout', message: 'gh timed out', line: null, column: null, snippet: null } });
  failing.plugin.announcement = null;
  failing.plugin.failedGeneration = parseDecimalU64('6');
  const modal = renderModal([failing]);
  const heading = screen.getByRole('heading', { name: 'Issue detail' });
  expect(document.activeElement).toBe(heading);
  expect(screen.getByText('gh timed out')).toBeTruthy();
  const retry = screen.getByRole('button', { name: 'Retry' });
  expect(document.activeElement).toBe(heading);
  expect(modal.port.refreshRequests).toHaveLength(0);

  fireEvent.click(retry);
  expect(modal.port.refreshRequests).toHaveLength(1);
  const [sent] = modal.port.refreshRequests;
  expect(sent).toMatchObject({ hostId: HOST_A, nativeSession: scope.nativeSession, space: '/work',
    panel: failing.panel, targetGeneration: '6', provenance: 'gesture' });
  expect(sent).not.toHaveProperty('resultId');
  // A private handle names one target for its life: its Retry names no revision.
  expect(sent).not.toHaveProperty('revision');
  expect(retry.getAttribute('aria-disabled')).toBe('true');
  await act(async () => sent!.resolve({ outcome: 'admitted' }));

  const drawn = view(0, 'issue-detail', 'combine/issue_detail@1');
  modal.update([drawn]);
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
  await modal.draw(drawn, 'issue-detail', [{ issue, body_markdown: 'Fixed', comments: [] }]);
  expect(await screen.findByText(issue.title)).toBeTruthy();
  expect(modal.port.refreshRequests).toHaveLength(1);
});

it('188: Cmd+I shows all of the record from anywhere in the popup, and Escape closes that first', async () => {
  vi.spyOn(navigator, 'platform', 'get').mockReturnValue('MacIntel');
  const source = view(0, 'issue-detail', 'combine/issue_detail@1');
  const modal = renderModal([source]);
  await modal.draw(source, 'issue-detail', [{ issue: { ...issue, native_state: 'triaged' }, body_markdown: '', comments: [] }]);
  const heading = await screen.findByRole('heading', { name: 'Issue detail' });
  expect(document.activeElement).toBe(heading);
  const press = (key: string, more = {}) => fireEvent.keyDown(document.activeElement!, { key, ...more });
  await waitFor(() => expect(screen.getByTestId('kind-result-view').dataset.viewPhase).toBe('drawn'));
  press('i', { metaKey: true });
  const sheet = () => screen.queryByTestId('record-sheet');
  expect(within(sheet()!).getByText('triaged')).toBeTruthy();
  expect(document.activeElement).toBe(heading);
  within(sheet()!).getByRole('button', { name: 'Close' }).focus();
  press('Escape');
  expect([sheet(), document.activeElement, modal.close.mock.calls.length]).toEqual([null, heading, 0]);
  // With the focus nowhere, too.
  press('i', { metaKey: true });
  heading.blur();
  press('Escape');
  expect([sheet(), modal.close.mock.calls.length]).toEqual([null, 0]);
  // So is it opened after a click on the popup's text, which takes no focus.
  press('i', { metaKey: true });
  expect(sheet()).not.toBeNull();
  press('i', { metaKey: true });
  expect(sheet()).toBeNull();
  press('Escape');
  expect(modal.close).toHaveBeenCalledTimes(1);
});

it('188: the sheet takes the part of a long detail that is in sight, and follows its scroll', async () => {
  vi.spyOn(navigator, 'platform', 'get').mockReturnValue('MacIntel');
  const source = view(0, 'issue-detail', 'combine/issue_detail@1');
  const modal = renderModal([source]);
  await modal.draw(source, 'issue-detail', [{ issue, body_markdown: '', comments: [] }]);
  await waitFor(() => expect(screen.getByTestId('kind-result-view').dataset.viewPhase).toBe('drawn'));
  const body = screen.getByTestId('detail-body');
  body.style.overflowY = 'auto';
  const rect = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    if (this === body) return new DOMRect(0, 100, 800, 600);
    if (this.matches('.data-panel')) return new DOMRect(0, 100 - body.scrollTop, 800, 2_500);
    return this.matches('.data-panel-content') ? new DOMRect(0, 130 - body.scrollTop, 800, 2_470) : rect.call(this);
  });
  fireEvent.keyDown(document.activeElement!, { key: 'i', metaKey: true });
  const room = () => document.querySelector<HTMLElement>('.record-sheet-layer')!.style.getPropertyValue('--sheet-room');
  expect(room()).toBe('570px');
  for (const [top, left] of [[900, '600px'], [2_300, '200px']] as const) {
    body.scrollTop = top;
    fireEvent.scroll(body);
    expect(room()).toBe(left);
  }
});
