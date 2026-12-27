import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ClientStatePort } from '../../src/ipc/port';
import {
  type ClientSpaceState, type ClientState, defaultClientState, emptySpaceState,
} from '../../src/model/clientState';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { LayoutNode } from '../../src/model/layout';
import {
  PANELS_LOADING, type PanelContent, type PanelList, type PanelResultContent, type PanelSummary,
  type SelectionMutation,
} from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { keepMarkdownPlaces } from '../../src/panels/markdownReader';
import { forgetPanelView, keepPanelViews } from '../../src/panels/panelViewMemory';
// Loaded up front: under fake timers a test can't wait for the renderer's first import.
import '../../src/renderers/records/render';
import { App } from '../../src/shell/App';
import { DeferredClientStatePort } from '../support/deferredClientStatePort';
import { MemoryClientStatePort } from '../support/memoryClientStatePort';
import { MemoryHostsPort } from '../support/memoryHostsPort';
import { MemoryLayoutPort, oneTab } from '../support/memoryLayoutPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { MemoryTerminalPort } from '../support/memoryTerminalPort';
import { HOST_A, host, snapshot, space } from '../support/snapshots';
import { geometry, ROW } from '../support/viewGeometry';
import {
  DIFFS, files, foldButton, isOpen, layOut, lineAt, offsetOf as below, read, row as fileRow, settle,
} from '../support/diffPanel';

vi.mock('../../src/panels/markdownReader', { spy: true });

const PATH = '/src/alpha';
const BETA = '/src/beta';
const SAVE_MS = 500;
const HASH = 'ab'.repeat(32);
const OLD_HASH = 'cd'.repeat(32);

const record = { type: 'object', properties: { id: { type: 'integer' }, title: { type: 'string' } } };
const SELECTION = { sets: 'selected', value: '/id' };
const SELECT_ON_CLICK = { click: [{ type: 'select', value: '/id' }] };
const PAGED = { mode: 'append', key: '/id' };
const list = { node: 'list', item: { node: 'text', value: '/title' }, on: SELECT_ON_CLICK };

/** The kind a panel is drawn with, by how it draws its records. */
const KINDS = {
  view: {
    record, paging: PAGED, selection: SELECTION,
    view: {
      node: 'table', on: SELECT_ON_CLICK,
      columns: [{ label: 'Title', sort: '/title', filter: true, cell: { node: 'text', value: '/title' } }],
    },
  },
  columns: {
    record, paging: PAGED,
    view: {
      node: 'table',
      columns: [
        { label: 'Title', sort: '/title', filter: true, cell: { node: 'text', value: '/title' } },
        { label: 'Number', sort: '/id', filter: true, cell: { node: 'text', value: '/id' } },
        { label: 'Again', cell: { node: 'text', value: '/title' } },
      ],
    },
  },
  paged: { record, paging: PAGED, selection: SELECTION, view: list },
  unpaged: { record, selection: SELECTION, view: list },
  diff: {
    record: { type: 'object', properties: { path: { type: 'string' } } }, paging: { mode: 'append', key: '/path' },
    view: DIFFS,
  },
} satisfies Record<string, JsonObject>;
/** `native` is a static records panel, drawn by the records table. */
type Drawing = keyof typeof KINDS | 'native';

const title = (n: number) => `Item ${String(n).padStart(3, '0')}`;
const range = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => from + i);

function summary(id: string, drawing: Drawing, resultId: string, hash = HASH): PanelSummary {
  const base: PanelSummary = {
    id, title: id, renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null,
    createdBy: null, lifetime: id === 'scratch' ? 'scratch' : 'persistent', plugin: null,
  };
  if (drawing === 'native') return base;
  return {
    ...base,
    plugin: {
      reference: 'a@1/list', kind: { id: 'a/list', hash }, manifestHash: 'manifest',
      refresh: { policy: 'manual', intervalSecs: null },
      announcement: {
        resultId: resultId as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
        descriptorHash: 'descriptor', recordType: 'plugin/items@1', bytes: 10, records: 2, errors: 0,
        recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current', freshPublication: true,
      },
    },
  };
}

/** Answers every pull at once: each panel's rows, as its drawing wants them. */
class Daemon extends MemoryPanelPort {
  rows = range(1, 40);
  drawings: Record<string, Drawing> = {};
  hash = HASH;

  override fetchResult(_host: HostId, spacePath: string, panel: string, resultId: DecimalU64): Promise<PanelResultContent> {
    const drawing = this.drawings[panel]!;
    const records = drawing === 'diff' ? files(6, 100) : this.rows.map((n) => ({ id: n, title: title(n) }));
    return Promise.resolve({
      space: spacePath, panel, resultId, descriptorHash: 'descriptor', kindHash: this.hash,
      descriptor: parseDescriptor({ record_type: 'plugin/items@1' })!,
      result: parseResult(drawing === 'unpaged' ? { records } : { records, page: { next_cursor: null, truncated: false } })!,
      appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
    });
  }

  override fetchKind(): Promise<JsonObject> {
    const drawing = Object.values(this.drawings).find((one) => one !== 'native') as keyof typeof KINDS;
    return Promise.resolve(KINDS[drawing]);
  }

  content(panel: string): PanelContent {
    const descriptor = parseDescriptor({
      record_type: 'combine/row@1',
      columns: [{ id: 'name', label: 'Name', type: 'text' }, { id: 'status', label: 'Status', type: 'text' }],
    });
    const result = parseResult({
      records: this.rows.map((n) => ({ key: `k${n}`, cells: { name: title(n), status: n % 2 === 0 ? 'Done' : 'Open' } })),
    });
    return {
      space: PATH, id: panel, revision: '1' as DecimalU64, renderer: 'records', source: '', state: 'validated',
      error: null, descriptor, result,
    };
  }
}

const tile = (id: string, panels: string[], active = panels[0]!): LayoutNode => ({ type: 'tile', id, panels, active });
const split = (a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: 'split', dir: 'h', ratio: 0.5, a, b });

function clientState(viewState?: ClientSpaceState['viewState'], selection?: Record<string, string>): ClientState {
  return {
    ...defaultClientState(),
    lastSpace: { spaceId: PATH, selectedAtMs: '5' as DecimalU64 },
    spaces: {
      [PATH]: {
        ...emptySpaceState(PATH),
        ...(viewState === undefined ? {} : { viewState }),
        ...(selection === undefined ? {} : { selectionState: selection }),
      },
    },
  };
}

interface Options {
  drawing: Drawing;
  port?: ClientStatePort;
  root?: LayoutNode;
  /** Panels besides `rec`, drawn like it. */
  others?: string[];
  rows?: number[];
  /** False to stop at the layout, before any panel list. */
  listed?: boolean;
}

const tick = (ms = 0) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
/** Lets replies, draws and the effects they cause run, without reaching the save delay. */
const flush = async () => {
  for (let i = 0; i < 4; i += 1) await tick();
};
const save = () => tick(SAVE_MS);

async function mount({ drawing, port, root = tile('t1', ['rec']), others = [], rows: numbers, listed: withList = true }: Options) {
  const clients = port ?? new MemoryClientStatePort(new Map([[HOST_A, clientState()]]));
  const daemon = new Daemon();
  if (numbers !== undefined) daemon.rows = numbers;
  daemon.autoAnswer((panel) => daemon.content(panel));
  for (const id of ['rec', ...others]) daemon.drawings[id] = drawing;
  const layouts = new MemoryLayoutPort();
  layouts.onWatch = (_host, _space, request) => { daemon.watchRequest = request; };
  const hosts = new MemoryHostsPort(snapshot([
    host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, PATH), space(HOST_A, BETA)]),
  ]));
  const rendered = render(
    <App terminalPort={new MemoryTerminalPort()} port={hosts} clientStatePort={clients} layoutPort={layouts}
      panelPort={daemon} newTileId={() => 't-new'} />,
  );
  await flush();
  let revision = 0;
  let layout = root;
  let listed = ['rec', ...others];
  let resultId = '10';

  const app = {
    daemon, layouts, hosts, clients,
    unmount: rendered.unmount,
    listed: () => listed,
    /** A newer result in place, with these rows. */
    async refresh(next: number[]) {
      resultId = String(Number(resultId) + 1);
      daemon.rows = next;
      await app.list();
    },
    async layout(next: LayoutNode = layout) {
      layout = next;
      revision += 1;
      act(() => layouts.push(HOST_A, {
        space: PATH, layoutRevision: String(revision) as DecimalU64, tabs: oneTab(next), readOnly: false, error: null,
        dropped: null,
      }));
      await flush();
    },
    async list(changes: Partial<PanelList> = {}, panels = listed) {
      listed = panels;
      act(() => daemon.emit({
        kind: 'list', nativeSession: daemon.nativeSession, hostId: HOST_A, request: daemon.watchRequest,
        list: {
          space: PATH, panels: panels.map((id) => summary(id, daemon.drawings[id] ?? drawing, resultId, daemon.hash)),
          closedPanels: [], skipped: [], error: null, ...changes,
        },
      }));
      await flush();
    },
    /** Shows the layout and its panels, as a new watch of the space answers. */
    async show() {
      await app.layout();
      await app.list();
    },
    async disconnect() {
      act(() => daemon.emit({
        kind: 'disconnected', nativeSession: daemon.nativeSession, hostId: HOST_A,
      }));
      await flush();
    },
    /** The host's daemon restarts: the connection goes and comes back with new results. */
    async restartDaemon() {
      await app.disconnect();
      act(() => hosts.setConnection('mac', { kind: 'reconnecting', attempt: 1 }));
      await flush();
      act(() => hosts.setConnection('mac', { kind: 'connected' }));
      await flush();
      resultId = '20';
      await app.show();
    },
  };
  if (!withList) await app.layout();
  else if (!(clients instanceof DeferredClientStatePort)) await app.show();
  return app;
}

type Running = Awaited<ReturnType<typeof mount>>;

const panel = (id = 'rec') => document.querySelector(`section[data-panel-id="${id}"]`) as HTMLElement;
const scroller = (id = 'rec') =>
  panel(id).querySelector<HTMLElement>('.records-scroller, [data-testid="view-list"]')!;
const rows = (id = 'rec') => [...panel(id).querySelectorAll<HTMLElement>(
  '.records-body > [data-position], [data-testid="view-list-row"]',
)];
const textOf = (row: HTMLElement) => (row.querySelector('[role="gridcell"]') ?? row).textContent!;
/** How far below the top of the rows' viewport the row with this text starts; undefined when not drawn. */
const offsetOf = (n: number, id = 'rec') => {
  const row = rows(id).find((candidate) => textOf(candidate) === title(n));
  return row === undefined ? undefined : parseFloat(row.style.top) - scroller(id).scrollTop;
};
const scroll = async (top: number, id = 'rec') => {
  scroller(id).scrollTop = top;
  fireEvent.scroll(scroller(id));
  await flush();
};
const search = () => within(panel()).getByRole<HTMLInputElement>('searchbox', { name: 'Filter rows' });
const header = (name: RegExp) => within(panel()).getByRole('columnheader', { name });

/** Where the panel is read: the first row from the top that is drawn in view, and its offset. */
function reading(id = 'rec') {
  const top = rows(id).map((row) => ({ text: textOf(row), offset: parseFloat(row.style.top) - scroller(id).scrollTop }))
    .filter(({ offset }) => offset > -ROW)
    .sort((a, b) => a.offset - b.offset)[0];
  return { ...top, top: scroller(id).scrollTop };
}

/** Sorts and filters a table, scrolls it and returns how it then reads. */
async function leave(drawing: Drawing) {
  if (drawing === 'view' || drawing === 'native') {
    const column = drawing === 'view' ? /^Title\b/ : /^Name\b/;
    fireEvent.click(header(column));
    fireEvent.click(header(column));
    fireEvent.input(search(), { target: { value: 'Item 0' } });
    if (drawing === 'native') fireEvent.keyDown(panel().querySelector('.records-resize')!, { key: 'ArrowRight' });
    await flush();
  }
  await scroll(20 * ROW + 10);
  return snapshotOf(drawing);
}

function snapshotOf(drawing: Drawing) {
  const table = drawing === 'view' || drawing === 'native';
  return {
    ...reading(),
    ...(table ? {
      query: search().value,
      sort: header(drawing === 'view' ? /^Title\b/ : /^Name\b/).getAttribute('aria-sort'),
      columns: panel().querySelector<HTMLElement>('.records-table')!.style.getPropertyValue('--records-template'),
    } : {}),
  };
}

const stored = (app: Running): ClientSpaceState =>
  (app.clients as MemoryClientStatePort).stored(HOST_A).spaces[PATH]!;
const storedView = (app: Running, id = 'rec') =>
  stored(app).viewState?.[id]?.view as { kind: string | null; sites: Record<string, { place?: { key?: string } }> };

/** The app quits, losing what it held in memory, and starts again on the same client state file. */
async function restartApp(app: Running, options: Options) {
  await save();
  app.unmount();
  keepPanelViews(HOST_A, PATH, new Set());
  const file = JSON.parse(JSON.stringify(stored(app))) as ClientSpaceState;
  const clients = new MemoryClientStatePort(new Map([[HOST_A, clientState(file.viewState, file.selectionState)]]));
  return mount({ ...options, port: clients });
}

const WAYS: Record<string, (app: Running, options: Options) => Promise<Running>> = {
  'tab switch': async (app) => {
    fireEvent.click(screen.getByRole('tab', { name: 'other' }));
    await flush();
    expect(panel()).toBeNull();
    fireEvent.click(screen.getByRole('tab', { name: 'rec' }));
    await flush();
    return app;
  },
  'space switch': async (app) => {
    fireEvent.click(screen.getByRole('button', { name: 'beta' }));
    await flush();
    expect(panel()).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
    await flush();
    await app.show();
    return app;
  },
  'tab move': async (app) => {
    const before = panel();
    await app.layout(split(tile('t1', ['other']), tile('t2', ['spare', 'rec'], 'rec')));
    expect(panel()).not.toBe(before);
    return app;
  },
  split: async (app) => {
    await app.layout(split(tile('t1', ['other']), tile('t-new', ['rec'])));
    return app;
  },
  'app restart': (app, options) => restartApp(app, options),
  reconnect: async (app) => {
    await app.disconnect();
    await app.list({ error: PANELS_LOADING }, []);
    await app.list({}, ['rec', 'other', 'spare']);
    return app;
  },
  'daemon restart': async (app) => {
    await app.restartDaemon();
    return app;
  },
};

const comesBack = async (drawing: Drawing, way: string) => {
  const root = way === 'tab move' ? split(tile('t1', ['rec', 'other']), tile('t2', ['spare']))
    : tile('t1', ['rec', 'other']);
  const options: Options = { drawing, root, others: ['other', 'spare'] };
  const app = await mount(options);
  const before = await leave(drawing);
  const after = await WAYS[way]!(app, options);
  expect(snapshotOf(drawing)).toEqual(before);
  after.unmount();
};

beforeEach(() => {
  vi.useFakeTimers();
  geometry();
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  for (const id of ['rec', 'other', 'spare', 'scratch']) forgetPanelView(HOST_A, PATH, id);
});

describe('a panel comes back as it was left', () => {
  it.each(Object.keys(WAYS))('view_table_comes_back_after_%s', (way) => comesBack('view', way));
  it.each(Object.keys(WAYS))('native_table_comes_back_after_%s', (way) => comesBack('native', way));
  it.each(Object.keys(WAYS).flatMap((way) => [[way, 'paged'], [way, 'unpaged']] as const))(
    'list_comes_back_after_%s (%s)', (way, drawing) => comesBack(drawing, way),
  );

  it('a_tab_move_inside_the_save_delay_keeps_the_newest_state', async () => {
    const app = await mount({
      drawing: 'view', root: split(tile('t1', ['rec', 'other']), tile('t2', ['spare'])), others: ['other', 'spare'],
    });
    await scroll(5 * ROW + 10);
    await save();
    await scroll(20 * ROW + 10);
    await tick(SAVE_MS - 100);
    await app.layout(split(tile('t1', ['other']), tile('t2', ['spare', 'rec'], 'rec')));
    expect(offsetOf(21)).toBe(-10);
    await save();
    expect(storedView(app).sites['']!.place!.key).toBe('21');
    app.unmount();
  });

  it.each(['view', 'native', 'paged', 'unpaged'] as const)(
    'a_%s_read_at_the_very_top_shows_the_newest_rows_after_a_restart',
    async (drawing) => {
      const options: Options = { drawing };
      const app = await mount(options);
      await scroll(3 * ROW);
      await scroll(0);
      const next = await restartApp(app, { ...options, rows: range(101, 103).concat(range(1, 40)) });
      expect(reading()).toMatchObject({ text: title(101), offset: 0, top: 0 });
      next.unmount();
    },
  );
});

const goToTab = async (label: string) => {
  fireEvent.keyDown(window, { key: 'k', metaKey: true });
  const option = screen.getAllByRole('option')
    .find((candidate) => candidate.querySelector('.label')?.textContent === `Go to tab: ${label}`)!;
  fireEvent.click(option);
  await flush();
};

describe('a panel in a hidden layout tab', () => {
  it.each(['view', 'native', 'paged', 'unpaged'] as const)(
    'a_%s_panel_comes_back_with_its_scroll_after_its_layout_tab_was_hidden', async (drawing) => {
      const app = await mount({ drawing, root: tile('t1', ['rec']), others: ['other'] });
      act(() => app.layouts.push(HOST_A, {
        space: PATH, layoutRevision: '2' as DecimalU64, readOnly: false, error: null, dropped: null,
        tabs: [...oneTab(tile('t1', ['rec'])), { id: 'lt-1', name: null, root: tile('t2', ['other']) }],
      }));
      await flush();
      const before = await leave(drawing);
      await goToTab('Tab 2');
      expect(panel()).toBeNull();
      // A list that arrives meanwhile prunes what the app keeps against every layout tab.
      await app.list();
      await save();
      await goToTab('Tab 1');
      expect(snapshotOf(drawing)).toEqual(before);
      app.unmount();
    },
  );

  /** `rec` in the first tab and `other` in the second, both selecting into the same key. */
  const twoTabs = (app: Running) => act(() => app.layouts.push(HOST_A, {
    space: PATH, layoutRevision: '2' as DecimalU64, readOnly: false, error: null, dropped: null,
    tabs: [...oneTab(tile('t1', ['rec'])), { id: 'lt-1', name: null, root: tile('t2', ['other']) }],
  }));
  const selected = (n: number, id = 'rec') => {
    const at = row(n, id);
    return at.getAttribute('aria-current') === 'true' || at.getAttribute('aria-selected') === 'true';
  };

  it.each(['view', 'paged'] as const)('a_%s_panel_comes_back_with_its_selected_row', async (drawing) => {
    const app = await mount({ drawing, root: tile('t1', ['rec']), others: ['other'] });
    twoTabs(app);
    await flush();
    fireEvent.click(row(2));
    await flush();
    await applied(app);
    expect(selected(2)).toBe(true);
    await goToTab('Tab 2');
    expect(panel()).toBeNull();
    await app.list();
    await goToTab('Tab 1');
    expect(selected(2)).toBe(true);
    expect(app.daemon.selections).toHaveLength(1);
    // A selection made in the other tab is the one marked on the way back.
    await goToTab('Tab 2');
    fireEvent.click(row(3, 'other'));
    await flush();
    await applied(app);
    await goToTab('Tab 1');
    expect([selected(2), selected(3)]).toEqual([false, true]);
    app.unmount();
  });

  it('a_diff_panel_comes_back_at_the_file_chosen_in_its_tree', async () => {
    vi.restoreAllMocks();
    const layout = layOut({ width: 1_200 });
    const app = await mount({ drawing: 'diff', root: tile('t1', ['rec']), others: ['other'] });
    twoTabs(app);
    await flush();
    act(() => settle(layout));
    const read = () => ({
      current: within(panel()).getAllByRole('treeitem').filter((at) => at.hasAttribute('aria-current'))
        .map((at) => at.getAttribute('aria-label')),
      wrap: within(panel()).getByRole('button', { name: 'Wrap long lines' }).getAttribute('aria-pressed'),
      // Where the chosen file's row is in the list: the scroll offset itself depends on what is measured.
      top: below(rows().find((at) => at.getAttribute('aria-label')!.startsWith('src/file-3.ts'))!),
    });
    fireEvent.click(within(panel()).getByRole('button', { name: 'Wrap long lines' }));
    await flush();
    fireEvent.click(within(panel()).getByRole('treeitem', { name: /^file-3\.ts/ }));
    await flush();
    act(() => settle(layout));
    const before = read();
    expect(before.wrap).toBe('true');
    expect(before.current).toEqual([expect.stringMatching(/^file-3\.ts/)]);
    expect(before.top).toBe(0);
    expect(scroller().scrollTop).toBeGreaterThan(0);
    await goToTab('Tab 2');
    expect(panel()).toBeNull();
    await app.list();
    await save();
    await goToTab('Tab 1');
    for (let i = 0; i < 3; i += 1) { await tick(50); act(() => settle(layout)); }
    expect(read()).toEqual(before);
    app.unmount();
  });
});

const row = (n: number, id = 'rec') => rows(id).find((candidate) => textOf(candidate) === title(n))!;
const inView = (n: number, id = 'rec') => {
  const offset = offsetOf(n, id);
  return offset !== undefined && offset > -ROW && offset < 3 * ROW;
};
/** The host accepts the latest selection it was sent. */
const applied = async (app: Running) => {
  const mutation = app.daemon.selections.at(-1) as SelectionMutation;
  act(() => app.daemon.emit({ ...mutation, kind: 'selection_reply', outcome: 'applied', valueJson: mutation.valueJson }));
  await flush();
  return mutation;
};
const spaceWrites = (app: Running) =>
  (app.clients as MemoryClientStatePort).writes.filter((write) => write.kind === 'space');
const atRow = (n: number, hash: string | null = HASH, path = '') => ({
  version: 1, kind: hash, sites: { [path]: { place: { key: String(n), index: n - 1, offset: -10 } } },
});
const starting = (viewState: ClientSpaceState['viewState']) =>
  new MemoryClientStatePort(new Map([[HOST_A, clientState(viewState)]]));

describe('a panel that comes back, and the selection', () => {
  it.each(['view', 'paged'] as const)('the_app_resends_without_moving_the_panel (%s)', async (drawing) => {
    const app = await mount({ drawing });
    // Selected near the top, then read far from it.
    fireEvent.click(row(2));
    await flush();
    await applied(app);
    await scroll(20 * ROW + 10);
    const next = await restartApp(app, { drawing });
    expect(offsetOf(21)).toBe(-10);
    expect((await applied(next)).reason).toBe('restore');
    expect(offsetOf(21)).toBe(-10);
    expect(next.daemon.selections).toHaveLength(1);
    next.unmount();
  });

  it.each(['view', 'paged'] as const)('a_selection_made_elsewhere_after_a_restart_reveals (%s)', async (drawing) => {
    const options: Options = { drawing, root: split(tile('t1', ['rec']), tile('t2', ['other'])), others: ['other'] };
    const app = await mount(options);
    fireEvent.click(row(2));
    await flush();
    await applied(app);
    await scroll(20 * ROW + 10);
    const next = await restartApp(app, options);
    await applied(next);
    expect(offsetOf(21)).toBe(-10);
    fireEvent.click(row(3, 'other'));
    await flush();
    await applied(next);
    expect(inView(3)).toBe(true);
    next.unmount();
  });
});

describe('what a panel stores', () => {
  it('another_kind_after_a_restart_is_not_applied_and_the_next_save_replaces_it', async () => {
    const app = await mount({ drawing: 'view', port: starting({ rec: { view: atRow(21, OLD_HASH) } }) });
    expect(scroller().scrollTop).toBe(0);
    await save();
    expect(storedView(app)).toMatchObject({ kind: OLD_HASH });
    await scroll(5 * ROW + 10);
    await save();
    expect(storedView(app)).toEqual({
      version: 1, kind: HASH, sites: { '': { place: { key: '6', index: 5, offset: -10, left: 0 } } },
    });
    app.unmount();
  });

  it.each([
    { touched: 'nothing', expected: { text: title(40), offset: -10 } },
    { touched: 'a scroll', expected: { text: title(35), offset: -10 } },
    // A filter is the user's own layout and place: nothing stored replaces them.
    { touched: 'a filter', expected: { text: title(1), offset: 0 } },
  ])('late_client_state_applies_until_touched ($touched)', async ({ touched, expected }) => {
    const clients = new DeferredClientStatePort();
    const app = await mount({ drawing: 'view', port: clients });
    fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
    await flush();
    await app.show();
    if (touched === 'a scroll') await scroll(5 * ROW + 10);
    if (touched === 'a filter') {
      fireEvent.input(search(), { target: { value: 'Item' } });
      await flush();
    }
    const view = atRow(21);
    (view.sites[''] as { sort?: unknown }).sort = { id: 'view-column-0', descending: true };
    await act(async () => clients.resolve(HOST_A, { ...clientState({ rec: { view } }), lastSpace: null }));
    await flush();
    // The stored sort applies until the user changes the layout: a scroll cancels only the position.
    expect(header(/^Title\b/).getAttribute('aria-sort')).toBe(touched === 'a filter' ? 'none' : 'descending');
    if (touched === 'nothing') {
      expect(offsetOf(21)).toBe(-10);
      expect(reading()).toMatchObject({ text: title(21) });
    } else expect(reading()).toMatchObject(expected);
    app.unmount();
  });

  it('late_client_state_applies_until_touched (a native table)', async () => {
    const clients = new DeferredClientStatePort();
    const app = await mount({ drawing: 'native', port: clients });
    fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
    await flush();
    await app.show();
    const view = {
      version: 1, kind: null,
      sites: { records: { query: 'Item 0', place: { key: 'k21', index: 20, offset: -10 } } },
    };
    await act(async () => clients.resolve(HOST_A, { ...clientState({ rec: { view } }), lastSpace: null }));
    await flush();
    expect(search().value).toBe('Item 0');
    expect(offsetOf(21)).toBe(-10);
    app.unmount();
  });

  it('late_client_state_applies_until_touched (a change is stored once it has loaded)', async () => {
    const clients = new DeferredClientStatePort();
    const app = await mount({ drawing: 'paged', port: clients });
    fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
    await flush();
    await app.show();
    await scroll(5 * ROW + 10);
    await save();
    expect(clients.writes.filter((write) => write.kind === 'space')).toHaveLength(0);
    await act(async () => clients.resolve(HOST_A, { ...clientState({ rec: { view: atRow(21) } }), lastSpace: null }));
    await flush();
    expect(offsetOf(6)).toBe(-10);
    await save();
    const write = clients.writes.filter((one) => one.kind === 'space').at(-1) as { state: ClientSpaceState };
    expect(write.state.viewState!.rec!.view).toMatchObject({ sites: { '': { place: { key: '6' } } } });
    app.unmount();
  });

  it('an_invalid_file_is_never_written', async () => {
    const clients = new MemoryClientStatePort(new Map([[HOST_A, { ...clientState(), error: 'unknown field' }]]));
    const app = await mount({ drawing: 'view', port: clients });
    if (panel() === null) {
      fireEvent.click(screen.getByRole('button', { name: 'alpha' }));
      await flush();
      await app.show();
    }
    await scroll(5 * ROW + 10);
    fireEvent.click(header(/^Title\b/));
    await save();
    expect(clients.writes.filter((write) => write.kind === 'space')).toHaveLength(0);
    app.unmount();
  });

  const gone = { view: atRow(21) };

  it.each(['removed', 'closed then reopened', 'ID reused'])('pruning_covers_the_view_entry (%s)', async (how) => {
    const root = tile('t1', ['rec', 'other']);
    const app = await mount({ drawing: 'view', root, others: ['other'] });
    await scroll(20 * ROW + 10);
    await save();
    const closed = how === 'closed then reopened';
    await app.layout(tile('t1', ['other']));
    await app.list(closed ? { closedPanels: [{ id: 'rec', title: null, renderer: 'records' }] } : {}, ['other']);
    if (how === 'removed') {
      // It leaves the file, and a later write doesn't bring it back.
      expect(stored(app).viewState?.rec).toBeUndefined();
      app.unmount();
      return;
    }
    await app.layout(root);
    await app.list({}, ['rec', 'other']);
    fireEvent.click(screen.getByRole('tab', { name: 'rec' }));
    await flush();
    if (closed) {
      expect(offsetOf(21)).toBe(-10);
      expect(storedView(app).sites['']!.place!.key).toBe('21');
    } else {
      // A new panel under a removed panel's ID starts as a new one, also after a restart.
      expect(scroller().scrollTop).toBe(0);
      const next = await restartApp(app, { drawing: 'view', root, others: ['other'] });
      expect(scroller().scrollTop).toBe(0);
      next.unmount();
      return;
    }
    app.unmount();
  });

  it.each([
    ['a loading list', { error: PANELS_LOADING }],
    ['a list with an error', { error: 'cannot list the scratch panels: denied' }],
  ] as const)('an_unreliable_list_prunes_nothing (%s)', async (_name, extra) => {
    const clients = starting({ gone, rec: gone });
    vi.mocked(keepMarkdownPlaces).mockClear();
    const app = await mount({ drawing: 'view', port: clients, listed: false });
    await app.list(extra, extra.error === PANELS_LOADING ? [] : ['rec']);
    if (panel()?.querySelector('.records-scroller') != null) await scroll(5 * ROW + 10);
    await save();
    expect(stored(app).viewState?.gone).toEqual(gone);
    expect(keepMarkdownPlaces).not.toHaveBeenCalled();
    // A complete list is authoritative: the removed panel's entry goes, and where its Markdown was left.
    await app.list({}, ['rec']);
    expect(stored(app).viewState?.gone).toBeUndefined();
    const [host, path, keep] = vi.mocked(keepMarkdownPlaces).mock.lastCall!;
    expect([host, path, keep.has('rec'), keep.has('gone')]).toEqual([HOST_A, PATH, true, false]);
    app.unmount();
  });

  it('a_full_host_stores_no_view_entry', async () => {
    const full = clientState();
    full.spaces['/full'] = { ...emptySpaceState('/full'), viewState: { big: { table: 'x'.repeat(786_432 - 2_000) } } };
    const clients = new MemoryClientStatePort(new Map([[HOST_A, full]]));
    const app = await mount({ drawing: 'native', port: clients });
    await scroll(5 * ROW + 10);
    await save();
    expect(storedView(app)).toBeDefined();
    app.unmount();
    keepPanelViews(HOST_A, PATH, new Set());

    full.spaces['/full']!.viewState = { big: { table: 'x'.repeat(786_432) } };
    const over = new MemoryClientStatePort(new Map([[HOST_A, full]]));
    const next = await mount({ drawing: 'native', port: over });
    await scroll(5 * ROW + 10);
    fireEvent.keyDown(panel().querySelector('.records-resize')!, { key: 'ArrowRight' });
    await save();
    // The table key isn't limited by it.
    expect(stored(next).viewState?.rec).toEqual({ table: expect.anything() });
    next.unmount();
  });
});

describe('a panel at the very top through a refresh in place', () => {
  const rowsFrom = (...added: number[]) => [...added, ...range(1, 40)];

  /** At the very top when a refresh adds rows above: the old first row stays put. */
  async function refreshedAtTop(drawing: Drawing) {
    const app = await mount({ drawing });
    await scroll(3 * ROW);
    await scroll(0);
    await save();
    await app.refresh(rowsFrom(101, 102));
    await app.refresh(rowsFrom(103, 101, 102));
    expect(offsetOf(1)).toBe(0);
    await save();
    return app;
  }

  it.each(['view', 'paged'] as const)('a_%s_shows_the_newest_rows_after_a_new_session', async (drawing) => {
    const app = await refreshedAtTop(drawing);
    app.daemon.rows = rowsFrom(104, 103, 101, 102);
    await app.restartDaemon();
    expect(reading()).toMatchObject({ text: title(104), offset: 0, top: 0 });
    app.unmount();
  });

  it.each(['view', 'paged'] as const)('a_%s_shows_the_newest_rows_after_a_restart', async (drawing) => {
    const app = await refreshedAtTop(drawing);
    const next = await restartApp(app, { drawing, rows: rowsFrom(104, 103, 101, 102) });
    expect(reading()).toMatchObject({ text: title(104), offset: 0, top: 0 });
    next.unmount();
  });

  it.each(['view', 'paged'] as const)('a_%s_scrolled_after_the_refresh_keeps_that_row', async (drawing) => {
    const app = await refreshedAtTop(drawing);
    await scroll(10 * ROW + 10);
    const next = await restartApp(app, { drawing, rows: rowsFrom(104, 103, 101, 102) });
    expect(offsetOf(8)).toBe(-10);
    next.unmount();
  });

  it.each(['view', 'paged'] as const)('a_%s_refresh_is_written_once', async (drawing) => {
    const app = await mount({ drawing });
    await scroll(3 * ROW);
    await scroll(0);
    await save();
    const before = spaceWrites(app).length;
    await app.refresh(rowsFrom(101, 102));
    await save();
    await save();
    expect(spaceWrites(app).length - before).toBe(1);
    app.unmount();
  });
});

describe('a panel read in the records modal', () => {
  it('comes_back_after_an_app_restart', async () => {
    const options: Options = { drawing: 'native', root: tile('t1', ['rec']), others: ['scratch'] };
    const app = await mount(options);
    expect(screen.getByRole('dialog').contains(panel('scratch'))).toBe(true);
    await scroll(20 * ROW + 10, 'scratch');
    const next = await restartApp(app, options);
    expect(screen.getByRole('dialog').contains(panel('scratch'))).toBe(true);
    expect(offsetOf(21, 'scratch')).toBe(-10);
    next.unmount();
  });
});

const body = () => within(document.body);
const headers = () => within(panel()).getAllByRole('columnheader').map((one) => one.textContent);

/** Filters, renames, moves, widens and sorts columns, types in the box and scrolls both ways. */
async function arrange(drawing: 'columns' | 'native') {
  const [filtered, sorted] = drawing === 'columns' ? ['Number', 'Title'] : ['Status', 'Name'];
  fireEvent.click(within(panel()).getByRole('button', { name: `Filter ${filtered}` }));
  const values = drawing === 'columns' ? range(1, 12).map(String) : ['Done'];
  for (const value of values) {
    const option = within(body().getByRole('dialog')).getAllByRole('option')
      .find((one) => one.querySelector('.records-value-text')!.textContent === value)!;
    fireEvent.click(option);
    await flush();
  }
  fireEvent.keyDown(body().getByRole('dialog'), { key: 'Escape' });
  await flush();

  fireEvent.click(within(panel()).getByRole('button', { name: 'Columns' }));
  const chooser = () => within(body().getByRole('dialog', { name: 'Columns' }));
  if (drawing === 'columns') {
    fireEvent.click(chooser().getByRole('checkbox', { name: /Again/ }));
    await flush();
  }
  fireEvent.click(chooser().getByRole('button', { name: `Move ${filtered} up` }));
  await flush();
  fireEvent.click(chooser().getByRole('button', { name: `Rename ${filtered}` }));
  const field = chooser().getByRole('textbox', { name: `Rename ${filtered}` });
  fireEvent.input(field, { target: { value: 'Stage' } });
  fireEvent.keyDown(field, { key: 'Enter' });
  await flush();
  fireEvent.click(within(panel()).getByRole('button', { name: 'Columns' }));
  await flush();

  fireEvent.keyDown(within(panel()).getByRole('separator', { name: 'Resize Stage' }), { key: 'ArrowRight' });
  fireEvent.click(header(new RegExp(`^${sorted}\\b`)));
  fireEvent.click(header(new RegExp(`^${sorted}\\b`)));
  fireEvent.input(search(), { target: { value: 'Item 0' } });
  await flush();
  scroller().scrollLeft = 120;
  await scroll(8 * ROW + 10);
}

const arranged = () => ({
  ...reading(),
  left: scroller().scrollLeft,
  headers: headers(),
  query: search().value,
  sorts: within(panel()).getAllByRole('columnheader').map((one) => one.getAttribute('aria-sort')),
  widths: panel().querySelector<HTMLElement>('.records-table')!.style.getPropertyValue('--records-template'),
  shown: within(panel()).getByRole('grid').getAttribute('aria-rowcount'),
  filtered: within(panel()).getByRole('button', { name: /^Filter Stage/ }).getAttribute('aria-label'),
});

describe('a table arranged by the user, through one way of leaving after another', () => {
  it.each(['columns', 'native'] as const)('a_%s_table_is_as_left_after_every_way_in_turn', async (drawing) => {
    vi.spyOn(Element.prototype, 'scrollWidth', 'get').mockReturnValue(1_000);
    const options: Options = {
      drawing, root: split(tile('t1', ['rec', 'other']), tile('t2', ['spare'])), others: ['other', 'spare'],
    };
    let app = await mount(options);
    await arrange(drawing);
    await save();
    const before = arranged();
    const entry = stored(app).viewState!.rec;
    expect(before).toMatchObject({ left: 120, query: 'Item 0', filtered: 'Filter Stage (filtered)' });
    expect(before.headers).toHaveLength(2);
    expect(before.top).toBeGreaterThan(0);
    const same = async (after: string) => {
      expect(arranged(), after).toEqual(before);
      await save();
      expect(stored(app).viewState!.rec, after).toEqual(entry);
    };

    for (const way of ['tab switch', 'space switch']) {
      app = await WAYS[way]!(app, options);
      await same(way);
    }

    // Nothing is written over the entry while the host is away, however long that lasts.
    await app.disconnect();
    await save();
    await save();
    expect(stored(app).viewState!.rec).toEqual(entry);
    await app.list({ error: PANELS_LOADING }, []);
    await app.list({}, ['rec', 'other', 'spare']);
    await same('reconnect');

    for (const way of ['daemon restart', 'app restart', 'tab move']) {
      app = await WAYS[way]!(app, options);
      await same(way);
    }
    app = await restartApp(app, { ...options, root: split(tile('t1', ['other']), tile('t2', ['spare', 'rec'], 'rec')) });
    await same('a second app restart');
    app.unmount();
  });

  it('a_panel_read_in_the_records_modal_is_the_same_once_it_has_a_tile', async () => {
    const options: Options = { drawing: 'native', others: ['scratch'] };
    const app = await mount(options);
    const inModal = () => within(panel('scratch')).getByRole<HTMLInputElement>('searchbox', { name: 'Filter rows' });
    fireEvent.input(inModal(), { target: { value: 'Item 0' } });
    await flush();
    await scroll(20 * ROW + 10, 'scratch');
    await app.layout(tile('t1', ['rec', 'scratch'], 'scratch'));
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(inModal().value).toBe('Item 0');
    expect(offsetOf(21, 'scratch')).toBe(-10);
    const next = await restartApp(app, { ...options, root: tile('t1', ['rec', 'scratch'], 'scratch') });
    expect(inModal().value).toBe('Item 0');
    expect(offsetOf(21, 'scratch')).toBe(-10);
    next.unmount();
  });

  it('a_file_from_before_this_feature_loads_unchanged', async () => {
    const viewState = { rec: { table: { version: 1, widths: { name: 200 } } } };
    const clients = starting(viewState);
    const app = await mount({ drawing: 'native', port: clients });
    expect(panel().querySelector<HTMLElement>('.records-table')!.style.getPropertyValue('--records-template'))
      .toContain('200px');
    expect(scroller().scrollTop).toBe(0);
    await save();
    await save();
    // Drawing the panel adds nothing to the file and changes nothing in it.
    for (const write of spaceWrites(app)) {
      expect((write as { state: ClientSpaceState }).state.viewState).toEqual(viewState);
    }
    expect(stored(app).viewState).toEqual(viewState);
    app.unmount();
  });
});

describe('a diff across tabs', () => {
  // The same after a panel tab or space switch is DataPanel.diffState's case 27.
  it.each([
    'hidden with its layout tab', 'moved to another layout tab', 'moved, with what the app holds in memory cleared',
  ])('keeps its viewed marks, folds and line: %s', async (how) => {
    vi.restoreAllMocks();
    const layout = layOut();
    const app = await mount({ drawing: 'diff', root: tile('t1', ['rec']), others: ['other', 'spare'] });
    const push = async (revision: string, first: string[], second: string[]) => {
      act(() => app.layouts.push(HOST_A, {
        space: PATH, layoutRevision: revision as DecimalU64, readOnly: false, error: null, dropped: null,
        tabs: [...oneTab({ type: 'tile', id: 't1', panels: first, active: first[0] ?? null }),
          { id: 'lt-1', name: null, root: { type: 'tile', id: 't2', panels: second, active: second[0] ?? null } }],
      }));
      await flush();
    };
    await push('2', ['rec'], ['other']);
    act(() => settle(layout));
    act(() => fileRow(0).focus());
    fireEvent.keyDown(fileRow(0), { key: 'v' });
    await flush();
    expect(isOpen(0)).toBe(false);
    fireEvent.click(foldButton(1));
    await flush();
    act(() => { read(layout, 2, 40); });
    await flush();
    await save();
    if (how === 'hidden with its layout tab') {
      await goToTab('Tab 2');
      expect(panel()).toBeNull();
      await save();
      await goToTab('Tab 1');
    } else {
      await push('3', [], ['other', 'rec']);
      expect(panel()).toBeNull();
      await save();
      if (how.includes('memory cleared')) {
        keepPanelViews(HOST_A, PATH, new Set());
      }
      await goToTab('Tab 2');
      fireEvent.click(screen.getByRole('tab', { name: 'rec' }));
      await flush();
    }
    act(() => settle(layout));
    await flush();
    act(() => settle(layout));
    for (let i = 0; i < 6; i += 1) { await tick(50); act(() => settle(layout)); }
    expect(lineAt(2, 40)).not.toBeNull();
    expect(below(lineAt(2, 40))).toBe(28);
    const view = storedView(app) as unknown as { sites: Record<string, { diff?: { viewed?: string[]; folds?: unknown[] } }> };
    const kept = Object.values(view.sites)[0]!.diff!;
    expect(kept.viewed).toHaveLength(1);
    expect(kept.folds).toEqual([['src/file-1.ts', 0]]);
    act(() => { document.querySelector<HTMLElement>('[data-testid="view-list"]')!.scrollTop = 0; });
    fireEvent.scroll(document.querySelector('[data-testid="view-list"]')!);
    act(() => settle(layout));
    expect([isOpen(0), isOpen(1), isOpen(2)]).toEqual([false, false, true]);
    app.unmount();
  });
});

describe('the focus in a diff whose layout tab goes', () => {
  // A refresh gives a diff its focus back (#464); a diff in a tab no longer shown must not get it.
  it.each([
    ['row', 'step', 'Tab 2'], ['line', 'step', 'Tab 2'], ['row', 'closed elsewhere', null], ['line', 'closed elsewhere', null],
  ] as const)('is not given back: a %s, %s', async (what, how, label) => {
    vi.restoreAllMocks();
    const layout = layOut();
    const app = await mount({ drawing: 'diff', root: tile('t1', ['rec']), others: ['other'] });
    const second = { id: 'lt-1', name: null, root: tile('t2', ['other']) };
    const push = async (revision: string, tabs: { id: string; name: null; root: LayoutNode }[]) => {
      act(() => app.layouts.push(HOST_A, {
        space: PATH, layoutRevision: revision as DecimalU64, readOnly: false, error: null, dropped: null, tabs,
      }));
      await flush();
    };
    const calm = async () => { for (let i = 0; i < 4; i += 1) { await tick(50); act(() => settle(layout)); } };
    await push('2', [{ id: 'main', name: null, root: tile('t1', ['rec']) }, second]);
    await calm();
    act(() => (what === 'row' ? fileRow(1) : lineAt(0, 3)!).focus());
    expect(panel().contains(document.activeElement)).toBe(true);
    if (how === 'step') {
      fireEvent.keyDown(document.activeElement!, { key: '}', code: 'BracketRight', metaKey: true, shiftKey: true });
      await flush();
    } else await push('3', [second]);
    const kept = () => {
      expect(panel()).toBeNull();
      expect(document.activeElement).toBe(label === null ? document.body : screen.getByRole('tab', { name: label }));
    };
    await calm();
    kept();
    await app.refresh(range(1, 40));
    await calm();
    kept();
    app.unmount();
  });
});
