import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { defaultClientState, emptySpaceState, type ClientState } from '../../src/model/clientState';
import type { DecimalU64 } from '../../src/model/ids';
import type { LayoutSnapshot } from '../../src/model/layout';
import { PanelRequestError, type PanelResultContent, type PanelSummary, type ResultAnnouncement, type SelectionMutation } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { App } from '../../src/shell/App';
import samplesKind from '../fixtures/m4-samples/kinds/samples.json';
import { installIntersectionObserver } from '../support/fakeIntersectionObserver';
import { fakeXtermFactory } from '../support/fakeXterm';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { holdDetailActivations, MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, HOST_B, host, snapshot, space } from '../support/snapshots';
import { geometry } from '../support/viewGeometry';

const PATH = '/src/alpha';
const NATIVE = '7' as DecimalU64;
const HASH = 'ab'.repeat(32);

const ref = (n: number) => ({ id: String(n), backend: 'linear' });
const row = (n: number): JsonObject => ({ title: `Issue ${n}`, ref: ref(n) });

function summary(resultId: string, laterPages: string[] = []): PanelSummary {
  const announcement: ResultAnnouncement = {
    resultId: resultId as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
    descriptorHash: 'descriptor', recordType: 'plugin/items@1', bytes: 10, records: 2, errors: 0,
    recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current', freshPublication: true,
    ...(laterPages.length === 0 ? {} : { laterPages: laterPages as DecimalU64[] }),
  };
  return {
    id: 'a', title: 'a', renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null,
    lifetime: 'persistent', createdBy: null,
    plugin: {
      reference: 'a@1/list', kind: { id: 'a/list', hash: HASH }, manifestHash: 'manifest',
      refresh: { policy: 'manual', intervalSecs: null }, announcement,
    },
  };
}

const definition: JsonObject = {
  record: { type: 'object', properties: { title: { type: 'string' }, ref: { type: 'object' } } },
  selection: { sets: 'selected_issue', value: '/ref', schema: { type: 'object' } },
  paging: { mode: 'append', key: '/ref' },
  view: { node: 'list', item: { node: 'text', value: '/title' }, on: { click: [{ type: 'select', value: '/ref' }] } },
};

function page(panel: string, resultId: string, records: JsonObject[], nextCursor: string | null): PanelResultContent {
  return {
    space: PATH, panel, resultId: resultId as DecimalU64, descriptorHash: 'descriptor', kindHash: HASH,
    descriptor: parseDescriptor({ record_type: 'plugin/items@1' })!,
    result: parseResult({ records, page: { next_cursor: nextCursor, truncated: false } })!,
    appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
  };
}

const layout: LayoutSnapshot = {
  space: PATH, layoutRevision: '1' as DecimalU64, readOnly: false, error: null, dropped: null,
  tabs: oneTab({ type: 'tile', id: 'left', panels: ['a'], active: 'a' }),
};

const saved = (): ClientState => ({
  ...defaultClientState(), lastSpace: { spaceId: PATH, selectedAtMs: '1' as DecimalU64 },
  spaces: { [PATH]: emptySpaceState(PATH) },
});

const notes: PanelSummary = {
  id: 'notes', title: 'Notes', renderer: 'markdown', revision: '1' as DecimalU64,
  state: 'validated', error: null, createdBy: null, lifetime: 'persistent',
};

async function mount(withNotes = false) {
  const panels = new MemoryPanelPort();
  const layouts = new MemoryLayoutPort();
  let request = '0' as DecimalU64;
  const onWatch = layouts.onWatch;
  layouts.onWatch = (h, s, id) => { request = id; onWatch?.(h, s, id); };
  const rendered = render(<App port={new MemoryHostsPort(snapshot([
    host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH), space(HOST_A, '/src/beta')]),
    host('remote', HOST_B, { kind: 'connected' }, [space(HOST_B, '/remote')]),
  ]))} clientStatePort={new MemoryClientStatePort(new Map([[HOST_A, saved()]]))} layoutPort={layouts} panelPort={panels}
    terminalPort={new MemoryTerminalPort()} createAdapter={fakeXtermFactory().factory} />);
  await waitFor(() => expect(layouts.calls.filter((call) => call.kind === 'watch')).toHaveLength(1));
  if (withNotes) {
    panels.autoAnswer({
      notes: { id: notes.id, space: PATH, revision: notes.revision, renderer: 'markdown', state: 'validated', source: '# Notes', error: null },
    });
  }
  act(() => layouts.push(HOST_A, withNotes
    ? { ...layout, tabs: oneTab({ type: 'tile', id: 'left', panels: ['a', notes.id], active: 'a' }) } : layout));
  const authority = (entries: PanelSummary[], correlated = true) => act(() => panels.emit({
    kind: 'list', hostId: HOST_A, nativeSession: NATIVE, request: correlated ? request : null,
    list: { space: PATH, panels: withNotes ? [...entries, notes] : entries, closedPanels: [], skipped: [], error: null },
  }));
  const rowOf = (n: number) => within(document.querySelector('section[data-panel-id="a"]') as HTMLElement)
    .getByText(`Issue ${n}`).closest('[role="listitem"]')!;
  const applied = (mutation: SelectionMutation) => act(() => panels.emit({
    ...mutation, kind: 'selection_reply', outcome: 'applied', valueJson: mutation.valueJson,
  }));
  const draw = async (resultId: string, records: JsonObject[], nextCursor: string | null) => {
    authority([summary(resultId)]);
    await waitFor(() => expect(panels.resultSends.filter((send) => send.resultId === resultId)).toHaveLength(1));
    await act(async () => panels.resultSends.find((send) => send.resultId === resultId)!.resolve(page('a', resultId, records, nextCursor)));
    if (panels.kindSends.length > 0 && panels.kindSends.length === 1) await act(async () => panels.kindSends[0]!.resolve(definition));
  };
  const pullLater = async (first: string, later: string, records: JsonObject[], nextCursor: string | null) => {
    authority([summary(first, [later])]);
    await waitFor(() => expect(panels.resultSends.some((send) => send.resultId === later)).toBe(true));
    await act(async () => panels.resultSends.find((send) => send.resultId === later)!.resolve(page('a', later, records, nextCursor)));
  };
  return { panels, layouts, authority, rowOf, applied, draw, pullLater, ...rendered };
}

const current = (node: Element) => node.getAttribute('aria-current') === 'true';

describe('App paging with a plugin-owned kind', () => {
  it('appends the next page in the authored View and selects a sample from it', async () => {
    const { panels, authority } = await mount();
    const scope = { hostId: HOST_A, space: PATH, panel: 'a' };
    const firstId = '10' as DecimalU64;
    const laterId = '11' as DecimalU64;
    const recordType = 'm4-samples/samples@1';
    const catalogue = {
      id: scope.panel, title: 'Sample catalogue', renderer: 'records', revision: '1' as DecimalU64,
      state: 'validated', error: null, lifetime: 'persistent', createdBy: null,
      plugin: {
        reference: 'm4-samples@1/samples', kind: { id: 'm4-samples/samples', hash: HASH }, manifestHash: 'manifest',
        refresh: { policy: 'manual', intervalSecs: null },
        announcement: {
          resultId: firstId, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
          descriptorHash: 'descriptor', recordType, bytes: 128, records: 1, errors: 0,
          recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current', freshPublication: true,
        },
      },
    } satisfies PanelSummary;
    const descriptor = parseDescriptor({ record_type: recordType })!;
    const samplePage = (resultId: DecimalU64, record: JsonObject, nextCursor: string | null): PanelResultContent => ({
      ...page(scope.panel, resultId, [record], nextCursor), descriptor,
    });

    authority([catalogue]);
    const firstPull = { ...scope, resultId: firstId };
    await waitFor(() => expect(panels.resultSends).toMatchObject([firstPull]));
    await act(async () => panels.resultSends[0]!.resolve(
      samplePage(firstId, { id: 'sample-a', label: 'Amber sample' }, 'second'),
    ));
    await waitFor(() => expect(panels.kindSends).toMatchObject([{ hostId: HOST_A, hash: HASH }]));
    await act(async () => panels.kindSends[0]!.resolve(samplesKind));

    const view = within(screen.getByTestId('kind-result-view'));
    const sampleLabels = () => view.getAllByRole('listitem').map((item) => item.textContent);
    expect(view.getByRole('heading', { name: 'M4-D3 sample cards' })).toBeTruthy();
    expect(sampleLabels()).toEqual(['Amber sample']);
    expect(view.queryByText('Cobalt sample')).toBeNull();
    expect(panels.pageRequests).toHaveLength(0);

    fireEvent.click(view.getByRole('button', { name: 'Load more' }));
    expect(panels.pageRequests).toMatchObject([{ ...scope, cursor: 'second' }]);
    await act(async () => panels.pageRequests[0]!.resolve({ outcome: 'published', resultId: laterId }));
    authority([{
      ...catalogue,
      plugin: { ...catalogue.plugin, announcement: { ...catalogue.plugin.announcement, laterPages: [laterId] } },
    }], false);
    await waitFor(() => expect(panels.resultSends).toMatchObject([firstPull, { ...scope, resultId: laterId }]));
    await act(async () => panels.resultSends[1]!.resolve(
      samplePage(laterId, { id: 'sample-b', label: 'Cobalt sample' }, null),
    ));

    expect(sampleLabels()).toEqual(['Amber sample', 'Cobalt sample']);
    expect(view.queryByTestId('view-load-more')).toBeNull();
    expect(panels.pageRequests).toHaveLength(1);
    expect(panels.kindSends).toHaveLength(1);
    expect(panels.selections).toHaveLength(0);
    fireEvent.click(view.getByText('Cobalt sample'));
    expect(panels.selections).toMatchObject([{
      hostId: HOST_A, nativeSession: NATIVE, space: PATH,
      reason: 'gesture', key: 'selected_sample', valueJson: '"sample-b"',
    }]);
  });
});

describe('App paging and the selection', () => {
  afterEach(() => vi.restoreAllMocks());

  it('keeps a page-2 selection through a refresh, and marks it again when Load more brings it back', async () => {
    const app = await mount();
    await app.draw('10', [row(1), row(2)], 'c2');
    await app.pullLater('10', '11', [row(3)], null);
    fireEvent.click(app.rowOf(3));
    expect(app.panels.selections).toHaveLength(1);
    expect(app.panels.selections[0]).toMatchObject({ reason: 'gesture', valueJson: JSON.stringify(ref(3)) });
    app.applied(app.panels.selections[0]!);
    expect(current(app.rowOf(3))).toBe(true);

    await app.draw('30', [row(1), row(2)], 'c2');
    expect(screen.queryByText('Issue 3')).toBeNull();
    expect(app.panels.selections).toHaveLength(1);
    expect(app.panels.selections.some((mutation) => mutation.reason === 'cleared')).toBe(false);

    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    expect(app.panels.pageRequests).toMatchObject([{ space: PATH, panel: 'a', cursor: 'c2' }]);
    await act(async () => app.panels.pageRequests[0]!.resolve({ outcome: 'published', resultId: '31' as DecimalU64 }));
    await app.pullLater('30', '31', [row(3)], null);
    expect(current(app.rowOf(3))).toBe(true);
    expect(app.panels.selections).toHaveLength(1);
  });

  it('keeps a page-1 selection when a later last page lacks it', async () => {
    const app = await mount();
    await app.draw('10', [row(1), row(2)], 'c2');
    fireEvent.click(app.rowOf(1));
    app.applied(app.panels.selections[0]!);
    await app.pullLater('10', '11', [row(3)], null);
    expect(current(app.rowOf(1))).toBe(true);
    expect(app.panels.selections).toHaveLength(1);
  });

  it('keeps a page-1 selection through a refresh that shrinks the list after Load more', async () => {
    const app = await mount();
    await app.draw('10', [row(1), row(2)], 'c2');
    fireEvent.click(app.rowOf(1));
    app.applied(app.panels.selections[0]!);
    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    await act(async () => app.panels.pageRequests[0]!.resolve({ outcome: 'published', resultId: '11' as DecimalU64 }));
    await app.pullLater('10', '11', [row(3)], null);

    await app.draw('20', [row(2)], null);
    expect(screen.queryByText('Issue 1')).toBeNull();
    expect(app.panels.selections).toHaveLength(1);
  });

  it('selects a record of a later page with the ref the assembled list holds', async () => {
    const app = await mount();
    await app.draw('10', [row(1), row(2)], 'c2');
    await app.pullLater('10', '11', [row(3), row(4)], 'c3');
    fireEvent.click(app.rowOf(4));
    expect(app.panels.selections[0]).toMatchObject({ valueJson: JSON.stringify(ref(4)) });
  });

  it('says in which result a row was chosen when no detail can open', async () => {
    const app = await mount();
    const owners = holdDetailActivations(app.panels);
    await app.draw('10', [row(1), row(2)], 'c2');
    await app.pullLater('10', '11', [row(3), row(4)], 'c3');
    const focused = vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    fireEvent.click(app.rowOf(4));
    focused.mockRestore();
    expect(owners).toEqual([]);
    expect(app.panels.selections).toMatchObject([
      { valueJson: JSON.stringify(ref(4)), chosenIn: { panel: 'a', resultId: '11', row: 1 } },
    ]);
  });

  /** Selects a row of page 2 and has the daemon apply it. */
  async function selectedOnPageTwo() {
    const app = await mount();
    await app.draw('10', [row(1), row(2)], 'c2');
    await app.pullLater('10', '11', [row(3)], null);
    fireEvent.click(app.rowOf(3));
    app.applied(app.panels.selections[0]!);
    return app;
  }
  type Mounted = Awaited<ReturnType<typeof mount>>;
  /** A background refresh: a new first page announced with its later page already published. */
  async function refreshed(app: Mounted, first: string, records: JsonObject[], later: string, more: JsonObject[]) {
    app.authority([summary(first, [later])], false);
    await waitFor(() => expect(app.panels.resultSends.some((send) => send.resultId === first)).toBe(true));
    await act(async () => app.panels.resultSends.find((send) => send.resultId === first)!
      .resolve(page('a', first, records, 'c2')));
    await waitFor(() => expect(app.panels.resultSends.some((send) => send.resultId === later)).toBe(true));
    await act(async () => app.panels.resultSends.find((send) => send.resultId === later)!
      .resolve(page('a', later, more, null)));
  }
  /** A refresh that leaves one complete page: whole-list evidence for Vanishing. */
  async function shrunk(app: Mounted, resultId: string, records: JsonObject[]) {
    app.authority([summary(resultId)]);
    await waitFor(() => expect(app.panels.resultSends.some((send) => send.resultId === resultId)).toBe(true));
    await act(async () => app.panels.resultSends.find((send) => send.resultId === resultId)!
      .resolve(page('a', resultId, records, null)));
    if (app.panels.kindSends.at(-1) !== undefined) await act(async () => app.panels.kindSends.at(-1)!.resolve(definition));
  }

  it('keeps a page-2 row marked through a background refresh', async () => {
    const app = await selectedOnPageTwo();
    await refreshed(app, '20', [row(9), row(1)], '21', [row(3), row(2)]);
    expect(screen.getByText('Issue 9')).toBeTruthy();
    expect(current(app.rowOf(3))).toBe(true);
    expect(app.panels.selections).toHaveLength(1);
  });

  it('does not clear a removed selection of a list with later pages', async () => {
    const app = await selectedOnPageTwo();
    await refreshed(app, '20', [row(1), row(2)], '21', [row(4)]);
    expect(screen.queryByText('Issue 3')).toBeNull();
    await shrunk(app, '30', [row(1), row(2)]);
    expect(screen.queryByText('Issue 4')).toBeNull();
    expect(app.panels.selections).toHaveLength(1);
  });

  /** Shows the other space and comes back, under a new watch of this one. */
  async function leaveAndReturn(app: Mounted) {
    fireEvent.click(screen.getByRole('button', { name: 'beta' }));
    expect(document.querySelector('section[data-panel-id="a"]')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
    await waitFor(() => expect(app.layouts.calls.filter((call) => call.kind === 'watch')).toHaveLength(3));
    act(() => app.layouts.push(HOST_A, layout));
  }

  it('shows every loaded page and the marked row again after a space switch', async () => {
    const app = await selectedOnPageTwo();
    await leaveAndReturn(app);
    const before = app.panels.resultSends.length;
    app.authority([summary('10', ['11'])]);
    await waitFor(() => expect(app.panels.resultSends.length).toBe(before + 1));
    await act(async () => app.panels.resultSends.at(-1)!.resolve(page('a', '10', [row(1), row(2)], 'c2')));
    await act(async () => app.panels.kindSends.at(-1)!.resolve(definition));
    await waitFor(() => expect(app.panels.resultSends.length).toBe(before + 2));
    await act(async () => app.panels.resultSends.at(-1)!.resolve(page('a', '11', [row(3)], null)));
    expect(app.panels.resultSends.slice(before).map((send) => send.resultId)).toEqual(['10', '11']);
    expect(current(app.rowOf(3))).toBe(true);
  });

  it('keeps the selection of a list that shrank while another space was shown', async () => {
    const app = await selectedOnPageTwo();
    await leaveAndReturn(app);
    await shrunk(app, '30', [row(1), row(2)]);
    expect(screen.getByText('Issue 2')).toBeTruthy();
    expect(app.panels.selections.some((mutation) => mutation.reason === 'cleared')).toBe(false);
  });

  it('keeps the place in a long list across a background refresh', async () => {
    geometry();
    const app = await mount();
    const range = (from: number, to: number) => Array.from({ length: to - from }, (_, i) => row(from + i));
    await app.draw('10', range(1, 41), 'c2');
    await app.pullLater('10', '11', range(41, 81), null);
    fireEvent.click(app.rowOf(3));
    app.applied(app.panels.selections[0]!);
    const list = () => screen.getByTestId('view-list');
    const offsetOf = (n: number) => parseFloat((app.rowOf(n) as HTMLElement).style.top) - list().scrollTop;
    const scroll = (top: number) => {
      list().scrollTop = top;
      fireEvent.scroll(list());
    };
    scroll(49 * 28 + 10);
    expect(offsetOf(50)).toBe(-10);
    const before = list();

    await refreshed(app, '20', [row(101), row(102), ...range(1, 41)], '21', range(41, 81));
    vi.unstubAllGlobals();

    expect(list()).not.toBe(before);
    expect(offsetOf(50)).toBe(-10);
    // The clicked row keeps the focus, out of sight: nothing scrolls back to it.
    expect(document.activeElement).toBe(app.rowOf(3));
    expect(offsetOf(3)).toBeLessThan(-28);
    scroll(0);
    expect(current(app.rowOf(3))).toBe(true);
    expect(app.panels.selections).toHaveLength(1);
  });

  it('still clears a selection that vanished from a complete refreshed first page', async () => {
    const app = await mount();
    await app.draw('10', [row(1), row(2)], null);
    fireEvent.click(app.rowOf(1));
    app.applied(app.panels.selections[0]!);
    await app.draw('20', [row(2)], null);
    await waitFor(() => expect(app.panels.selections.some((mutation) => mutation.reason === 'cleared')).toBe(true));
  });
});

async function mountInfinitePaging() {
  const io = installIntersectionObserver();
  const { panels, layouts, authority } = await mount(true);
  const drawPage = async (id: string, issue: number, cursor: string, mode: 'infinite' | 'button' = 'infinite') => {
    const send = panels.resultSends.at(-1)!;
    expect(send.resultId).toBe(id);
    const kinds = panels.kindSends.length;
    const hash = mode === 'infinite' ? HASH : 'cd'.repeat(32);
    await act(async () => send.resolve({ ...page('a', id, [row(issue)], cursor), kindHash: hash }));
    if (panels.kindSends.length > kinds) {
      expect(panels.kindSends.at(-1)?.hash).toBe(hash);
      await act(async () => panels.kindSends.at(-1)!.resolve({
        ...definition, view: { node: 'list', paging: mode, item: { node: 'text', value: '/title' } },
      }));
    }
    expect(screen.getByText(`Issue ${issue}`)).toBeTruthy();
  };
  const showEnd = async () => {
    for (const target of screen.queryAllByTestId('view-page-sentinel')) io.sample(target, 1);
    await act(async () => io.frame());
  };
  const select = (name: string) => fireEvent.click(screen.getByRole('tab', { name }));
  const hide = () => {
    const old = screen.getByTestId('kind-result-view');
    select('Notes');
    expect(old.isConnected).toBe(false);
  };
  const offers = () => panels.pageRequests.map(({ cursor }) => cursor);
  const retry = () => fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
  const superseded = () => act(async () => panels.pageRequests.at(-1)!.resolve({ outcome: 'superseded' }));
  return { panels, layouts, authority, drawPage, showEnd, select, hide, offers, retry, superseded };
}

describe('App infinite paging', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('does not count a newer button-only request against an unattempted cached infinite base', async () => {
    const { layouts, authority, drawPage, showEnd, select, hide, offers, retry, superseded } = await mountInfinitePaging();
    authority([summary('10')]);
    await drawPage('10', 1, 'infinite');
    expect(screen.getByTestId('view-page-sentinel')).toBeTruthy();
    expect(offers()).toEqual([]);

    authority([summary('20')], false);
    await drawPage('20', 2, 'button', 'button');
    expect(screen.queryByTestId('view-page-sentinel')).toBeNull();
    retry();
    expect(offers()).toEqual(['button']);
    await superseded();

    hide();
    authority([summary('10')], false);
    select('a');
    await drawPage('10', 1, 'infinite');
    await showEnd();
    expect(offers()).toEqual(['button', 'infinite']);
    expect(layouts.calls.filter(({ kind }) => kind === 'watch')).toHaveLength(1);
  });

  it.each(['failed', 'timed out'] as const)(
    'older_cached_base_never_rearms_after_newer_base_attempt (A %s)',
    async (outcome) => {
      // Adjacent bases above the last safe integer, with A's later tail newer than B.
      const A = '9007199254740992';
      const B = '9007199254740993';
      const tailOfA = '9007199254740994';
      const { panels, layouts, authority, drawPage, showEnd, select, hide, offers, retry, superseded } = await mountInfinitePaging();
      authority([summary(A)]);
      await drawPage(A, 1, 'old');
      await showEnd();
      expect(offers()).toEqual(['old']);
      await act(async () => {
        const request = panels.pageRequests[0]!;
        if (outcome === 'failed') request.resolve({ outcome: 'failed', code: 'loader_failed', message: 'failed A' });
        else request.reject(new PanelRequestError(null, 'No reply from the host within 120 s.'));
      });
      expect(screen.getByRole('alert').textContent).toMatch(/Couldn't load more/);

      // Reconstruct the failed offer before any progress: remounting isn't a retry.
      hide();
      select('a');
      await drawPage(A, 1, 'old');
      await showEnd();
      expect(offers()).toEqual(['old']);

      authority([summary(B)], false);
      await drawPage(B, 2, 'new');
      await showEnd();
      expect(offers()).toEqual(['old', 'new']);
      await superseded();

      // The same watch restores cached A. Explicit Load more is allowed, even though auto isn't.
      hide();
      authority([summary(A)], false);
      select('a');
      await drawPage(A, 1, 'old');
      await showEnd();
      expect(offers()).toEqual(['old', 'new']);
      retry();
      expect(offers()).toEqual(['old', 'new', 'old']);
      await act(async () => panels.pageRequests[2]!.resolve({ outcome: 'published', resultId: tailOfA as DecimalU64 }));
      authority([summary(A, [tailOfA])], false);
      await drawPage(tailOfA, 3, 'old-tail');
      await showEnd();
      expect(offers()).toEqual(['old', 'new', 'old']);

      // Even another explicit admission on the older base with a greater tail cannot lower B.
      retry();
      expect(offers()).toEqual(['old', 'new', 'old', 'old-tail']);
      await superseded();
      authority([summary(B)], false);
      await drawPage(B, 2, 'new');
      await showEnd();
      expect(offers()).toEqual(['old', 'new', 'old', 'old-tail']);
      expect(layouts.calls.filter(({ kind }) => kind === 'watch')).toHaveLength(1);
    },
  );
});
