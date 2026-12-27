import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createTauriPanelPort } from '../../src/ipc/panels';
import { parseDecimalU64 } from '../../src/model/ids';
import type { DetailCall, DetailView } from '../../src/model/panels';
import { DetailModal } from '../../src/shell/DetailModal';
import { shippedManifest } from '../support/shippedManifest';
import { FakeResizeObserver } from '../support/terminalDom';

/**
 * A popup's calls reach the app one after another. One that waits for its turn must not be sent once
 * what asked for it is gone, though the popup itself stays. Here the app takes a call only when told.
 */
const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const fixture = (name: string) => JSON.parse(readFileSync(resolve(import.meta.dirname, '../fixtures', name), 'utf8'));
const { commands, detailSelectionInvoke: selection, detailModal: events } = fixture('ipc-contract.json');
const { detail: { token: _token, ...source }, ...mutation } = selection.args;
const scope = { hostId: mutation.hostId, nativeSession: mutation.nativeSession, space: mutation.space };
const TYPES = ['pr-detail', 'checks', 'diff'] as const;
const handle = (at: number) => `@detail/7/${at}`;
type Sent = { call: DetailCall & { callId: number }; take(): Promise<void> };
let sent: Sent[];
let answer: (at: number, payload: Record<string, unknown>) => Promise<void>;

function viewOf(at: number, changes: Partial<DetailView> = {}, plugin: Partial<DetailView['plugin']> = {}): DetailView {
  return {
    panel: handle(at), title: TYPES[at]!, state: 'untrusted', error: null, ...changes,
    plugin: { reference: `github@2/${TYPES[at]}`, kind: { id: `combine/${TYPES[at]}`, hash: `${at + 1}`.repeat(64) },
      manifestHash: 'a'.repeat(64), refresh: null, announcement: null, ...plugin },
  };
}
const announced = (at: number): DetailView => viewOf(at, { state: 'validated' }, { announcement: {
  resultId: parseDecimalU64(String(10 + at)), generation: parseDecimalU64('4'), targetGeneration: parseDecimalU64('4'),
  descriptorHash: '7a'.repeat(32), recordType: 'combine/check@1', bytes: 200, records: 1, errors: 0, recordsCapped: false,
  asOfMs: 0, finishedMs: 0, mark: 'current',
} });
const failing = viewOf(0, { state: 'failed',
  error: { code: 'source_timeout', message: 'gh timed out', line: null, column: null, snippet: null } },
{ failedGeneration: parseDecimalU64('6') });

async function popup(views: readonly DetailView[]) {
  const port = createTauriPanelPort();
  const owner = port.beginDetail!(scope, source, vi.fn());
  const stop = await port.onPanelsEvent((event) => { if (event.kind === 'selection_reply') owner.receipt(event); });
  const opening = owner.adopt(() => true);
  await owner.enqueue(mutation, () => true);
  emit(events.stateActive);
  emit(fixture('panels-event.json').selectionApplied);
  emit(events.admissionOpened);
  await opening;
  const dialog = (next: readonly DetailView[]) =>
    <DetailModal scope={scope} views={next} port={owner.port} claim={() => owner.claim() !== null} onClose={() => owner.retire()} />;
  const rendered = render(dialog(views));
  await act(async () => {});
  return { owner, stop, update: (next: readonly DetailView[]) => rendered.rerender(dialog(next)) };
}
let emit: (payload: Record<string, unknown>) => void;

beforeEach(() => {
  vi.stubGlobal('ResizeObserver', FakeResizeObserver);
  sent = [];
  let token = '';
  let receive!: (event: { payload: unknown }) => void;
  listen.mockReset().mockImplementation(async (_name, handler) => { receive = handler; return () => undefined; });
  emit = (payload) => receive({ payload: 'token' in payload ? { ...payload, token } : payload });
  const requestOf = (callId: number) => String((1n << 63n) + 100n + BigInt(callId));
  invoke.mockReset().mockImplementation((command, args) => {
    if (command === commands.setSelection) {
      token = args.detail.token;
      return Promise.resolve(selection.ack);
    }
    if (args.call.callId === undefined) return Promise.resolve(null);
    return new Promise((take) => {
      sent.push({ call: args.call, take: () => act(async () => take(requestOf(args.call.callId))) });
    });
  });
  answer = (at, payload) => act(async () => {
    const { call } = sent[at]!;
    emit({ ...events.stateActive, event: { type: 'reply', callId: call.callId, operation: call.type,
      payload: { request: requestOf(call.callId), ...payload } } });
  });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const told = () => sent.map(({ call }) => [call.type, 'panel' in call ? call.panel : null]);
const button = (name: string) => screen.getByRole('button', { name });
const sheet = () => screen.queryByRole('dialog', { name: /^Approve / });
const inSheet = (name: string) => within(sheet()!).getByRole('button', { name });
const manifestReply = (at: number) => ({ manifest: {
  ...shippedManifest('github', TYPES[at]!, { space: scope.space, panel: handle(at) }), manifestHash: `${at + 5}`.repeat(64) } });

/** Opens the sheet and answers what each of its `count` tabs would run. */
async function readSheet(count: number) {
  fireEvent.click(button('Review and approve'));
  await act(async () => {});
  for (let at = 0; at < count; at += 1) {
    await sent[at]!.take();
    await answer(at, manifestReply(at));
  }
  expect(inSheet('Approve').hasAttribute('disabled')).toBe(false);
  sent.length = 0;
}

const CLOSES = [
  ['Cancel', () => fireEvent.click(inSheet('Cancel'))],
  ['Escape', () => fireEvent.keyDown(document.activeElement!, { key: 'Escape' })],
] as const;

it.each(CLOSES)('%s withdraws the approvals of the sheet that haven’t been sent', async (_how, close) => {
  const { owner, stop } = await popup([0, 1, 2].map((at) => viewOf(at)));
  await readSheet(3);
  fireEvent.click(inSheet('Approve'));
  await act(async () => {});
  expect(told()).toEqual([['approve_panel', handle(0)]]);
  close();
  expect(sheet()).toBeNull();
  await sent[0]!.take();
  expect(told()).toEqual([['approve_panel', handle(0)]]);
  // The popup lives on, and what it asks next goes out.
  expect(owner.isLive()).toBe(true);
  fireEvent.click(button('Review and approve'));
  await act(async () => {});
  expect(told().slice(1)).toEqual([['get_execution_manifest', handle(0)]]);
  stop();
});

it('withdraws the approvals not sent when the sheet’s tab goes while the popup stays', async () => {
  const { update, stop } = await popup([0, 1, 2].map((at) => viewOf(at)));
  await readSheet(3);
  fireEvent.click(inSheet('Approve'));
  await act(async () => {});
  update([1, 2].map((at) => viewOf(at)));
  expect(sheet()).toBeNull();
  await sent[0]!.take();
  expect(told()).toEqual([['approve_panel', handle(0)]]);
  stop();
});

it.each(CLOSES)('%s withdraws what the sheet hasn’t read yet', async (_how, close) => {
  const { stop } = await popup([0, 1, 2].map((at) => viewOf(at)));
  fireEvent.click(button('Review and approve'));
  await act(async () => {});
  close();
  await sent[0]!.take();
  expect(told()).toEqual([['get_execution_manifest', handle(0)]]);
  stop();
});

it.each(CLOSES)('%s withdraws a single panel’s approval that waits behind another call', async (_how, close) => {
  const { owner, stop } = await popup([viewOf(0)]);
  await readSheet(1);
  void owner.port.fetchKind(scope.hostId, 'b'.repeat(64)).catch(() => undefined);
  fireEvent.click(inSheet('Approve'));
  await act(async () => {});
  expect(sheet()!.textContent).toContain('Approving…');
  close();
  expect(sheet()).toBeNull();
  await sent[0]!.take();
  expect(told()).toEqual([['get_kind', null]]);
  stop();
});

it('withdraws a single panel’s reading that waits behind another call', async () => {
  const { owner, stop } = await popup([viewOf(0)]);
  void owner.port.fetchKind(scope.hostId, 'b'.repeat(64)).catch(() => undefined);
  fireEvent.click(button('Review and approve'));
  await act(async () => {});
  fireEvent.click(inSheet('Cancel'));
  await sent[0]!.take();
  expect(told()).toEqual([['get_kind', null]]);
  stop();
});

it('withdraws the result a tab hasn’t asked for yet when another tab is chosen', async () => {
  const { owner, update, stop } = await popup([viewOf(0), announced(1)]);
  void owner.port.fetchKind(scope.hostId, 'b'.repeat(64)).catch(() => undefined);
  update([announced(0), announced(1)]);
  await act(async () => {});
  fireEvent.click(screen.getByRole('tab', { name: 'checks' }));
  await act(async () => {});
  await sent[0]!.take();
  expect(told()).toEqual([['get_kind', null], ['get_panel_result', handle(1)]]);
  stop();
});

it('withdraws a Retry that waits when another tab is chosen', async () => {
  const { owner, stop } = await popup([failing, viewOf(1)]);
  void owner.port.fetchKind(scope.hostId, 'b'.repeat(64)).catch(() => undefined);
  fireEvent.click(button('Retry'));
  await act(async () => {});
  fireEvent.click(screen.getByRole('tab', { name: 'checks' }));
  await sent[0]!.take();
  expect(told()).toEqual([['get_kind', null]]);
  expect(owner.isLive()).toBe(true);
  stop();
});

it('never sends a refresh whose draw was over when its turn came, before anything aborted it', async () => {
  const { owner, stop } = await popup([viewOf(0)]);
  void owner.port.fetchKind(scope.hostId, 'b'.repeat(64)).catch(() => undefined);
  let live = true;
  const dropped = owner.port.requestPanelRefresh({ ...scope, panel: handle(0), targetGeneration: parseDecimalU64('4'),
    provenance: 'gesture' }, new AbortController().signal, () => live).catch((cause: unknown) => cause);
  live = false;
  await sent[0]!.take();
  expect(await dropped).toBeInstanceOf(Error);
  expect(told()).toEqual([['get_kind', null]]);
  stop();
});

const CALLS: Record<DetailCall['type'], (port: Awaited<ReturnType<typeof popup>>['owner']['port'], signal: AbortSignal) => Promise<unknown>> = {
  get_panel_result: (port, signal) => port.fetchResult(scope.hostId, scope.space, handle(0), parseDecimalU64('10'), false, signal),
  get_kind: (port, signal) => port.fetchKind(scope.hostId, 'c'.repeat(64), signal),
  get_execution_manifest: (port, signal) => port.fetchExecutionManifest(scope.hostId, scope.space, handle(0), signal),
  approve_panel: (port, signal) => port.approvePanel(scope.hostId, scope.space, handle(0), 'a'.repeat(64), signal),
  request_panel_refresh: (port, signal) => port.requestPanelRefresh({ ...scope, panel: handle(0),
    targetGeneration: parseDecimalU64('4'), provenance: 'gesture' }, signal),
  request_page: (port, signal) => port.requestPage(scope.hostId, scope.space, handle(0), 'next', signal),
};

it.each(Object.keys(CALLS) as DetailCall['type'][])('never sends a %s given up while it waited, and sends the next', async (type) => {
  const { owner, stop } = await popup([viewOf(0)]);
  void owner.port.fetchKind(scope.hostId, 'b'.repeat(64)).catch(() => undefined);
  const given = new AbortController();
  const dropped = CALLS[type](owner.port, given.signal).catch((cause: unknown) => cause);
  void owner.port.fetchKind(scope.hostId, 'd'.repeat(64)).catch(() => undefined);
  given.abort();
  expect(await dropped).toBeInstanceOf(Error);
  await sent[0]!.take();
  expect(sent.map(({ call }) => call)).toEqual([
    { type: 'get_kind', callId: 1, hash: 'b'.repeat(64) }, { type: 'get_kind', callId: 3, hash: 'd'.repeat(64) }]);
  stop();
});
