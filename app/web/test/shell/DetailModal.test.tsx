import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, expect, it, vi } from 'vitest';
import { createTauriPanelPort } from '../../src/ipc/panels';
import { parseDecimalU64 } from '../../src/model/ids';
import { type DetailView, type ExecutionManifest, type PanelResultContent } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DetailModal } from '../../src/shell/DetailModal';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { HOST_A } from '../support/snapshots';
import { FakeResizeObserver } from '../support/terminalDom';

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

afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks(); vi.useRealTimers(); });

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
  expect(await screen.findByText('Patch truncated')).toBeTruthy();
  expect(screen.queryByText('Mac checks')).toBeNull();
  expect(screen.getByRole('heading', { name: longTitle })).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Close' })).toBeTruthy();
  const body = screen.getByTestId('detail-body');
  expect(within(body).getByRole('alert').textContent).toContain(longError);
  expect(within(body).getByRole('region', { name: 'Patch' }).tabIndex).toBe(0);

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
  expect(screen.getByText('Patch truncated')).toBeTruthy();
  fireEvent.click(detailTab);
  await waitFor(() => expect(modal.port.resultSends.at(-1)?.panel).toBe(detail.panel));
  expect(screen.queryByRole('region', { name: 'Patch' })).toBeNull();
  fireEvent.click(diffTab);
  await modal.draw(paged, 'diff', [{ path: 'src/config.ts', patch: widePatch, truncated: true }],
    { page: { next_cursor: 'page-2', truncated: false } });
  await waitFor(() => expect(modal.port.resultSends.at(-1)?.resultId).toBe(later));
  await act(async () => modal.port.resultSends.at(-1)!.resolve(result(paged,
    [{ path: 'src/import.ts', patch: '', truncated: false }], { page: { next_cursor: null, truncated: true } }, later)));
  expect(await screen.findByText('src/import.ts')).toBeTruthy();
  expect(modal.port.pageRequests).toHaveLength(1);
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

async function mountNativeDetail(resultAckDelay = 0) {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  const fixture = (file: string) => JSON.parse(readFileSync(resolve(import.meta.dirname, '../fixtures', file), 'utf8'));
  const { commands, detailSelectionInvoke: selection, detailModalCallInvokes: calls, detailModal: events } =
    fixture('ipc-contract.json');
  const { detail: { token: _fixtureToken, ...source }, ...mutation } = selection.args;
  const scope = { hostId: mutation.hostId, nativeSession: mutation.nativeSession, space: mutation.space };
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
    const operation = args.call.type;
    if (operation === 'get_panel_result' && resultAckDelay > 0) {
      return new Promise((resolve) => setTimeout(() => resolve(calls[operation].ack), resultAckDelay));
    }
    return calls[operation].ack;
  });
  const emit = (event: Record<string, unknown>) => dispatch({ ...event, token });
  const call = (operation: 'adopt' | 'retire' | 'get_panel_result' | 'get_kind') =>
    [commands.detailModalCall, { ...calls[operation].args, token }];
  const port = createTauriPanelPort();
  const update = vi.fn<(views: readonly DetailView[]) => void>();
  const owner = port.beginDetail!(scope, source, update);
  const stop = await port.onPanelsEvent((event) => { if (event.kind === 'selection_reply') owner.receipt(event); });
  const opening = owner.adopt(() => true);
  await owner.enqueue(mutation, () => true);
  const [offered] = events.stateActive.event.views;
  const { laterPages: _laterPages, ...announcement } = offered.plugin.announcement;
  emit({ ...events.stateActive, event: { type: 'state', views: [
    { ...offered, state: 'validated', error: null, plugin: { ...offered.plugin, announcement } },
  ] } });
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
    call('adopt'), call('get_panel_result'),
  ];
  expect(invoke.mock.calls).toEqual(openingCalls);

  const resultEvent = events.result.event;
  const kindEvent = events.kind.event;
  const { result } = resultEvent.payload;
  // Use the fixture's correlation and row, with a kind that renders that row.
  const reply = async () => {
    await act(async () => emit({ ...events.result, event: { ...resultEvent, payload: {
      ...resultEvent.payload, result: { ...result, kindHash: kindEvent.payload.hash },
    } } }));
    await act(async () => emit({ ...events.kind, event: { ...kindEvent, payload: {
      ...kindEvent.payload, definitionJson: JSON.stringify({
        version: 1, title: 'Issues', record: result.result.schema,
        view: { node: 'list', item: { node: 'text', value: '/title' } },
      }),
    } } }));
  };
  return { ...mounted, owner, claim, update, openingCalls, call, reply, title: result.result.records[0].title };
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

it('retires an unanswered private result 60 s after its ack and ignores late data', async () => {
  const modal = await mountNativeDetail(10_000);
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
  const modal = await mountNativeDetail(31_000);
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

it('retains the ordinary stale and partial notices alongside the matching record', async () => {
  const source = view(0, 'issue-detail', 'combine/issue_detail@1');
  source.plugin.announcement = { ...source.plugin.announcement!, mark: 'stale', errors: 1 };
  const modal = renderModal([source]);
  await modal.draw(source, 'issue-detail', [{ issue, body_markdown: '', comments: [] }],
    { errors: [{ source: 'comments', code: 'timeout', message: 'No comment data' }] });
  expect(await screen.findByText(issue.title)).toBeTruthy();
  expect(screen.getByText('Stale')).toBeTruthy();
  expect(screen.getByText('Some sources failed: comments (timeout).')).toBeTruthy();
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
    params: [], unapprovedSettings: [], also: [],
  };
}

function untrusted() {
  const source = view(0, 'issue-detail', 'combine/issue_detail@1');
  return { ...source, state: 'untrusted' as const, plugin: { ...source.plugin, announcement: null } };
}

it('gives the manifest sheet sole focus, traps Tab and approves exactly the displayed hash', async () => {
  const source = untrusted();
  const modal = renderModal([source]);
  const opener = screen.getByRole('button', { name: 'Review and approve' });
  fireEvent.click(opener);
  expect(modal.port.actions).toHaveLength(0);
  expect(modal.port.manifestSends[0]).toMatchObject({ panel: source.panel, space: scope.space });
  const sheet = screen.getByRole('dialog', { name: 'Approve panel' });
  expect(document.activeElement).toBe(within(sheet).getByRole('button', { name: 'Cancel' }));
  expect(screen.getByTestId('detail-modal').closest('[inert]')).not.toBeNull();
  await act(async () => modal.port.manifestSends[0]!.resolve(manifest(source.panel)));
  expect(sheet.textContent).toContain(shownHash);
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
  expect(screen.queryByRole('dialog', { name: 'Approve panel' })).toBeNull();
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
  expect(screen.queryByRole('dialog', { name: 'Approve panel' })).toBeNull();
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
