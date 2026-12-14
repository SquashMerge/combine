import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { parseDecimalU64, type DecimalU64, type HostId } from '../../src/model/ids';
import type { LayoutSnapshot } from '../../src/model/layout';
import type { PanelList, PanelState, PanelSummary, ResultAnnouncement, SpacePanelsView } from '../../src/model/panels';
import { parseDescriptor, parseResult } from '../../src/model/records';
import { createPageAttempts, type PageAttempts } from '../../src/panels/laterPages';
import * as lazy from '../../src/renderers/lazy';
import { TileTree } from '../../src/shell/TileTree';
import { installIntersectionObserver } from '../support/fakeIntersectionObserver';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { HOST_ID, MemoryTerminalPort } from '../support/memoryTerminalPort';
import { installTerminalDom } from '../support/terminalDom';

vi.mock(import('../../src/renderers/lazy'), { spy: true });

const HOST = HOST_ID as HostId;
const SPACE = { hostId: HOST, path: '/work' };

function layout(panels: string[], active: string | null = panels[0] ?? null): LayoutSnapshot {
  return {
    space: '/work',
    layoutRevision: '1' as DecimalU64,
    root: {
      type: 'split',
      dir: 'h',
      ratio: 0.5,
      a: { type: 'tile', id: 't1', panels, active },
      b: { type: 'tile', id: 't2', panels: [], active: null },
    },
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

function mount(
  panelIds: string[],
  panels: SpacePanelsView | null,
  options: { active?: string | null; focused?: string; pageAttempts?: ReadonlyMap<string, PageAttempts> } = {},
) {
  const port = new MemoryPanelPort();
  const element = (next: SpacePanelsView | null) => (
    <TileTree
      layout={layout(panelIds, options.active)}
      notice={null}
      error={null}
      focusedTile={options.focused ?? 't2'}
      activeTabs={{}}
      onFocus={vi.fn()}
      onSelectTab={vi.fn()}
      onSplit={vi.fn()}
      onClose={vi.fn()}
      terminalPort={new MemoryTerminalPort()}
      createAdapter={fakeXtermFactory().factory}
      space={SPACE}
      panels={next}
      pageAttempts={options.pageAttempts}
      panelPort={port}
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
  vi.unstubAllGlobals();
});

const registration = parseDecimalU64('9007199254740993');
const base = parseDecimalU64('9007199254740995');
const generation = parseDecimalU64('9007199254740997');
const nextGeneration = parseDecimalU64('9007199254740998');
const kindHash = 'ab'.repeat(32);
const descriptorHash = 'cd'.repeat(32);

function sharedIssues(announce: Partial<ResultAnnouncement> = {}): SpacePanelsView {
  return {
    ...view([{
      ...summary('issues', 'Issues', 'validated'),
      renderer: 'records',
      plugin: {
        reference: 'gh@1/issues', kind: { id: 'combine/issue-list', hash: kindHash },
        refresh: { policy: 'manual', intervalSecs: null }, manifestHash: 'ef'.repeat(32),
        announcement: {
          resultId: base, generation, targetGeneration: generation, descriptorHash,
          recordType: 'combine/row@1', bytes: 1024, records: 1, errors: 0, recordsCapped: false,
          asOfMs: 0, finishedMs: 0, mark: 'current', ...announce,
        },
      },
    }]),
    nativeSession: registration,
  };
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
  it('forwards a shared draw’s announced generation for visibility and gestures, but never retags an automatic callback', async () => {
    const io = installIntersectionObserver();
    const actual = await vi.importActual<typeof lazy>('../../src/renderers/lazy');
    let prepared!: () => void;
    const preparing = new Promise<void>((resolve) => { prepared = resolve; });
    vi.mocked(lazy.renderSource).mockImplementationOnce(async (...args) => {
      await preparing;
      return actual.renderSource(...args);
    });
    const pageAttempts = new Map([['issues', createPageAttempts(() => true, () => false)]]);
    const tile = mount(['issues'], sharedIssues(), { pageAttempts });
    const { port } = tile;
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
    tile.rerender(sharedIssues({ targetGeneration: nextGeneration, mark: 'failed' }));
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

  it.each(['missing registration', 'missing watch', 'retired watch', 'changed registration', 'changed session', 'replaced draw'])(
    'cannot refresh without the exact live draw scope (%s)', async (reason) => {
      let live = true;
      const pageAttempts = reason === 'missing watch' ? undefined
        : new Map([['issues', createPageAttempts(() => live, () => false)]]);
      const first = sharedIssues();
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
      } else if (reason === 'replaced draw') {
        const replacement = parseDecimalU64('9007199254740999');
        tile.rerender(sharedIssues({ resultId: replacement }));
        expect(signal?.aborted).toBe(false);
        await act(async () => port.resultSends[1]?.resolve(result(replacement)));
        expect(shown.isConnected).toBe(false);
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
