import { createElement, useLayoutEffect } from 'react';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { DataPanel, type DataPanelProps } from '../../../src/panels/DataPanel';
import { KindResultView, type KindViewActions } from '../../../src/panels/KindResultView';
import type { KindDraw } from '../../../src/panels/dataPanelMachine';
import { createPageAttempts } from '../../../src/panels/laterPages';
import { parseDecimalU64, type HostId } from '../../../src/model/ids';
import { PanelRequestError, type PanelResultContent, type ResultAnnouncement } from '../../../src/model/panels';
import { parseDescriptor, parseResult, type JsonObject } from '../../../src/model/records';
import { loadRecordsTable } from '../../../src/renderers/lazy';
import { MemoryPanelPort } from '../../support/memoryPanelPort';
import { FakeResizeObserver } from '../../support/terminalDom';

const capture = vi.hoisted(() => vi.fn<(actions: KindViewActions) => void>());
vi.mock(import('../../../src/panels/KindResultView'), async (importOriginal) => {
  const original = await importOriginal();
  return {
    ...original,
    KindResultView(props: Parameters<typeof original.KindResultView>[0]) {
      // Observe DataPanel's committed scope while keeping the actual binding and renderer.
      useLayoutEffect(() => {
        if (props.visible && !props.preparing && props.actions !== undefined) capture(props.actions);
      }, [props.visible, props.preparing, props.actions]);
      return createElement(original.KindResultView, props);
    },
  };
});

const emit = { type: 'emit', topic: 'plugin/choices/chosen', payload: { id: 7 } };
const refresh = { type: 'refresh' };
const actions = [emit, refresh];

afterEach(() => {
  capture.mockClear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function show(view: JsonObject) {
  const pluginEmit = vi.fn();
  const onRefresh = vi.fn();
  const descriptor = parseDescriptor({ record_type: 'choices/card@1', columns: [] });
  const result = parseResult([{ title: 'Choice' }]);
  if (descriptor === null || result === null) throw new Error('bad result fixture');
  const hash = 'ab'.repeat(32);
  const zero = parseDecimalU64('0');
  const draw: KindDraw = {
    token: 1,
    kind: { hash, definition: { view } },
    content: {
      space: '/work', panel: 'p', resultId: parseDecimalU64('7'),
      descriptorHash: hash, kindHash: hash, descriptor, result,
      appended: zero, linesDropped: zero,
    },
  };
  render(createElement(KindResultView, {
    draw, preparing: false, visible: true, greyed: false,
    openUrlPort: { openUrl: async () => undefined },
    onPrepared: vi.fn(),
    actions: { isShown: () => true, readSession: () => ({ pluginEmit, refresh: onRefresh }) },
  }));
  return { pluginEmit, onRefresh };
}

it('refuses a synthetic click at the production View listener without suppressing V5 refresh', () => {
  const { pluginEmit, onRefresh } = show({ node: 'text', value: '/title', on: { click: actions } });
  fireEvent.click(screen.getByText('Choice'));
  expect(onRefresh).toHaveBeenCalledExactlyOnceWith({ kind: 'click' });
  expect(pluginEmit).not.toHaveBeenCalled();
});

it('refuses synthetic double click, context menu and configured key through the same listener', () => {
  const { pluginEmit, onRefresh } = show({
    node: 'text', value: '/title',
    on: { double_click: actions, context_menu: actions, key: { 'Ctrl+a': actions } },
  });
  const choice = screen.getByText('Choice');
  fireEvent.doubleClick(choice);
  fireEvent.contextMenu(choice);
  fireEvent.keyDown(choice, { key: 'a', ctrlKey: true });
  expect(onRefresh.mock.calls).toEqual([
    [{ kind: 'double_click' }], [{ kind: 'context_menu' }], [{ kind: 'key', key: 'Ctrl+a' }],
  ]);
  expect(pluginEmit).not.toHaveBeenCalled();
});

it.each([
  ['list', { item: { node: 'text', value: '/title' } }, 'listitem'],
  ['table', { columns: [{ label: 'Choice title', cell: { node: 'text', value: '/title' } }] }, 'row'],
] satisfies [string, JsonObject, string][])(
  'refuses synthetic Enter-to-click on an authored %s item', async (node, members, role) => {
    if (node === 'table') {
      await loadRecordsTable();
      vi.stubGlobal('ResizeObserver', FakeResizeObserver);
      vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(640);
      vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(112);
    }
    const { pluginEmit, onRefresh } = show({ node, ...members, on: { click: actions } });
    const choice = await screen.findByText('Choice');
    const row = choice.closest(`[role="${role}"],${role === 'row' ? 'tr' : 'li'}`);
    if (row === null) throw new Error('missing authored item');
    fireEvent.keyDown(row, { key: 'Enter' });
    expect(onRefresh).toHaveBeenCalledExactlyOnceWith({ kind: 'key', key: 'Enter' });
    expect(pluginEmit).not.toHaveBeenCalled();
  },
);

const HOST = 'host-1' as HostId;
const BASE = parseDecimalU64('9007199254740993');
const TARGET = parseDecimalU64('9007199254740997');
const HASH = 'ab'.repeat(32);
const SPACE = '/work';
const RECORD_TYPE = 'choices/card@1';
const payloadJson = '{"id":7}';
const receipt = { cursor: { epoch: parseDecimalU64('1'), seq: parseDecimalU64('2') } };

function mountPanel({
  kindId = 'choices@1/card', paging = false, offer = {}, onClick = [emit],
}: {
  kindId?: string | null;
  paging?: boolean;
  offer?: Partial<ResultAnnouncement>;
  onClick?: JsonObject[];
} = {}) {
  const port = new MemoryPanelPort();
  const original: ResultAnnouncement = {
    resultId: BASE, generation: parseDecimalU64('3'), targetGeneration: TARGET,
    descriptorHash: 'descriptor', recordType: RECORD_TYPE,
    records: 1, recordsCapped: false, bytes: 80, errors: 0, finishedMs: 1, asOfMs: 1,
    mark: 'current', ...offer,
  };
  let accepted: ResultAnnouncement | null = original;
  let live = true;
  const watch = createPageAttempts(() => live, () => true, () => accepted);
  const definition: JsonObject = {
    record: { type: 'object' },
    view: { node: 'list', item: { node: 'text', value: '/title' }, on: { click: onClick } },
    ...(paging ? { paging: { mode: 'append', key: '/id' } } : {}),
  };
  const entry = (announcement: ResultAnnouncement): DataPanelProps['entry'] => ({
    kind: 'listed',
    summary: {
      id: 'p', title: null, revision: parseDecimalU64('1'), renderer: 'records', state: 'validated',
      error: null, createdBy: null, lifetime: 'persistent',
      plugin: {
        reference: 'fill@1/card', kind: kindId === null ? null : { id: kindId, hash: HASH },
        refresh: null, manifestHash: 'manifest', announcement,
      },
    },
  });
  let props: DataPanelProps = {
    hostId: HOST, space: SPACE, panelId: 'p', session: 4, nativeSession: parseDecimalU64('2'),
    connected: true, focused: true, entry: entry(original), pageAttempts: watch, port,
  };
  const mounted = render(createElement(DataPanel, props));
  const descriptor = parseDescriptor({ record_type: RECORD_TYPE });
  if (descriptor === null) throw new Error('bad descriptor');
  const content = (resultId = BASE, title = 'Choice'): PanelResultContent => {
    const result = parseResult([{ title, id: resultId }]);
    if (result === null) throw new Error('bad result');
    return {
      space: props.space, panel: props.panelId, resultId, descriptorHash: original.descriptorHash, kindHash: HASH,
      descriptor, result, appended: parseDecimalU64('0'), linesDropped: parseDecimalU64('0'),
    };
  };
  function rerender(change: Partial<DataPanelProps>) {
    props = { ...props, ...change };
    mounted.rerender(createElement(DataPanel, props));
  }
  async function draw() {
    await waitFor(() => expect(port.resultSends).toHaveLength(1));
    await act(async () => port.resultSends[0]!.resolve(content()));
    await act(async () => port.kindSends[0]!.resolve(definition));
    await waitFor(() => expect(screen.getByText('Choice')).toBeTruthy());
  }
  return {
    port, original, draw, content, rerender, unmount: mounted.unmount,
    accept(announcement: ResultAnnouncement | null) { accepted = announcement; },
    list(announcement: ResultAnnouncement) {
      accepted = announcement;
      rerender({ entry: entry(announcement) });
    },
    retireWatch() { live = false; },
    actions() { return capture.mock.lastCall?.[0].readSession(); },
    emit() { return capture.mock.lastCall?.[0].readSession()?.pluginEmit; },
  };
}

type CommittedEmit = NonNullable<ReturnType<ReturnType<typeof mountPanel>['emit']>>;

function begin(emit: CommittedEmit | undefined) {
  if (emit === undefined) throw new Error('expected a committed emit callback');
  act(() => { void emit('plugin/choices/chosen', payloadJson); });
}

it('commits a fresh same-ID emit scope only after confirming the offer, without repainting the View', async () => {
  const panel = mountPanel();
  await panel.draw();
  const painted = screen.getByText('Choice');
  const original = panel.emit();
  begin(original);
  expect(panel.port.emitRequests[0]?.targetGeneration).toBe(TARGET);
  const targetGeneration = parseDecimalU64('9007199254740998');
  const reoffered = { ...panel.original, targetGeneration };

  panel.accept(reoffered); // The watch can advance before the React list.
  begin(original);
  expect(panel.port.emitRequests).toHaveLength(1);
  expect(panel.port.emitRequests[0]?.signal.aborted).toBe(true);

  panel.list(reoffered);
  await waitFor(() => expect(panel.port.resultSends).toHaveLength(2));
  expect(panel.port.resultSends[1]?.resultId).toBe(BASE);
  begin(panel.emit());
  expect(panel.port.emitRequests).toHaveLength(1);
  await act(async () => panel.port.resultSends[1]!.resolve(panel.content()));

  expect(screen.getByText('Choice')).toBe(painted);
  const fresh = panel.emit();
  expect(fresh).not.toBe(original);
  begin(original);
  expect(panel.port.emitRequests).toHaveLength(1);
  begin(fresh);
  expect(panel.port.emitRequests).toHaveLength(2);
  expect(panel.port.emitRequests[1]).toMatchObject({ resultId: BASE, targetGeneration, payloadJson });
  await act(async () => panel.port.emitRequests[1]!.resolve(receipt));

  await act(async () => { await panel.actions()?.refresh?.({ kind: 'appear' }); });
  expect(panel.port.refreshRequests).toHaveLength(0);
});

it('leaves the existing same-ID V5 refresh path alone for a View without emit', async () => {
  const panel = mountPanel({ onClick: [refresh] });
  await panel.draw();
  const targetGeneration = parseDecimalU64('9007199254740998');
  panel.list({ ...panel.original, targetGeneration });
  expect(panel.port.resultSends).toHaveLength(1);
  fireEvent.click(screen.getByText('Choice'));
  expect(panel.port.refreshRequests).toHaveLength(1);
  expect(panel.port.refreshRequests[0]).toMatchObject({ resultId: BASE, targetGeneration, provenance: 'gesture' });
  await act(async () => panel.port.refreshRequests[0]!.resolve({ outcome: 'admitted' }));
});

it('discards an overtaken same-ID pull instead of publishing an intermediate emit scope', async () => {
  const panel = mountPanel();
  await panel.draw();
  const stale = panel.emit();
  const middle = parseDecimalU64('9007199254740998');
  const latest = parseDecimalU64('9007199254740999');
  panel.list({ ...panel.original, targetGeneration: middle });
  panel.list({ ...panel.original, targetGeneration: latest });
  expect(panel.port.resultSends).toHaveLength(2);

  await act(async () => panel.port.resultSends[1]!.resolve(panel.content()));
  expect(panel.port.resultSends.map(({ resultId }) => resultId)).toEqual([BASE, BASE, BASE]);
  begin(panel.emit());
  expect(panel.port.emitRequests).toHaveLength(0);

  await act(async () => panel.port.resultSends[2]!.resolve(panel.content()));
  begin(stale);
  expect(panel.port.emitRequests).toHaveLength(0);
  begin(panel.emit());
  expect(panel.port.emitRequests[0]?.targetGeneration).toBe(latest);
  await act(async () => panel.port.emitRequests[0]!.resolve(receipt));
});

it('requires the complete accepted assembly and sends its tail, never its base or a loaded prefix', async () => {
  const first = parseDecimalU64('9007199254740994');
  const tail = parseDecimalU64('9007199254740995');
  const panel = mountPanel({ paging: true, offer: { laterPages: [first, tail] } });
  await panel.draw();
  expect(panel.port.resultSends.map(({ resultId }) => resultId)).toEqual([BASE, first]);
  expect(panel.emit()).toBeUndefined();
  expect(panel.port.emitRequests).toHaveLength(0);

  await act(async () => panel.port.resultSends[1]!.resolve(panel.content(first, 'First later page')));
  expect(panel.port.resultSends.map(({ resultId }) => resultId)).toEqual([BASE, first, tail]);
  expect(screen.getByText('First later page')).toBeTruthy();
  expect(panel.emit()).toBeUndefined();
  expect(panel.port.emitRequests).toHaveLength(0);

  await act(async () => panel.port.resultSends[2]!.resolve(panel.content(tail, 'Last later page')));
  expect(screen.getByText('Last later page')).toBeTruthy();
  const complete = panel.emit();
  begin(complete);
  expect(panel.port.emitRequests).toHaveLength(1);
  const { resolve: _resolve, reject: _reject, signal, isLive, ...request } = panel.port.emitRequests[0]!;
  expect(request).toEqual({
    hostId: HOST, nativeSession: '2', space: SPACE, panel: 'p', resultId: tail,
    targetGeneration: TARGET, topic: emit.topic, payloadJson,
  });
  expect(isLive()).toBe(true);

  // The painted tail still matches, but this assembly no longer does.
  panel.accept({ ...panel.original, laterPages: [tail] });
  begin(complete);
  expect(panel.port.emitRequests).toHaveLength(1);
  expect(signal.aborted).toBe(true);
  expect(isLive()).toBe(false);
  expect(screen.queryByRole('alert')).toBeNull();
});

it('keeps the drawn prefix but offers no emit when an announced page is gone', async () => {
  const missing = parseDecimalU64('9007199254740994');
  const panel = mountPanel({ paging: true, offer: { laterPages: [missing] } });
  await panel.draw();
  await act(async () => panel.port.resultSends[1]!.reject(new PanelRequestError('result_gone', 'Page gone')));
  expect(screen.getByText('Choice')).toBeTruthy();
  expect(panel.emit()).toBeUndefined();
  expect(panel.port.emitRequests).toHaveLength(0);
});

it.each(['retire watch', 'replace watch', 'replace registration', 'replace result'] as const)(
  'retires a captured callback and wait when the panel must %s', async (change) => {
    const panel = mountPanel();
    await panel.draw();
    const captured = panel.emit();
    begin(captured);
    expect(panel.port.emitRequests).toHaveLength(1);
    const pending = panel.port.emitRequests[0]!;
    switch (change) {
      case 'retire watch': panel.retireWatch(); break;
      case 'replace watch':
        panel.rerender({ pageAttempts: createPageAttempts(() => true, () => true, () => panel.original) });
        break;
      case 'replace registration':
        panel.rerender({ nativeSession: parseDecimalU64('9') });
        break;
      case 'replace result':
        panel.list({ ...panel.original, resultId: parseDecimalU64('9007199254740996') });
        break;
    }
    expect(pending.isLive()).toBe(false);
    begin(captured);
    expect(pending.signal.aborted).toBe(true);
    expect(panel.port.emitRequests).toHaveLength(1);
    await act(async () => {});
    expect(screen.queryByRole('alert')).toBeNull();
  },
);

it.each(['combine@1/card', 'combine/card', null])('will not grant an emit sink to kind %j', async (kindId) => {
  const panel = mountPanel({ kindId });
  await panel.draw();
  expect(panel.actions()).toBeTruthy();
  expect(panel.emit()).toBeUndefined();
  expect(panel.port.emitRequests).toHaveLength(0);
});

it.each(['dispose', 'move'] as const)('aborts an outstanding emit wait when asked to %s', async (change) => {
  const panel = mountPanel();
  await panel.draw();
  const captured = panel.emit();
  begin(captured);
  const pending = panel.port.emitRequests[0]!;
  expect(pending.signal.aborted).toBe(false);
  if (change === 'dispose') panel.unmount();
  else panel.rerender({ space: '/elsewhere' });
  expect(pending.signal.aborted).toBe(true);
  expect(pending.isLive()).toBe(false);
  begin(captured);
  expect(panel.port.emitRequests).toHaveLength(1);
  await act(async () => pending.reject(new PanelRequestError('invalid_request', 'late refusal')));
  expect(screen.queryByRole('alert')).toBeNull();
});

it.each([
  ['refusal', 'invalid_request', 'the panel View cannot emit that topic'],
  ['enqueue failure', null, 'native enqueue failed'],
  ['timeout', null, 'No event emit reply from the host within 5 s.'],
] as const)('reports a live %s without changing the draw or retrying', async (_kind, code, message) => {
  const panel = mountPanel();
  await panel.draw();
  const choice = screen.getByText('Choice');
  begin(panel.emit());
  await act(async () => panel.port.emitRequests[0]!.reject(new PanelRequestError(code, message)));
  expect(screen.getByRole('alert').textContent).toBe(`Couldn't emit the event: ${message}`);
  expect(screen.getByText('Choice')).toBe(choice);
  expect(panel.port.emitRequests).toHaveLength(1);
  expect(panel.port.selections).toHaveLength(0);
});

it('bounds a refusal using the existing panel error display and dismisses it when the offer retires', async () => {
  const panel = mountPanel();
  await panel.draw();
  begin(panel.emit());
  await act(async () => panel.port.emitRequests[0]!.reject(new PanelRequestError('invalid_request', `Denied\u001b\n${'雪'.repeat(500)}`)));
  const prefix = "Couldn't emit the event: ";
  expect(screen.getByRole('alert').textContent).toBe(`${prefix}Denied ${'雪'.repeat(392)}…`);
  panel.list({ ...panel.original, targetGeneration: parseDecimalU64('9007199254740998') });
  expect(screen.queryByRole('alert')).toBeNull();
  expect(screen.getByText('Choice')).toBeTruthy();
});

it('discards a refusal received after the watch has advanced, even before React catches up', async () => {
  const panel = mountPanel();
  await panel.draw();
  begin(panel.emit());
  const sent = panel.port.emitRequests[0]!;
  panel.accept({ ...panel.original, targetGeneration: parseDecimalU64('9007199254740998') });
  expect(sent.signal.aborted).toBe(false);
  expect(sent.isLive()).toBe(false);
  await act(async () => sent.reject(new PanelRequestError('result_gone', 'late refusal')));
  expect(screen.queryByRole('alert')).toBeNull();
  expect(panel.port.emitRequests).toHaveLength(1);
});
