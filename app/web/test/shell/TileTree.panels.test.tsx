import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { useLayoutEffect } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createTauriPanelPort } from '../../src/ipc/panels';
import { parseDecimalU64, type DecimalU64, type HostId } from '../../src/model/ids';
import type { LayoutSnapshot } from '../../src/model/layout';
import { PANELS_LOADING, type PanelList, type PanelState, type PanelSummary, type ResultAnnouncement, type SettingsListing, type SpacePanelsView } from '../../src/model/panels';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { createPageAttempts, type PageAttempts } from '../../src/panels/laterPages';
import * as lazy from '../../src/renderers/lazy';
import { TileTree } from '../../src/shell/TileTree';
import { useSpaceLayout } from '../../src/shell/useSpaceLayout';
import { installIntersectionObserver } from '../support/fakeIntersectionObserver';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryLayoutPort, firstTab, oneTab } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { HOST_ID, MemoryTerminalPort } from '../support/memoryTerminalPort';
import { host, snapshot, space } from '../support/snapshots';
import { installTerminalDom } from '../support/terminalDom';

vi.mock(import('../../src/renderers/lazy'), { spy: true });
const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const HOST = HOST_ID as HostId;
const SPACE = { hostId: HOST, path: '/work' };

function layout(panels: string[], active: string | null = panels[0] ?? null): LayoutSnapshot {
  return {
    space: '/work',
    layoutRevision: '1' as DecimalU64,
    tabs: oneTab({
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: { type: 'tile', id: 't1', panels, active },
      b: { type: 'tile', id: 't2', panels: [], active: null },
    }),
    readOnly: false,
    error: null,
    dropped: null,
  };
}

function summary(id: string, title: string | null = null, state: PanelState = 'validating'): PanelSummary {
  return { id, title, renderer: 'markdown', revision: '1' as DecimalU64, state, error: null, createdBy: null, lifetime: 'persistent' };
}

function view(panels: PanelSummary[], skipped: PanelList['skipped'] = [], listError: string | null = null): SpacePanelsView {
  return { session: 1, connected: true, authoritative: listError === null, list: { space: '/work', panels, closedPanels: [], skipped, error: listError } };
}

function tileInputs(port: MemoryPanelPort, focusedTile = 't2') {
  return {
    notice: null, error: null, focusedTile, activeTabs: {},
    onFocus: vi.fn(), onSelectTab: vi.fn(), onSplit: vi.fn(), onClose: vi.fn(),
    terminalPort: new MemoryTerminalPort(), createAdapter: fakeXtermFactory().factory,
    space: SPACE, panelPort: port,
  };
}

function mount(
  panelIds: string[],
  panels: SpacePanelsView | null,
  options: { active?: string | null; focused?: string; pageAttempts?: ReadonlyMap<string, PageAttempts> } = {},
) {
  const port = new MemoryPanelPort();
  const inputs = tileInputs(port, options.focused);
  const element = (next: SpacePanelsView | null) => (
    <TileTree
      {...inputs}
      layout={layout(panelIds, options.active)}
      tab={firstTab(layout(panelIds, options.active))}
      strip={null}
      panels={next}
      pageAttempts={options.pageAttempts}
    />
  );
  const rendered = render(element(panels));
  return { port, rerender: (next: SpacePanelsView | null) => rendered.rerender(element(next)) };
}

const tab = (id: string) => document.querySelector(`[role="tab"][data-panel-id="${id}"]`) as HTMLElement;
const body = (tile = 't1') => document.querySelector(`[data-tile-id="${tile}"] .tile-body`) as HTMLElement;
const section = (tile = 't1') => body(tile).querySelector('section.view-panel') as HTMLElement;

beforeEach(() => installTerminalDom());
afterEach(() => {
  vi.mocked(lazy.renderSource).mockReset();
  invoke.mockReset();
  listen.mockReset();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const registration = parseDecimalU64('9007199254740993');
const base = parseDecimalU64('9007199254740995');
const generation = parseDecimalU64('9007199254740997');
const nextGeneration = parseDecimalU64('9007199254740998');
const kindHash = 'ab'.repeat(32);
const descriptorHash = 'cd'.repeat(32);

function issuesList(announce: Partial<ResultAnnouncement> | null = {}, state: PanelState = 'validated'): PanelList {
  return {
    space: SPACE.path, closedPanels: [], skipped: [], error: null,
    panels: [{
      ...summary('issues', 'Issues', state),
      renderer: 'records',
      plugin: {
        reference: 'gh@1/issues', kind: { id: 'combine/issue-list', hash: kindHash },
        refresh: { policy: 'manual', intervalSecs: null }, manifestHash: 'ef'.repeat(32),
        announcement: announce === null ? null : {
          resultId: base, generation, targetGeneration: generation, descriptorHash,
          recordType: 'combine/row@1', bytes: 1024, records: 1, errors: 0, recordsCapped: false,
          asOfMs: 0, finishedMs: 0, mark: 'current', ...announce,
        },
      },
    }],
  };
}

function partialIssues(announce?: Partial<ResultAnnouncement>): PanelList {
  return { ...issuesList(announce), error: 'Some panels are not listed.' };
}

function holdRefreshListener(): () => void {
  let ready!: () => void;
  listen.mockReturnValue(new Promise<() => void>((resolve) => { ready = () => resolve(() => undefined); }));
  invoke.mockResolvedValue(null);
  return ready;
}

async function watchIssues(
  port: MemoryPanelPort,
  initial = issuesList(),
  onSlots?: (slots: ReadonlyMap<string, PageAttempts> | null) => void,
) {
  const layoutPort = new MemoryLayoutPort();
  const hosts = snapshot([host('mac', HOST, { kind: 'connected' }, [space(HOST, SPACE.path)])]);
  const inputs = tileInputs(port);
  function WatchedTile() {
    const watched = useSpaceLayout(layoutPort, hosts, SPACE, undefined, port);
    useLayoutEffect(() => { onSlots?.(watched.pageAttempts); }, [watched.pageAttempts]);
    if (watched.snapshot === null) return null;
    return <TileTree {...inputs} layout={watched.snapshot} tab={firstTab(watched.snapshot)} strip={null} panels={watched.panels} pageAttempts={watched.pageAttempts} />;
  }
  render(<WatchedTile />);
  await act(async () => {});
  expect(layoutPort.calls).toEqual([{ kind: 'watch', hostId: HOST, space: SPACE.path }]);
  function publish(list: PanelList, request: DecimalU64 | null = null) {
    port.emit({ kind: 'list', hostId: HOST, nativeSession: registration, request, list });
  }
  await act(async () => {
    layoutPort.push(HOST, layout(['issues']));
    publish(initial, parseDecimalU64('1'));
  });
  return publish;
}

const refreshView = {
  node: 'text', value: 'Shown issue',
  on: { appear: { do: [{ type: 'refresh' }] }, key: { Enter: [{ type: 'refresh' }] } },
};

function result(resultId = base) {
  return {
    space: SPACE.path, panel: 'issues', resultId, kindHash, descriptorHash,
    descriptor: parseDescriptor({ record_type: 'combine/row@1', columns: [{ id: 'title', label: 'Title', type: 'text' }] })!,
    result: parseResult([{ title: 'Issue' }])!, appended: parseDecimalU64('0'), linesDropped: parseDecimalU64('0'),
  };
}

const sharedRequest = {
  hostId: HOST, space: SPACE.path, panel: 'issues', nativeSession: registration, resultId: base, targetGeneration: generation,
};

describe('TileTree authored refresh', () => {
  it('retires dormant slots when changed partial lists replace the painted panel', async () => {
    const port = new MemoryPanelPort();
    const reported = vi.fn<(slots: ReadonlyMap<string, PageAttempts> | null) => void>();
    const publish = await watchIssues(port, partialIssues(), reported);
    const slot = (id: string) => reported.mock.lastCall?.[0]?.get(id);
    const first = slot('issues');
    expect(first?.isLive()).toBe(true);
    await act(async () => port.resultSends[0]?.resolve(result()));
    await act(async () => port.kindSends[0]?.resolve({ record: 'combine/row@1', view: refreshView }));
    const shown = screen.getByText('Shown issue');

    const changed = (id: string): PanelList => {
      const partial = partialIssues();
      return { ...partial, panels: partial.panels.map((panel) => ({ ...panel, id })) };
    };
    await act(async () => {
      publish(changed('other'));
      expect(shown.isConnected).toBe(true);
      expect(first?.isLive()).toBe(true);
      fireEvent.keyDown(shown, { key: 'Enter' });
      expect(port.refreshRequests).toEqual([]);
    });
    expect(shown.isConnected).toBe(false);
    expect(first?.isLive()).toBe(false);
    const other = slot('other');
    expect(other?.isLive()).toBe(true);

    act(() => publish(changed('third')));
    expect(other?.isLive()).toBe(false);
    expect(slot('third')?.isLive()).toBe(true);

    act(() => publish(partialIssues()));
    expect(slot('issues')?.isLive()).toBe(true);
    expect(slot('issues')?.currentFirstPage).not.toBe(first?.currentFirstPage);
    expect(first?.isLive()).toBe(false);
  });

  it.each([
    ['directly', false],
    ['through a loading marker and an unpainted omission', true],
  ] as const)('refreshes the same draw after its initially partial watch confirms the first page %s', async (_how, burst) => {
    const ready = holdRefreshListener();
    const native = createTauriPanelPort();
    const port = new MemoryPanelPort();
    const refresh = vi.spyOn(port, 'requestPanelRefresh').mockImplementation(native.requestPanelRefresh);
    const publish = await watchIssues(port, partialIssues());
    await act(async () => port.resultSends[0]?.resolve(result()));
    await act(async () => port.kindSends[0]?.resolve({ record: 'combine/row@1', view: refreshView }));
    const shown = screen.getByText('Shown issue');
    const draw = screen.getByTestId('kind-result-view');
    fireEvent.keyDown(shown, { key: 'Enter' });
    expect(refresh).not.toHaveBeenCalled();

    if (burst) {
      act(() => publish({ ...partialIssues(), panels: [], error: PANELS_LOADING }));
      expect(screen.getByText('Shown issue')).toBe(shown);
      fireEvent.keyDown(shown, { key: 'Enter' });
      expect(refresh).not.toHaveBeenCalled();
    }
    act(() => {
      if (burst) publish({ ...partialIssues(), panels: [] });
      publish(issuesList());
    });
    expect(screen.getByTestId('kind-result-view')).toBe(draw);
    expect(screen.getByText('Shown issue')).toBe(shown);
    expect(port.resultSends).toHaveLength(1);
    expect(port.kindSends).toHaveLength(1);
    expect(refresh).not.toHaveBeenCalled();

    fireEvent.keyDown(shown, { key: 'Enter' });
    await act(async () => ready());
    expect(invoke).toHaveBeenCalledExactlyOnceWith('request_panel_refresh', {
      ...sharedRequest, provenance: 'gesture', token: expect.stringMatching(/^[0-9a-f]{32}$/),
    });
  });

  it('does not give a partial draw’s automatic callback a newer target generation', async () => {
    const io = installIntersectionObserver();
    const port = new MemoryPanelPort();
    const publish = await watchIssues(port, partialIssues());
    await act(async () => port.resultSends[0]?.resolve(result()));
    await act(async () => port.kindSends[0]?.resolve({ record: 'combine/row@1', view: refreshView }));
    const shown = screen.getByText('Shown issue');
    expect(io.isObserved(shown)).toBe(true);
    io.sample(shown, 1);
    await act(async () => io.frame());
    expect(port.refreshRequests).toEqual([]);
    io.sample(shown, 0);
    await act(async () => io.frame());
    io.sample(shown, 1);
    for (const observer of io.observers) observer.queueFrame();

    act(() => publish(issuesList({ targetGeneration: nextGeneration })));
    await act(async () => io.frame());
    expect(screen.getByText('Shown issue')).toBe(shown);
    expect(port.resultSends).toHaveLength(1);
    expect(port.refreshRequests).toEqual([]);
    fireEvent.keyDown(shown, { key: 'Enter' });
    expect(port.refreshRequests).toMatchObject([
      { ...sharedRequest, targetGeneration: nextGeneration, provenance: 'gesture' },
    ]);
  });

  const replacement = parseDecimalU64('9007199254740999');
  it.each([
    ['a new producing generation', { generation: nextGeneration }],
    ['a replacement base', { resultId: replacement, generation: nextGeneration }],
  ])('does not authorize a still-painted partial draw that differs from %s', async (_reason, announcement) => {
    const port = new MemoryPanelPort();
    const publish = await watchIssues(port, partialIssues());
    await act(async () => port.resultSends[0]?.resolve(result()));
    await act(async () => port.kindSends[0]?.resolve({ record: 'combine/row@1', view: refreshView }));
    const shown = screen.getByText('Shown issue');

    await act(async () => {
      publish(issuesList({ targetGeneration: nextGeneration, ...announcement }));
      fireEvent.keyDown(shown, { key: 'Enter' });
      expect(port.refreshRequests).toEqual([]);
    });
    expect(screen.getByText('Shown issue')).toBe(shown);
    fireEvent.keyDown(shown, { key: 'Enter' });
    expect(port.refreshRequests).toEqual([]);
  });

  it('keeps initially partial button attempts out of history without forgetting later attempts', async () => {
    const io = installIntersectionObserver();
    const port = new MemoryPanelPort();
    const publish = await watchIssues(port, partialIssues());
    const page = (id: DecimalU64, cursor: string) => ({
      ...result(id),
      result: parseResult({ records: [{ title: 'Issue' }], page: { next_cursor: cursor, truncated: false } })!,
    });
    await act(async () => port.resultSends[0]?.resolve(page(base, 'second')));
    await act(async () => port.kindSends[0]?.resolve({
      record: 'combine/row@1', paging: { mode: 'append', key: '/title' },
      view: { node: 'list', paging: 'infinite', item: { node: 'text', value: '/title' } },
    }));
    const marker = () => screen.queryByTestId('view-page-sentinel');
    const loadMore = () => fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    const supersede = () => act(async () => port.pageRequests.at(-1)?.resolve({ outcome: 'superseded' }));
    const cursors = () => port.pageRequests.map(({ cursor }) => cursor);
    expect(marker()).toBeNull();
    loadMore();
    expect(cursors()).toEqual(['second']);
    await supersede();

    await act(async () => {
      publish(issuesList());
      expect(marker()).toBeNull();
      loadMore(); // This event still belongs to the partial tile snapshot.
    });
    expect(cursors()).toEqual(['second', 'second']);
    await supersede();
    io.sample(screen.getByTestId('view-page-sentinel'), 1);
    await act(async () => io.frame());
    expect(cursors()).toEqual(['second', 'second', 'second']);
    await supersede();

    const tail = parseDecimalU64('9007199254740996');
    act(() => publish(partialIssues({ laterPages: [tail] })));
    expect(port.resultSends.at(-1)?.resultId).toBe(tail);
    await act(async () => port.resultSends.at(-1)?.resolve(page(tail, 'third')));
    expect(marker()).toBeNull();
    loadMore();
    expect(cursors()).toEqual(['second', 'second', 'second', 'third']);
    await supersede();
    act(() => publish(issuesList({ laterPages: [tail] })));
    expect(marker()).toBeNull(); // An already-authoritative slot did record the partial-list attempt.
  });

  it('checks the accepted generation before invoke while React still shows the old draw', async () => {
    const io = installIntersectionObserver();
    const ready = holdRefreshListener();
    const native = createTauriPanelPort();
    const port = new MemoryPanelPort();
    const refresh = vi.spyOn(port, 'requestPanelRefresh').mockImplementation(native.requestPanelRefresh);
    const publish = await watchIssues(port);
    await act(async () => port.resultSends[0]?.resolve(result()));
    await act(async () => port.kindSends[0]?.resolve({ record: 'combine/row@1', view: refreshView }));
    const shown = screen.getByText('Shown issue');
    const draw = screen.getByTestId('kind-result-view');
    io.sample(shown, 1);
    await act(async () => io.frame());
    fireEvent.keyDown(shown, { key: 'Enter' });
    expect(refresh.mock.calls.map(([request]) => request)).toEqual([
      { ...sharedRequest, provenance: 'automatic' }, { ...sharedRequest, provenance: 'gesture' },
    ]);
    expect(invoke).not.toHaveBeenCalled();

    await act(async () => {
      publish(issuesList({ targetGeneration: nextGeneration, mark: 'failed' }));
      ready();
      await Promise.resolve();
      expect(draw.dataset.greyed).toBeUndefined(); // The list update has not committed to the tile.
      expect(screen.getByText('Shown issue')).toBe(shown);
      expect(invoke).not.toHaveBeenCalled();
      expect(refresh.mock.calls.map(([, signal]) => signal.aborted)).toEqual([true, true]);

      io.sample(shown, 0);
      io.frame();
      await Promise.resolve();
      io.sample(shown, 1);
      io.frame();
      await Promise.resolve();
      expect(refresh).toHaveBeenCalledTimes(2); // A new appearance is still tied to the old draw.

      fireEvent.keyDown(shown, { key: 'Enter' });
      await Promise.resolve();
      expect(draw.dataset.greyed).toBeUndefined();
      expect(invoke).toHaveBeenCalledExactlyOnceWith('request_panel_refresh', {
        ...sharedRequest, targetGeneration: nextGeneration, provenance: 'gesture',
        token: expect.stringMatching(/^[0-9a-f]{32}$/),
      });
    });
    expect(draw.dataset.greyed).toBe('true');
    expect(port.resultSends).toHaveLength(1);
    expect(port.pageRequests).toEqual([]);
    expect(port.manifestSends).toEqual([]);
  });

  it.each([
    ['a replacement base', issuesList({ resultId: replacement, generation: nextGeneration, targetGeneration: nextGeneration })],
    ['revoked approval', issuesList({}, 'untrusted')],
    ['an absent offer', issuesList(null)],
    ['a partial list', { ...issuesList(), error: 'Some panels are not listed.' }],
  ] as const)('retires old requests and refuses new ones before React commits %s', async (reason, list) => {
    const ready = holdRefreshListener();
    const native = createTauriPanelPort();
    const port = new MemoryPanelPort();
    const refresh = vi.spyOn(port, 'requestPanelRefresh').mockImplementation(native.requestPanelRefresh);
    const publish = await watchIssues(port);
    await act(async () => port.resultSends[0]?.resolve(result()));
    await act(async () => port.kindSends[0]?.resolve({ record: 'combine/row@1', view: refreshView }));
    const shown = screen.getByText('Shown issue');
    const draw = screen.getByTestId('kind-result-view');
    fireEvent.keyDown(shown, { key: 'Enter' });
    expect(refresh.mock.calls.map(([request]) => request)).toEqual([{ ...sharedRequest, provenance: 'gesture' }]);
    const signal = refresh.mock.calls[0]?.[1];
    expect(signal?.aborted).toBe(false);

    await act(async () => {
      publish(list);
      ready();
      await Promise.resolve();
      expect(draw.hidden).toBe(false);
      expect(draw.dataset.greyed).toBeUndefined();
      expect(screen.getByText('Shown issue')).toBe(shown);
      expect(port.resultSends).toHaveLength(1);
      expect(signal?.aborted).toBe(true);
      expect(invoke).not.toHaveBeenCalled();

      fireEvent.keyDown(shown, { key: 'Enter' });
      expect(refresh).toHaveBeenCalledTimes(1);
    });

    if (reason === 'a replacement base') {
      expect(port.resultSends.map(({ resultId }) => resultId)).toEqual([base, replacement]);
      expect(screen.getByText('Shown issue')).toBe(shown);
      fireEvent.keyDown(shown, { key: 'Enter' });
      expect(refresh).toHaveBeenCalledTimes(1);
      await act(async () => port.resultSends[1]?.resolve(result(replacement)));
      expect(shown.isConnected).toBe(false);
      fireEvent.keyDown(screen.getByText('Shown issue'), { key: 'Enter' });
      await act(async () => {});
      expect(invoke).toHaveBeenCalledExactlyOnceWith('request_panel_refresh', {
        ...sharedRequest, resultId: replacement, targetGeneration: nextGeneration,
        provenance: 'gesture', token: expect.stringMatching(/^[0-9a-f]{32}$/),
      });
    } else {
      expect(invoke).not.toHaveBeenCalled();
    }
  });

  it('forwards a shared draw’s announced generation for visibility and gestures, but never retags an automatic callback', async () => {
    const io = installIntersectionObserver();
    const actual = await vi.importActual<typeof lazy>('../../src/renderers/lazy');
    let prepared!: () => void;
    const preparing = new Promise<void>((resolve) => { prepared = resolve; });
    vi.mocked(lazy.renderSource).mockImplementationOnce(async (...args) => {
      await preparing;
      return actual.renderSource(...args);
    });
    const port = new MemoryPanelPort();
    const publish = await watchIssues(port);
    const definition = {
      record: 'combine/row@1',
      view: { node: 'stack', children: [
        { node: 'markdown', value: '**Details**', on: refreshView.on },
        refreshView,
        { ...refreshView, value: 'Another issue' },
        { node: 'text', value: 'Local only', on: { appear: { do: [{ type: 'set_state', key: 'seen', value: 'yes' }] } } },
      ] },
    };
    await act(async () => port.resultSends[0]?.resolve(result()));
    await act(async () => port.kindSends[0]?.resolve(definition));
    const stage = screen.getByTestId('kind-result-view');
    expect(stage.dataset.viewPhase).toBe('preparing');
    expect(stage.hasAttribute('inert')).toBe(true);
    fireEvent.keyDown(stage, { key: 'Enter' });
    await act(async () => io.frame());
    expect(io.observers.flatMap((observer) => observer.observed)).toEqual([]);
    expect(port.refreshRequests).toEqual([]);

    await act(async () => { prepared(); await vi.mocked(lazy.renderSource).mock.results[0]?.value; });
    await screen.findByText('Details');
    expect(screen.getByTestId('kind-result-view')).toBe(stage);
    expect(stage.dataset.viewPhase).toBe('drawn');
    const shown = screen.getByText('Shown issue');
    const peer = screen.getByText('Another issue');
    const local = screen.getByText('Local only');
    expect(io.isObserved(local)).toBe(true);
    io.sample(local, 1);
    await act(async () => io.frame());
    expect(port.refreshRequests).toEqual([]);

    expect(io.isObserved(shown)).toBe(true);
    expect(io.isObserved(peer)).toBe(true);
    io.sample(shown, 1);
    io.sample(peer, 1);
    await act(async () => io.frame());
    expect(port.refreshRequests).toMatchObject([{ ...sharedRequest, provenance: 'automatic' }]);
    fireEvent.keyDown(shown, { key: 'Enter' });
    expect(port.refreshRequests).toMatchObject([
      { ...sharedRequest, provenance: 'automatic' },
      { ...sharedRequest, provenance: 'gesture' },
    ]);
    // Refusal changes no drawn data and does not replay the action.
    await act(async () => port.refreshRequests[0]?.resolve({ outcome: 'ignored' }));
    expect(screen.getByText('Shown issue')).toBe(shown);
    expect(port.resultSends).toHaveLength(1);

    // Queue a second appearance under the old draw, then change only the accepted target.
    io.sample(shown, 0);
    await act(async () => io.frame());
    io.sample(shown, 1);
    for (const observer of io.observers) observer.queueFrame();
    act(() => publish(issuesList({ targetGeneration: nextGeneration, mark: 'failed' })));
    await act(async () => io.frame());
    expect(screen.getByText('Shown issue')).toBe(shown);
    expect(port.refreshRequests).toHaveLength(2);
    expect(port.refreshRequests[1]?.signal.aborted).toBe(true);

    fireEvent.keyDown(shown, { key: 'Enter' });
    expect(port.refreshRequests[2]).toMatchObject({
      ...sharedRequest, targetGeneration: nextGeneration, provenance: 'gesture',
    });
    expect(port.resultSends).toHaveLength(1);
    expect(port.pageRequests).toEqual([]);
    expect(port.manifestSends).toEqual([]);

    act(() => port.emit({ kind: 'disconnected', hostId: HOST, nativeSession: registration }));
    expect(port.refreshRequests[2]?.signal.aborted).toBe(true);
    fireEvent.keyDown(shown, { key: 'Enter' });
    io.sample(peer, 0);
    await act(async () => io.frame());
    io.sample(peer, 1);
    await act(async () => io.frame());
    expect(port.refreshRequests).toHaveLength(3);
  });

  it.each(['missing registration', 'missing watch', 'retired watch', 'changed registration', 'changed session'])(
    'cannot refresh without the exact live draw scope (%s)', async (reason) => {
      let live = true;
      const list = issuesList();
      const first = { ...view([]), list, nativeSession: registration };
      const announcement = list.panels[0]?.plugin?.announcement ?? null;
      const pageAttempts = reason === 'missing watch' ? undefined
        : new Map([['issues', createPageAttempts(() => live, () => false, () => announcement)]]);
      const tile = mount(['issues'], reason === 'missing registration' ? { ...first, nativeSession: undefined } : first,
        { pageAttempts });
      const { port } = tile;
      await act(async () => port.resultSends[0]?.resolve(result()));
      await act(async () => port.kindSends[0]?.resolve({ record: 'combine/row@1', view: refreshView }));
      const shown = screen.getByText('Shown issue');
      if (reason === 'missing registration' || reason === 'missing watch') {
        fireEvent.keyDown(shown, { key: 'Enter' });
        expect(port.refreshRequests).toEqual([]);
        return;
      }
      fireEvent.keyDown(shown, { key: 'Enter' });
      expect(port.refreshRequests).toMatchObject([{ ...sharedRequest, provenance: 'gesture' }]);
      const signal = port.refreshRequests[0]?.signal;
      expect(signal?.aborted).toBe(false);

      if (reason === 'retired watch') {
        live = false;
        // The shell retires the slot before React receives the updated list.
        fireEvent.keyDown(shown, { key: 'Enter' });
        expect(port.refreshRequests).toHaveLength(1);
        expect(signal?.aborted).toBe(true);
        tile.rerender({ ...first, connected: false });
      } else {
        tile.rerender(reason === 'changed registration'
          ? { ...first, nativeSession: parseDecimalU64('9007199254740994') }
          : { ...first, session: first.session + 1 });
      }
      expect(signal?.aborted).toBe(true);
      fireEvent.keyDown(shown, { key: 'Enter' });
      expect(port.refreshRequests).toHaveLength(1);
    },
  );
});

describe('TileTree panel tabs', () => {
  it('says that a web page can not be shown yet, and asks for none', () => {
    const { port } = mount(['map'], view([{ ...summary('map', 'Map', 'validated'), renderer: 'web' }]));
    expect(tab('map').textContent).toContain('Map');
    expect(body().textContent).toBe("This window can't show web pages.");
    expect(section()).toBeNull();
    expect(port.sends).toEqual([]);
  });

  it('tabs_show_titles', () => {
    mount(['a', 'b'], view([summary('a', 'Alpha doc'), summary('b', 'Beta')]));
    expect(tab('a').textContent).toBe('Alpha doc');
    expect(tab('b').textContent).toBe('Beta');
    expect(tab('a').getAttribute('data-panel-entry')).toBe('listed');
  });

  it('a_panel_without_a_title_shows_its_id', () => {
    mount(['a'], view([summary('a', null)]));
    expect(tab('a').textContent).toBe('a');
    expect(tab('a').querySelector('code')?.textContent).toBe('a');
    expect(screen.getByRole('tab', { name: 'a' })).toBe(tab('a'));
  });

  it('a_titled_tab_shows_no_code', () => {
    mount(['a'], view([summary('a', 'Alpha doc')]));
    expect(tab('a').querySelector('code')).toBeNull();
  });

  it('unlisted_ids_show_their_id', () => {
    mount(['ghost', 'broken'], view([summary('other', 'Other')], [{ panel: 'broken', reason: 'bad' }]));
    expect(tab('ghost').textContent).toBe('ghost');
    expect(tab('ghost').querySelector('code')?.textContent).toBe('ghost');
    expect(tab('ghost').getAttribute('data-panel-entry')).toBe('missing');
    expect(tab('broken').textContent).toBe('broken');
    expect(tab('broken').getAttribute('data-panel-entry')).toBe('skipped');
  });

  it('before_the_first_list_tabs_show_loading', () => {
    mount(['a', 'b'], { session: 0, connected: false, list: null, authoritative: false });
    expect(tab('a').textContent).toBe('a');
    expect(tab('a').getAttribute('data-panel-entry')).toBe('loading');
    expect(section().getAttribute('data-view-state')).toBe('loading');
    expect(body().textContent).toBe('Loading…');
  });

  it('a_dangling_id_shows_missing', () => {
    mount(['gone'], view([summary('other')]));
    expect(section().getAttribute('data-view-state')).toBe('missing');
    expect(section().getAttribute('data-panel-id')).toBe('gone');
    expect(body().textContent).toBe('Panel gone is missing');
    expect(body().querySelector('code')?.textContent).toBe('gone');
  });

  it('a_removed_entry_shows_missing', () => {
    mount(['a'], view([summary('a', 'Was here', 'removed')]));
    expect(body().textContent).toBe('Panel a is missing');
    expect(body().querySelector('code')?.textContent).toBe('a');
    expect(tab('a').textContent).toBe('a');
  });

  it('a_skipped_id_shows_its_reason', () => {
    mount(['broken'], view([], [{ panel: 'broken', reason: "panel.json can't be used" }]));
    expect(section().getAttribute('data-view-state')).toBe('skipped');
    expect(body().textContent).toBe("Panel broken isn't loaded: panel.json can't be used");
    expect(body().querySelector('code')?.textContent).toBe('broken');
  });

  it('a_trimmed_panel_shows_the_trim_reason', () => {
    const reason = 'left out to fit one message';
    mount(['big'], view([], [{ panel: 'big', reason }]));
    expect(body().textContent).toBe(`Panel big isn't loaded: ${reason}`);
  });

  it('skipped_entries_without_tabs_change_nothing', () => {
    const plain = mount(['a'], view([summary('a', 'Alpha')]));
    const before = document.body.innerHTML;
    plain.rerender(view([summary('a', 'Alpha')], [{ panel: 'nowhere', reason: 'bad' }]));
    expect(document.body.innerHTML).toBe(before);
  });

  it('shows a list error that is not the loading text', () => {
    mount(['a'], view([summary('a')], [], 'panels/ could not be read'));
    expect(screen.getByText('panels/ could not be read').getAttribute('role')).toBe('alert');
  });

  it('a_records_panel_is_drawn_by_the_data_panel', () => {
    const onReviewApprove = vi.fn();
    const records: PanelSummary = {
      ...summary('rec', null, 'untrusted'),
      renderer: 'records',
      plugin: { reference: 'jira@1/log', kind: null, refresh: null, manifestHash: 'h', announcement: null },
    };
    render(
      <TileTree
        layout={layout(['rec', 'doc'])}
        tab={firstTab(layout(['rec', 'doc']))}
        strip={null}
        notice={null}
        error={null}
        focusedTile="t2"
        activeTabs={{}}
        onFocus={vi.fn()}
        onSelectTab={vi.fn()}
        onSplit={vi.fn()}
        onClose={vi.fn()}
        terminalPort={new MemoryTerminalPort()}
        createAdapter={fakeXtermFactory().factory}
        space={SPACE}
        panels={view([records, summary('doc')])}
        panelPort={new MemoryPanelPort()}
        onReviewApprove={onReviewApprove}
      />,
    );
    const panel = body().querySelector('section.data-panel') as HTMLElement;
    expect(panel.getAttribute('data-view-state')).toBe('untrusted');
    expect(body().querySelector('section.view-panel')).toBeNull();
    screen.getByRole('button', { name: 'Review and approve' }).click();
    expect(onReviewApprove).toHaveBeenCalledWith('rec');
  });

  it('a markdown panel is still drawn by the view panel', () => {
    mount(['a'], view([summary('a')]));
    expect(section().getAttribute('data-view-state')).toBe('validating');
    expect(body().querySelector('section.data-panel')).toBeNull();
  });
});

it('opens one find bar, in the focused tile, and none while a tile without a document has the focus', async () => {
  const port = new MemoryPanelPort();
  port.autoAnswer((panel) => ({
    space: SPACE.path, id: panel, revision: '1' as DecimalU64, renderer: 'markdown', source: `# ${panel}`, state: 'validated', error: null,
  }));
  const inputs = tileInputs(port);
  const both = layout(['one']);
  const { root } = firstTab(both);
  if (root.type !== 'split' || root.b.type !== 'tile') throw new Error('not two tiles');
  root.b.panels = ['two', '.active-terminal'];
  const element = (focusedTile: string, activeTabs = {}) => (
    <TileTree
      {...inputs} focusedTile={focusedTile} activeTabs={activeTabs} layout={both} tab={firstTab(both)} strip={null}
      panels={view([summary('one', null, 'validated'), summary('two', null, 'validated')])}
    />
  );
  const rendered = render(element('t1'));
  // Set in the commit that follows the drawing, as the bar's shortcut is.
  await vi.waitFor(() => expect(document.querySelectorAll('[data-shown-revision="1"]')).toHaveLength(2));
  const press = () => fireEvent.keyDown(document.body, { key: 'f', metaKey: true });
  const bars = () => [...document.querySelectorAll('.view-panel-find')].map((bar) => bar.closest('.tile')?.getAttribute('data-tile-id'));
  press();
  expect(bars()).toEqual(['t1']);
  rendered.rerender(element('t2'));
  expect(bars()).toEqual([]);
  press();
  expect(bars()).toEqual(['t2']);
  rendered.rerender(element('t2', { t2: '.active-terminal' }));
  expect(press()).toBe(true);
  expect(bars()).toEqual([]);
});

it('380: Changes in the bar of a file’s tile, with the space’s settings in its line', async () => {
  const port = new MemoryPanelPort();
  const show = (settings: SettingsListing | null) => (
    <TileTree {...tileInputs(port)} layout={layout(['plan'])} tab={firstTab(layout(['plan']))} strip={null} settings={settings}
      panels={view([{ ...summary('plan'), file: { path: 'plan.md' } }])} />
  );
  const { rerender } = render(show(null));
  const button = screen.getByRole('button', { name: 'Changes' });
  fireEvent.click(button);
  const base = () => within(body()).getByRole('button', { name: /^Compared with/ });
  expect([button.getAttribute('aria-pressed'), base().getAttribute('aria-disabled')]).toEqual(['true', 'true']);
  rerender(show({ state: 'loaded', values: new Map([['git.base', 'v1']]), reason: null }));
  expect([base().textContent, base().getAttribute('aria-disabled')]).toEqual(['Compared with v1', null]);
  fireEvent.click(button);
  expect([button.getAttribute('aria-pressed'), within(body()).queryByRole('button')]).toEqual(['false', null]);
});
