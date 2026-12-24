import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { flushSync } from 'react-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { PanelRequestError, type PanelEntry, type PanelResultContent } from '../../src/model/panels';
import { NATIVE_SITE, type SiteAccess } from '../../src/model/panelView';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel, type DataPanelProps, type ViewSelectionChange } from '../../src/panels/DataPanel';
import { forgetPanelView, PanelSites } from '../../src/panels/panelViewMemory';
import {
  DESCRIPTOR_HASH, KIND_HASH, PANEL, SPACE, pageContent, pagedAnnouncement, pagedSummary,
} from '../fixtures/paging';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { geometry, HEIGHT, ROW } from '../support/viewGeometry';

const HOST = 'host-1' as HostId;
const OTHER_HASH = 'e5'.repeat(32);

const record = { type: 'object', properties: { id: { type: 'integer' }, title: { type: 'string' } } };
const TABLE_KIND: JsonObject = {
  record,
  paging: { mode: 'append', key: '/id' },
  selection: { sets: 'selected', value: '/id' },
  view: { node: 'table', columns: [{ label: 'Title', sort: '/title', filter: true, cell: { node: 'text', value: '/title' } }] },
};
/** The same table, with rows that select on a click. */
const SELECTING_KIND: JsonObject = {
  ...TABLE_KIND,
  view: { ...(TABLE_KIND.view as JsonObject), on: { click: [{ type: 'select', value: '/id' }] } },
};
/** A kind with an empty View, so its records draw in the native table. */
const PLAIN_KIND: JsonObject = { record: 'combine/row@1', view: {} };

const title = (n: number) => `Item ${String(n).padStart(3, '0')}`;
const range = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => from + i);
const items = (numbers: readonly number[]): JsonObject[] => numbers.map((n) => ({ id: n, title: title(n) }));

/** How a test's results are announced and pulled. */
interface Source {
  kind: JsonObject | null;
  hash: string | null;
  content(resultId: string, numbers: readonly number[], cursor?: string | null): PanelResultContent;
}

/** A paged kind View table. */
const view = (hash = KIND_HASH): Source => ({
  kind: TABLE_KIND,
  hash,
  content: (resultId, numbers, cursor = null) => ({ ...pageContent(resultId, items(numbers), cursor), kindHash: hash }),
});

/** A View table whose rows select on a click. */
const selecting = (): Source => ({ ...view(), kind: SELECTING_KIND });

/** A native records table: kindless, or with a kind that has no View. */
const native = (hash: string | null = null, columns = ['name', 'status']): Source => ({
  kind: hash === null ? null : PLAIN_KIND,
  hash,
  content(resultId, numbers) {
    const descriptor = parseDescriptor({
      record_type: 'combine/row@1', columns: columns.map((id) => ({ id, label: id, type: 'text' })),
    });
    const result = parseResult({
      records: numbers.map((n) => ({ key: `k${n}`, cells: { name: title(n), status: n % 2 === 0 ? 'Done' : 'Open' } })),
    });
    if (descriptor === null || result === null) throw new Error('bad result');
    return {
      space: SPACE, panel: PANEL, resultId: resultId as DecimalU64, descriptorHash: DESCRIPTOR_HASH, kindHash: hash,
      descriptor, result, appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
    };
  },
});

interface Shown {
  resultId?: string;
  later?: string[];
  session?: number;
  connected?: boolean;
  /** The held selection, and whether the app is the one that sent it again. */
  held?: number;
  resent?: boolean;
  cleared?: boolean;
  storedView?: unknown;
}

function mount(source: Source, first: Shown = {}) {
  const port = new MemoryPanelPort();
  let drawing = source;
  let saved: unknown;
  let shown: Shown = { resultId: '10', later: [], session: 1, connected: true, ...first };
  const requestSelection = vi.fn((_request: ViewSelectionChange) => 'accepted' as const);
  const props = (): DataPanelProps => {
    const { resultId = '10', later = [], session = 1, connected = true, held, resent, cleared, storedView } = shown;
    const summary = pagedSummary(resultId, later);
    const plugin = summary.plugin!;
    const entry: PanelEntry = {
      kind: 'listed',
      summary: {
        ...summary,
        plugin: {
          ...plugin,
          kind: drawing.hash === null ? null : { id: 'gh/issues', hash: drawing.hash },
          announcement: cleared === true ? null : {
            ...pagedAnnouncement(resultId, later),
            ...(drawing.kind?.paging === undefined ? { recordType: 'combine/row@1' } : {}),
          },
        },
      },
    };
    return {
      hostId: HOST, space: SPACE, panelId: PANEL, focused: false, session, connected, port, entry, storedView,
      onPanelView: (value) => { saved = value; },
      viewSelection: {
        scope: { hostId: HOST, space: SPACE, session },
        held: new Map(held === undefined ? [] : [['selected', held]]),
        resent: new Set(resent === true ? ['selected'] : []),
        requestSelection,
      },
    };
  };
  const rendered = render(<DataPanel {...props()} />);
  let results = 0;
  let kinds = 0;
  const rerender = () => rendered.rerender(<DataPanel {...props()} />);

  return {
    port,
    requestSelection,
    unmount: () => rendered.unmount(),
    /** What was last given to the space state. */
    saved: () => saved,
    section: () => rendered.container.querySelector('section.data-panel') as HTMLElement,
    show(next: Shown, as: Source = drawing) {
      drawing = as;
      shown = { ...shown, ...next };
      rerender();
    },
    /** Answers the next pull with these rows, and the kind it asks for. */
    async pull(numbers: readonly number[], cursor: string | null = null) {
      await waitFor(() => expect(port.resultSends.length).toBeGreaterThan(results));
      const send = port.resultSends[results]!;
      results += 1;
      await act(async () => send.resolve(drawing.content(send.resultId, numbers, cursor)));
      while (port.kindSends.length > kinds) {
        const kind = port.kindSends[kinds]!;
        kinds += 1;
        await act(async () => kind.resolve(drawing.kind!));
      }
    },
    async fail() {
      await waitFor(() => expect(port.resultSends.length).toBeGreaterThan(results));
      const send = port.resultSends[results]!;
      results += 1;
      await act(async () => send.reject(new PanelRequestError('result_gone', 'gone')));
    },
  };
}

type Panel = ReturnType<typeof mount>;

const grid = () => screen.findByRole('grid');
const scroller = () => document.querySelector<HTMLElement>('.records-scroller')!;
const rows = () => within(screen.getByRole('grid')).getAllByRole('row').slice(1);
const rowOf = (n: number) => rows().find((row) => row.firstElementChild?.textContent === title(n));
/** How far below the header this row starts; undefined when it isn't drawn. */
const offsetOf = (n: number) => {
  const row = rowOf(n);
  return row === undefined ? undefined : parseFloat(row.style.top) - scroller().scrollTop;
};
const inView = (n: number) => {
  const offset = offsetOf(n);
  return offset !== undefined && offset > -ROW && offset < HEIGHT - ROW;
};
const scroll = (top: number) => {
  scroller().scrollTop = top;
  fireEvent.scroll(scroller());
};
/** Scrolls so the row at `position` starts 10 px above the header's lower edge. */
const readFrom = (position: number) => scroll(position * ROW + 10);
const titleHeader = () => within(screen.getByRole('grid')).getByRole('columnheader', { name: /^Title\b/ });
const search = () => screen.getByRole<HTMLInputElement>('searchbox', { name: 'Filter rows' });

/** What the panel holds for this site, as a new mount of it would read it. */
const kept = (path = '', hash: string | null = KIND_HASH) =>
  new PanelSites(HOST, SPACE, PANEL, () => undefined).site(hash, path).read();
const keptKey = () => kept()?.place?.key;

let box: ReturnType<typeof geometry>;
beforeEach(() => {
  box = geometry();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  forgetPanelView(HOST, SPACE, PANEL);
});

const resize = (height: number) => {
  box.dimensions.height = height;
  box.notify();
};

/** A panel read at `position` of the loaded rows and then closed. */
async function left(position: number, pages: number[][] = [range(1, 20)], first: Shown = {}) {
  const panel = mount(view(), { ...first, later: pages.slice(1).map((_, i) => String(11 + i)) });
  for (const [i, page] of pages.entries()) await panel.pull(page, i === pages.length - 1 ? null : `c${i + 2}`);
  await grid();
  readFrom(position);
  panel.unmount();
}

/** Back on a panel read at row 30, which is on a listed page not pulled yet. */
async function waiting(first: Shown = {}) {
  await left(29, [range(1, 20), range(21, 60)]);
  const panel = mount(view(), { later: ['11'], ...first });
  await panel.pull(range(1, 20), 'c2');
  await grid();
  return panel;
}

const TABLES = [
  { table: 'view', source: view(), path: '', hash: KIND_HASH },
  { table: 'native', source: native(), path: NATIVE_SITE, hash: null },
];

describe('a table comes back as it was left', () => {
  it('view_table_returns_after_a_remount', async () => {
    const panel = mount(view());
    await panel.pull(range(1, 40));
    await grid();
    fireEvent.click(titleHeader());
    fireEvent.click(titleHeader());
    fireEvent.input(search(), { target: { value: 'Item 0' } });
    fireEvent.keyDown(screen.getByRole('separator', { name: 'Resize Title' }), { key: 'ArrowRight', shiftKey: true });
    readFrom(12);
    const template = () => (document.querySelector('.records-table') as HTMLElement).style.getPropertyValue('--records-template');
    const width = template();
    panel.unmount();

    const back = mount(view());
    await back.pull(range(1, 40));
    await grid();
    expect(titleHeader().getAttribute('aria-sort')).toBe('descending');
    expect(search().value).toBe('Item 0');
    expect(template()).toBe(width);
    expect(offsetOf(28)).toBe(-10);
  });

  it('view_table_returns_after_a_new_session', async () => {
    const panel = mount(view());
    await panel.pull(range(1, 40));
    await grid();
    readFrom(20);

    panel.show({ connected: false });
    panel.show({ connected: true, session: 2, resultId: '20' });
    await panel.pull(range(101, 105).concat(range(1, 40)));
    await grid();
    await waitFor(() => expect(offsetOf(21)).toBe(-10));
  });

  it('native_table_returns_after_a_remount', async () => {
    const panel = mount(native());
    await panel.pull(range(1, 40));
    await grid();
    const status = () => within(screen.getByRole('grid')).getByRole('columnheader', { name: /^status\b/ });
    fireEvent.click(status());
    fireEvent.input(search(), { target: { value: 'Item 0' } });
    readFrom(12);
    const top = rows().find((row) => parseFloat(row.style.top) - scroller().scrollTop === -10)!.firstElementChild!.textContent;
    panel.unmount();

    const back = mount(native());
    await back.pull(range(1, 40));
    await grid();
    expect(status().getAttribute('aria-sort')).toBe('ascending');
    expect(search().value).toBe('Item 0');
    expect(scroller().scrollTop).toBe(12 * ROW + 10);
    expect(rows().find((row) => parseFloat(row.style.top) - scroller().scrollTop === -10)!.firstElementChild!.textContent)
      .toBe(top);
  });

  it('native_table_returns_after_a_new_session', async () => {
    const panel = mount(native());
    await panel.pull(range(1, 40));
    await grid();
    readFrom(20);
    const table = scroller();

    panel.show({ connected: false });
    panel.show({ connected: true, session: 2, resultId: '20' });
    await panel.pull(range(101, 105).concat(range(1, 40)));
    await waitFor(() => expect(offsetOf(21)).toBe(-10));
    expect(scroller()).toBe(table);
  });

  it('a_place_reached_by_key_is_kept', async () => {
    const panel = mount(view());
    await panel.pull(range(1, 40));
    await grid();
    act(() => rows()[0]!.focus());
    fireEvent.keyDown(rows()[0]!, { key: 'End' });
    const top = scroller().scrollTop;
    expect(top).toBeGreaterThan(0);
    panel.unmount();

    const back = mount(view());
    await back.pull(range(1, 40));
    await grid();
    expect(scroller().scrollTop).toBe(top);
  });

  it('waits_and_lands_when_the_page_arrives', async () => {
    const panel = await waiting();
    expect(scroller().scrollTop).toBe(0);
    expect(keptKey()).toBe('30');

    await panel.pull(range(21, 60));
    expect(offsetOf(30)).toBe(-10);
  });

  it.each([
    { kind: 'sorted', after: range(1, 20) },
    { kind: 'filtered', after: range(1, 20) },
    { kind: 'restarted', after: range(101, 140) },
  ])('a_table_keeps_the_place_of_an_unloaded_row ($kind)', async ({ kind, after }) => {
    const panel = mount(view(), { later: ['11'] });
    await panel.pull(range(1, 20), 'c2');
    await panel.pull(range(21, 60));
    await grid();
    if (kind === 'sorted') {
      fireEvent.click(titleHeader());
      fireEvent.click(titleHeader());
    }
    if (kind === 'filtered') fireEvent.input(search(), { target: { value: '5' } });
    readFrom(kind === 'filtered' ? 8 : 29);
    const key = keptKey();
    expect(Number(key)).toBeGreaterThan(20);
    panel.unmount();

    const back = mount(view());
    await back.pull(after, 'c2');
    await grid();
    expect(scroller().scrollTop).toBe(0);
    expect(keptKey()).toBe(key);
    // The app doesn't load pages to reach the row.
    expect(back.port.pageRequests).toHaveLength(0);
  });

  it('a_row_pushed_off_the_first_page_keeps_its_place', async () => {
    await left(14);
    const back = mount(view());
    await back.pull(range(101, 105).concat(range(1, 14)), 'c2');
    await grid();
    expect(scroller().scrollTop).toBe(0);
    expect(keptKey()).toBe('15');
  });

  it('a_failed_page_keeps_the_place', async () => {
    const panel = await waiting();
    await panel.fail();
    expect(panel.section().textContent).toContain('no longer kept');
    expect(scroller().scrollTop).toBe(0);
    expect(keptKey()).toBe('30');
  });

  it('a_refresh_in_place_takes_the_nearest_row_without_waiting', async () => {
    const panel = mount(view());
    await panel.pull(range(1, 20), 'c2');
    await grid();
    readFrom(10);

    panel.show({ resultId: '20' });
    await panel.pull(range(1, 10).concat(range(12, 20)), 'c2');
    await waitFor(() => expect(offsetOf(11)).toBeUndefined());
    expect(offsetOf(12)).toBe(-10);
    expect(keptKey()).toBe('12');
  });

  it('keeps_the_row_when_a_page_sorts_above_it', async () => {
    const panel = mount(view());
    await panel.pull(range(1, 20));
    await grid();
    fireEvent.click(titleHeader());
    fireEvent.click(titleHeader());
    readFrom(10);
    expect(offsetOf(10)).toBe(-10);
    panel.unmount();

    const back = mount(view(), { later: ['11', '12'] });
    await back.pull(range(1, 20), 'c2');
    await grid();
    expect(offsetOf(10)).toBe(-10);
    fireEvent.scroll(scroller());
    await back.pull(range(41, 50), 'c3');
    expect(offsetOf(10)).toBe(-10);

    // The user's own row is kept the same way.
    scroll(scroller().scrollTop - 3 * ROW);
    expect(offsetOf(13)).toBe(-10);
    await back.pull(range(51, 60));
    expect(offsetOf(13)).toBe(-10);
  });

  it('a_resize_while_waiting_saves_nothing', async () => {
    const panel = mount(view(), { later: ['11'] });
    await panel.pull(range(1, 20), 'c2');
    await panel.pull(range(21, 60));
    await grid();
    readFrom(29);
    const before = kept()?.place;

    // Disconnected: the later page is gone, and the browser shortens the scroll.
    panel.show({ connected: false });
    scroll(20 * ROW + ROW - HEIGHT);
    box.dimensions.height = 300;
    scroller().scrollTop = 20 * ROW + ROW - 300;
    box.notify();
    fireEvent.scroll(scroller());
    resize(80);
    expect(kept()?.place).toEqual(before);
  });

  it('fewer_rows_clamp', async () => {
    const panel = mount(view());
    await panel.pull(range(1, 20));
    await grid();
    readFrom(10);

    panel.show({ resultId: '20' });
    await panel.pull(range(1, 5));
    await waitFor(() => expect(rows()).toHaveLength(5));
    expect(scroller().scrollTop).toBe(5 * ROW + ROW - HEIGHT);
    expect(kept()?.place).toMatchObject({ offset: expect.any(Number), index: expect.any(Number) });
    expect(Number(keptKey())).toBeLessThanOrEqual(5);
  });

  it.each([
    { table: 'view', source: view(), path: '', hash: KIND_HASH },
    { table: 'native', source: native(), path: NATIVE_SITE, hash: null },
  ])('no_rows_keeps_the_place ($table)', async ({ source, path, hash }) => {
    const panel = mount(source);
    await panel.pull(range(1, 20));
    await grid();
    readFrom(10);
    const before = kept(path, hash)?.place;

    panel.show({ resultId: '20' });
    await panel.pull([]);
    await waitFor(() => expect(screen.queryByText(title(11))).toBeNull());
    // The browser has nothing left to scroll.
    if (screen.queryByRole('grid') !== null) scroll(0);
    expect(kept(path, hash)?.place).toEqual(before);

    panel.show({ resultId: '30' });
    await panel.pull(range(1, 20));
    await waitFor(() => expect(offsetOf(11)).toBe(-10));
  });

  it('a_disconnect_does_not_clamp_the_place', async () => {
    const panel = mount(view(), { later: ['11'] });
    await panel.pull(range(1, 20), 'c2');
    await panel.pull(range(21, 60));
    await grid();
    readFrom(29);

    panel.show({ connected: false });
    scroll(20 * ROW + ROW - HEIGHT);
    expect(keptKey()).toBe('30');

    panel.show({ connected: true, session: 2, resultId: '20', later: ['21'] });
    await panel.pull(range(1, 20), 'c2');
    await panel.pull(range(21, 60));
    await waitFor(() => expect(offsetOf(30)).toBe(-10));
  });

  it.each([3, 35])('a_disconnect_with_a_selected_row_keeps_the_place (row %i)', async (held) => {
    const panel = mount(view(), { later: ['11'], held });
    await panel.pull(range(1, 20), 'c2');
    await panel.pull(range(21, 60));
    await grid();
    readFrom(29);

    panel.show({ connected: false });
    scroll(20 * ROW + ROW - HEIGHT);
    expect(keptKey()).toBe('30');

    panel.show({ connected: true, session: 2, resultId: '20', later: ['21'], resent: true });
    await panel.pull(range(1, 20), 'c2');
    await panel.pull(range(21, 60));
    await waitFor(() => expect(offsetOf(30)).toBe(-10));
    expect(keptKey()).toBe('30');
  });

  it('a_cleared_panel_returns_to_its_place', async () => {
    const panel = mount(view(), { later: ['11'] });
    await panel.pull(range(1, 20), 'c2');
    await panel.pull(range(21, 60));
    await grid();
    readFrom(29);

    panel.show({ cleared: true });
    await waitFor(() => expect(screen.queryByRole('grid')).toBeNull());
    panel.show({ cleared: false, resultId: '20', later: ['21'] });
    await panel.pull(range(1, 20), 'c2');
    await grid();
    expect(keptKey()).toBe('30');
    await panel.pull(range(21, 60));
    expect(offsetOf(30)).toBe(-10);
  });

  it('zero_height_writes_nothing_and_settles_when_shown', async () => {
    const panel = mount(view());
    await panel.pull(range(1, 40));
    await grid();
    readFrom(20);
    const before = kept()?.place;

    resize(0);
    // A hidden scroller loses its position.
    scroll(0);
    expect(kept()?.place).toEqual(before);
    resize(HEIGHT);
    expect(offsetOf(21)).toBe(-10);
  });

  it('another_height_keeps_the_row', async () => {
    const end = 20 * ROW + ROW - HEIGHT;
    const panel = mount(view());
    await panel.pull(range(1, 20));
    await grid();
    scroll(end);
    const before = kept()?.place;
    panel.unmount();

    box.dimensions.height = 300;
    const tall = mount(view());
    await tall.pull(range(1, 20));
    await grid();
    expect(scroller().scrollTop).toBe(20 * ROW + ROW - 300);
    fireEvent.scroll(scroller());
    expect(kept()?.place).toMatchObject({ key: before?.key, offset: before?.offset });
    tall.unmount();

    box.dimensions.height = HEIGHT;
    const back = mount(view());
    await back.pull(range(1, 20));
    await grid();
    expect(scroller().scrollTop).toBe(end);
  });
});

describe('a table nobody moved, after a new session', () => {
  const rowsAbove = () => range(101, 105).concat(range(1, 40));

  it.each(TABLES)('starts_at_the_top ($table table)', async ({ source }) => {
    const panel = mount(source);
    await panel.pull(range(1, 40));
    await grid();

    panel.show({ connected: false });
    panel.show({ connected: true, session: 2, resultId: '20' });
    await panel.pull(rowsAbove());
    await waitFor(() => expect(rowOf(101)).toBeDefined());

    expect(scroller().scrollTop).toBe(0);
  });

  it('reveals_the_held_row_from_the_top', async () => {
    const panel = mount(view(), { held: 15 });
    await panel.pull(range(1, 40));
    await grid();
    const before = scroller();

    panel.show({ connected: false });
    panel.show({ connected: true, session: 2, resultId: '20', resent: true });
    await panel.pull(rowsAbove());
    await waitFor(() => expect(scroller()).not.toBe(before));

    // Row 15 is now the twentieth: just far enough down to show it under the header.
    expect(scroller().scrollTop).toBe(20 * ROW - (HEIGHT - ROW));
  });
});

describe('a native table created again after nothing was drawn', () => {
  const rowsAbove = () => range(101, 105).concat(range(1, 40));
  const CLEARS = [
    { session: 'the same', next: 1 },
    { session: 'a new', next: 2 },
  ];

  /** The panel is cleared, in a new session if `next` says so, and drawn again with rows above. */
  async function clearedAndDrawnAgain(panel: Panel, next: number) {
    if (next !== 1) panel.show({ connected: false });
    panel.show({ connected: true, session: next, cleared: true });
    await waitFor(() => expect(screen.queryByRole('grid')).toBeNull());
    panel.show({ cleared: false, resultId: '20' });
    await panel.pull(rowsAbove());
    await grid();
  }

  it.each(CLEARS)('starts_at_the_top_if_nobody_moved_it ($session session)', async ({ next }) => {
    const panel = await drawn(native());

    await clearedAndDrawnAgain(panel, next);

    expect(scroller().scrollTop).toBe(0);
  });

  it.each(CLEARS)('returns_to_its_row_if_the_user_moved_it ($session session)', async ({ next }) => {
    const panel = await drawn(native());
    readFrom(10);

    await clearedAndDrawnAgain(panel, next);

    expect(offsetOf(11)).toBe(-10);
  });

  it('a_tile_nobody_moved_returns_to_where_the_modal_was_moved', async () => {
    const tile = await drawn(native());
    const modal = mount(native());
    await modal.pull(range(1, 40));
    await waitFor(() => expect(document.querySelectorAll('.records-scroller')).toHaveLength(2));
    const [of, over] = [...document.querySelectorAll<HTMLElement>('.records-scroller')];
    over!.scrollTop = 10 * ROW + 10;
    fireEvent.scroll(over!);

    tile.show({ connected: false });
    tile.show({ connected: true, session: 2, resultId: '20' });
    await tile.pull(rowsAbove());

    // Row 11 is now the sixteenth.
    await waitFor(() => expect(of!.scrollTop).toBe(15 * ROW + 10));
    expect(kept(NATIVE_SITE, null)).toMatchObject({ moved: true, place: { key: expect.any(String) } });
  });
});

const ACTS: [act: string, run: (panel: Panel) => void][] = [
  ['scroll', () => scroll(2 * ROW)],
  ['key', () => {
    act(() => rows()[0]!.focus());
    fireEvent.keyDown(rows()[0]!, { key: 'End' });
  }],
  ['click', () => fireEvent.click(rows()[2]!)],
  ['sort', () => fireEvent.click(titleHeader())],
  ['selection', (panel) => panel.show({ held: 5 })],
];

describe('the user and the selection', () => {
  it.each(ACTS)('the_user_wins_after_%s', async (_, run) => {
    const panel = await waiting();
    run(panel);
    const top = scroller().scrollTop;
    const place = kept()?.place;
    expect(place?.key).not.toBe('30');

    await panel.pull(range(21, 60));
    expect(scroller().scrollTop).toBe(top);
    expect(keptKey()).toBe(place?.key);
  });

  it('a_scroll_read_before_its_event_is_the_users', async () => {
    const panel = await waiting();
    scroller().scrollTop = 2 * ROW;
    await panel.pull(range(21, 60));
    fireEvent.scroll(scroller());
    expect(scroller().scrollTop).toBe(2 * ROW);
    expect(keptKey()).toBe('3');
  });

  it('our_scroll_and_a_column_resize_do_not_end_the_wait', async () => {
    await left(10);
    const panel = mount(view(), { later: ['11'] });
    await panel.pull(range(1, 20), 'c2');
    await grid();
    // The table put row 11 there, and the browser says so.
    fireEvent.scroll(scroller());
    fireEvent.keyDown(screen.getByRole('separator', { name: 'Resize Title' }), { key: 'ArrowRight' });
    // Still returning: the selection the app sends again doesn't move it, and it keeps the row.
    panel.show({ held: 1, resent: true });
    expect(offsetOf(11)).toBe(-10);
    await panel.pull(range(21, 60));
    expect(offsetOf(11)).toBe(-10);
  });

  it('a_restore_moves_no_focus_and_sends_no_selection', async () => {
    await left(10);
    const elsewhere = document.body.appendChild(document.createElement('button'));
    elsewhere.focus();
    const back = mount(view(), { held: 2 });
    await back.pull(range(1, 20));
    await grid();
    expect(offsetOf(11)).toBe(-10);
    expect(document.activeElement).toBe(elsewhere);
    // The panel's own note of the newer result is the only request.
    expect(back.requestSelection.mock.calls.flat()).toEqual([expect.objectContaining({ reason: 'refresh' })]);
    elsewhere.remove();
  });

  it('the_place_wins_over_the_held_row', async () => {
    await left(10);
    const back = mount(view(), { held: 2 });
    await back.pull(range(1, 20));
    await grid();
    expect(offsetOf(11)).toBe(-10);
    expect(inView(2)).toBe(false);
    back.unmount();
    forgetPanelView(HOST, SPACE, PANEL);

    // Still waiting for its row, with the held row drawn out of view: at the first height, and as a
    // page arrives that doesn't bring it.
    await left(49, [range(1, 20), range(21, 40), range(41, 60)]);
    const waits = mount(view(), { later: ['11', '12'], held: 15 });
    await waits.pull(range(1, 20), 'c2');
    await grid();
    expect(scroller().scrollTop).toBe(0);
    await waits.pull(range(21, 40), 'c3');
    expect(scroller().scrollTop).toBe(0);
    await waits.pull(range(41, 60));
    expect(offsetOf(50)).toBe(-10);
  });

  it('a_resent_selection_does_not_scroll', async () => {
    const panel = await waiting();
    panel.show({ held: 2, resent: true });
    expect(scroller().scrollTop).toBe(0);
    await panel.pull(range(21, 60));
    expect(offsetOf(30)).toBe(-10);
    panel.unmount();

    const back = mount(view(), { later: ['11'] });
    await back.pull(range(1, 20), 'c2');
    await back.pull(range(21, 60));
    await grid();
    back.show({ held: 2, resent: true });
    expect(offsetOf(30)).toBe(-10);
    expect(rowOf(30)).toBeDefined();
  });

  it('a_later_selection_reveals', async () => {
    await left(10);
    const back = mount(view());
    await back.pull(range(1, 20));
    await grid();
    back.show({ held: 2 });
    expect(inView(2)).toBe(true);
    expect(keptKey()).toBe('2');
  });

  it('a_new_selection_is_revealed_when_its_page_arrives', async () => {
    await left(4, [range(1, 20), range(21, 60)]);
    const back = mount(view(), { later: ['11'] });
    await back.pull(range(1, 20), 'c2');
    await grid();
    back.show({ held: 35 });
    expect(offsetOf(5)).toBe(-10);

    await back.pull(range(21, 60));
    expect(inView(35)).toBe(true);
    expect(keptKey()).toBe('35');
  });

  it('a_newer_draw_forgets_a_selection_not_revealed_yet', async () => {
    await left(4, [range(1, 20), range(21, 60)]);
    const back = mount(view(), { later: ['11'] });
    await back.pull(range(1, 20), 'c2');
    await grid();
    back.show({ held: 35 });
    const old = scroller();

    back.show({ resultId: '20', later: ['21'] });
    // The older draw's later page, and then the newer draw.
    await back.pull(range(61, 62));
    await back.pull(range(1, 20), 'c2');
    await back.pull(range(21, 60));
    await waitFor(() => expect(scroller()).not.toBe(old));
    expect(offsetOf(5)).toBe(-10);
    expect(keptKey()).toBe('5');
  });

  it('an_untouched_panel_reveals_the_held_row', async () => {
    const panel = mount(view(), { held: 15 });
    await panel.pull(range(1, 20));
    await grid();
    expect(inView(15)).toBe(true);
  });

  it.each(['first load', 'Load more'])('a_first_scroll_while_a_page_arrives_reveals_as_today (%s)', async (when) => {
    const panel = mount(view(), { held: 35, later: when === 'first load' ? ['11'] : [] });
    await panel.pull(range(1, 20), 'c2');
    await grid();
    if (when === 'Load more') {
      fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
      await act(async () => panel.port.pageRequests[0]!.resolve({ outcome: 'published', resultId: '11' as DecimalU64 }));
      panel.show({ later: ['11'] });
    }
    scroll(2 * ROW);
    await panel.pull(range(21, 60));
    expect(inView(35)).toBe(true);
  });

  it('a_resent_selection_reveals_where_nothing_was_restored', async () => {
    const panel = mount(view());
    await panel.pull(range(1, 20));
    await grid();
    scroll(2 * ROW);
    panel.show({ held: 15, resent: true });
    expect(inView(15)).toBe(true);
  });
});

describe('what a table does not keep', () => {
  it('another_kind_starts_fresh', async () => {
    const panel = mount(view());
    await panel.pull(range(1, 20));
    await grid();
    fireEvent.input(search(), { target: { value: 'Item' } });
    readFrom(10);
    panel.unmount();

    const back = mount(view(OTHER_HASH));
    await back.pull(range(1, 20));
    await grid();
    expect(search().value).toBe('');
    expect(scroller().scrollTop).toBe(0);
  });

  it('a_native_table_of_another_kind_saves_under_that_kind', async () => {
    const panel = mount(native(KIND_HASH));
    await panel.pull(range(1, 40));
    await grid();
    fireEvent.input(search(), { target: { value: 'Item' } });
    readFrom(10);
    const table = scroller();

    // Updated in place by another kind: what is on screen stays, and nothing is returned to.
    panel.show({ resultId: '20' }, native(OTHER_HASH));
    await panel.pull(range(1, 40));
    await waitFor(() => expect(kept(NATIVE_SITE, OTHER_HASH)).toBeDefined());
    expect(scroller()).toBe(table);
    expect(scroller().scrollTop).toBe(10 * ROW + 10);
    expect(kept(NATIVE_SITE, OTHER_HASH)).toMatchObject({ query: 'Item', moved: true, place: { key: expect.any(String) } });
    expect(kept(NATIVE_SITE, KIND_HASH)).toBeUndefined();
  });

  it('a_gone_column_drops_only_its_part', async () => {
    const panel = mount(native());
    await panel.pull(range(1, 40));
    await grid();
    fireEvent.click(within(screen.getByRole('grid')).getByRole('columnheader', { name: /^status\b/ }));
    fireEvent.input(search(), { target: { value: 'Item' } });
    readFrom(10);
    panel.unmount();

    const back = mount(native(null, ['name']));
    await back.pull(range(1, 40));
    await grid();
    expect(kept(NATIVE_SITE, null)).toMatchObject({ sort: null, query: 'Item' });
    expect(search().value).toBe('Item');
    expect(scroller().scrollTop).toBeGreaterThan(0);
  });
});


/** A panel of 40 rows, drawn and at its top. */
async function drawn(source: Source, first: Shown = {}) {
  const panel = mount(source, first);
  await panel.pull(range(1, 40));
  await grid();
  return panel;
}

/** Something over the shell, such as a modal, makes it inert until it is closed. */
async function underModal(panel: Panel, meanwhile: () => Promise<void>) {
  const shell = panel.section().parentElement!;
  shell.setAttribute('inert', '');
  await meanwhile();
  await act(async () => shell.removeAttribute('inert'));
}

describe('a returned table when the shell is live again', () => {
  const returned = async (first: Shown = {}) => {
    await left(10, [range(1, 20), range(21, 40)]);
    const panel = mount(view(), first);
    await panel.pull(range(1, 20), 'c2');
    await grid();
    expect(offsetOf(11)).toBe(-10);
    return panel;
  };

  it('reveals_a_new_selection_made_while_it_was_inert', async () => {
    const panel = await returned();
    await underModal(panel, async () => {
      panel.show({ held: 2 });
      panel.show({ later: ['11'] });
      await panel.pull(range(21, 40));
    });
    expect(inView(2)).toBe(true);
  });

  it('stays_at_its_place_with_the_held_row_unchanged', async () => {
    const panel = await returned({ held: 2 });
    await underModal(panel, async () => {
      panel.show({ later: ['11'] });
      await panel.pull(range(21, 40));
    });
    expect(offsetOf(11)).toBe(-10);
    expect(inView(2)).toBe(false);
  });

  it('stays_at_its_place_when_the_selection_is_sent_again_while_it_was_inert', async () => {
    const panel = await returned();
    await underModal(panel, async () => {
      panel.show({ held: 2, resent: true });
    });
    expect(offsetOf(11)).toBe(-10);
    expect(inView(2)).toBe(false);
  });

  // A native table has no held row, so it has nothing to reveal.
  it('a_native_table_stays_at_its_place_whatever_is_held', async () => {
    const panel = await drawn(native());
    readFrom(10);
    await underModal(panel, async () => {
      panel.show({ held: 2, resultId: '20' });
      await panel.pull(range(1, 40).concat(range(41, 45)));
    });
    expect(offsetOf(11)).toBe(-10);
  });
});

describe('a scroll past an end of the rows', () => {
  it.each(TABLES)('a_bounce_above_the_first_row_is_not_a_place ($table table)', async ({ source }) => {
    const panel = await drawn(source);
    for (const top of [-20, -8, -1, 0]) scroll(top);
    panel.unmount();

    await drawn(source);
    expect(scroller().scrollTop).toBe(0);
  });

  it.each(TABLES)('a_bounce_left_of_or_below_the_rows_records_the_edge ($table table)', async ({ source, path, hash }) => {
    vi.spyOn(Element.prototype, 'scrollWidth', 'get').mockReturnValue(1_000);
    await drawn(source);
    const end = 40 * ROW + ROW - HEIGHT;
    scroll(end);
    const atEnd = kept(path, hash)?.place;

    scroller().scrollLeft = -20;
    scroll(end + 20);
    scroll(end);
    expect(kept(path, hash)?.place).toEqual(atEnd);
  });
});

describe('what else a table keeps and counts', () => {
  it.each(TABLES)('returns_to_its_horizontal_position ($table table)', async ({ source }) => {
    vi.spyOn(Element.prototype, 'scrollWidth', 'get').mockReturnValue(1_000);
    const panel = await drawn(source);
    scroller().scrollLeft = 120;
    fireEvent.scroll(scroller());
    panel.unmount();

    await drawn(source);
    expect(scroller().scrollLeft).toBe(120);
  });

  it.each([
    { what: 'Enter', source: view(), path: '', hash: KIND_HASH, run: () => fireEvent.keyDown(rows()[0]!, { key: 'Enter' }) },
    { what: 'Escape', source: view(), path: '', hash: KIND_HASH, run: () => fireEvent.keyDown(rows()[0]!, { key: 'Escape' }) },
    {
      what: 'native Enter', source: native(), path: NATIVE_SITE, hash: null,
      run: () => fireEvent.keyDown(rows()[0]!, { key: 'Enter' }),
    },
  ])('counts_as_the_users_act ($what)', async ({ source, path, hash, run }) => {
    await drawn(source);
    expect(kept(path, hash)?.moved ?? false).toBe(false);
    run();
    expect(kept(path, hash)?.moved).toBe(true);
  });

  // The selection the click makes scrolls to the row first, so the click itself reads as a focus
  // change to the table.
  it('counts_a_click_whose_selection_reveals_at_once', async () => {
    const panel = await drawn(selecting());
    panel.requestSelection.mockImplementation((request) => {
      if (request.reason === 'gesture') flushSync(() => panel.show({ held: 1 }));
      return 'accepted' as const;
    });
    fireEvent.click(rows()[0]!);
    expect(panel.requestSelection).toHaveBeenLastCalledWith(expect.objectContaining({ reason: 'gesture' }));
    expect(kept()?.moved).toBe(true);
  });

  // The row is here, but its index is only written again once the table is back.
  it('is_back_once_a_page_cannot_be_pulled', async () => {
    await left(10);
    const panel = mount(view(), { later: ['11'] });
    await panel.pull([101, 102].concat(range(1, 18)), 'c2');
    await grid();
    expect(kept()?.place?.index).toBe(10);
    await panel.fail();
    expect(kept()?.place?.index).toBe(12);
  });

  it('keeps_the_place_when_a_listed_page_is_gone_and_no_cursor_is_left', async () => {
    await left(29, [range(1, 20), range(21, 60)]);
    const panel = mount(view(), { later: ['11'] });
    await panel.pull(range(1, 20));
    await grid();
    await panel.fail();
    expect(scroller().scrollTop).toBe(0);
    expect(keptKey()).toBe('30');
  });

  it('a_disconnect_keeps_a_native_table_returning', async () => {
    const sites = vi.spyOn(PanelSites.prototype, 'site');
    const panel = await drawn(native());
    readFrom(20);
    const site = sites.mock.results.at(-1)!.value as SiteAccess;

    // The panel hears of it from its props before its own state does.
    panel.show({ connected: false });
    expect(site.returning()).toBe(true);
    panel.show({ connected: true });
    expect(site.returning()).toBe(false);
  });
});

describe('a table read at the very top shows the newest rows when it comes back', () => {
  const firstRow = () => rows().find((row) => parseFloat(row.style.top) - scroller().scrollTop === 0)
    ?.firstElementChild?.textContent;
  const newest = [...range(101, 103), ...range(1, 40)];

  /** Read at the very top, having scrolled away and back. */
  async function atTop(source: Source, first: Shown = {}) {
    const panel = mount(source, first);
    await panel.pull(range(1, 40));
    await grid();
    readFrom(12);
    scroll(0);
    return panel;
  }

  it.each(TABLES)('a_table_at_the_very_top_returns_to_the_top ($table)', async ({ source }) => {
    (await atTop(source)).unmount();
    const back = mount(source);
    await back.pull(newest);
    await grid();
    expect(scroller().scrollTop).toBe(0);
    expect(firstRow()).toBe(title(101));
    back.unmount();
  });

  it.each(TABLES)('a_table_at_the_very_top_returns_to_the_top_after_a_new_session ($table)', async ({ source }) => {
    const panel = await atTop(source);
    panel.show({ connected: false });
    panel.show({ connected: true, session: 2, resultId: '20' });
    await panel.pull(newest);
    await waitFor(() => expect(firstRow()).toBe(title(101)));
    expect(scroller().scrollTop).toBe(0);
  });

  it('a_view_table_at_the_top_with_a_row_selected_and_sorted_returns_to_the_top', async () => {
    const panel = await atTop(view(), { held: 2, resent: true });
    fireEvent.click(titleHeader());
    fireEvent.click(titleHeader());
    scroll(0);
    panel.unmount();
    const back = mount(view());
    await back.pull(newest);
    await grid();
    expect(scroller().scrollTop).toBe(0);
    expect(firstRow()).toBe(title(103));
  });

  it('a_view_table_at_the_top_keeps_its_row_on_a_refresh_in_place', async () => {
    const panel = await atTop(view());
    panel.show({ resultId: '20' });
    await panel.pull(newest);
    await waitFor(() => expect(rowOf(101) ?? rowOf(1)).toBeDefined());
    await waitFor(() => expect(offsetOf(1)).toBe(0));
  });
});

describe('a table at the very top through a refresh in place', () => {
  it('more_rows_after_the_refresh_leave_it_at_the_very_top', async () => {
    const panel = mount(view());
    await panel.pull(range(1, 40));
    await grid();
    readFrom(12);
    scroll(0);
    panel.show({ resultId: '20' });
    await panel.pull([101, ...range(1, 40)], 'more');
    await waitFor(() => expect(offsetOf(1)).toBe(0));
    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    await act(async () => panel.port.pageRequests[0]!.resolve({ outcome: 'published', resultId: '21' as DecimalU64 }));
    panel.show({ later: ['21'] });
    await panel.pull(range(41, 60));
    expect(offsetOf(1)).toBe(0);
    panel.unmount();

    const back = mount(view());
    await back.pull([102, 101, ...range(1, 40)]);
    await grid();
    expect(scroller().scrollTop).toBe(0);
  });

  it('a_new_selection_revealed_after_the_refresh_is_where_the_panel_is_left', async () => {
    const panel = mount(view());
    await panel.pull(range(1, 40));
    await grid();
    readFrom(12);
    scroll(0);
    panel.show({ resultId: '20' });
    await panel.pull([101, ...range(1, 40)]);
    await waitFor(() => expect(offsetOf(1)).toBe(0));
    panel.show({ held: 30 });
    expect(inView(30)).toBe(true);
    const top = scroller().scrollTop;
    panel.unmount();

    const back = mount(view());
    await back.pull([101, ...range(1, 40)]);
    await grid();
    expect(scroller().scrollTop).toBe(top);
  });
});

describe('a table at the very top and a selection a later page brings', () => {
  /** At the very top, a row of a page not loaded yet is selected, and then the page arrives. */
  async function selected(resent: boolean) {
    const panel = mount(view(), { storedView: null });
    await panel.pull(range(1, 20), 'c2');
    await grid();
    readFrom(5);
    scroll(0);
    panel.show({ held: 30, resent });
    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    await act(async () => panel.port.pageRequests[0]!.resolve({ outcome: 'published', resultId: '11' as DecimalU64 }));
    panel.show({ later: ['11'] });
    await panel.pull(range(21, 40));
    return panel;
  }

  /** Newer rows are above by the time it comes back. */
  async function comeBack(way: string, saved: unknown) {
    // An app restart leaves only what the space state holds.
    const storedView = way === 'restart' ? saved : undefined;
    if (way === 'restart') forgetPanelView(HOST, SPACE, PANEL);
    const back = mount(view(), { storedView });
    await back.pull([101, ...range(1, 40)]);
    await grid();
  }

  it.each(['remount', 'restart'])('a_new_one_is_where_it_comes_back_after_a_%s', async (way) => {
    const panel = await selected(false);
    expect(inView(30)).toBe(true);
    const at = offsetOf(30);
    panel.unmount();
    await comeBack(way, panel.saved());
    expect(offsetOf(30)).toBe(at);
  });

  it.each(['remount', 'restart'])('one_sent_again_stays_at_the_very_top_after_a_%s', async (way) => {
    const panel = await selected(true);
    panel.unmount();
    await comeBack(way, panel.saved());
    expect(scroller().scrollTop).toBe(0);
  });
});

describe('a native table read at the very top and then cleared', () => {
  it('shows_the_newest_rows_when_it_is_drawn_again', async () => {
    const panel = mount(native());
    await panel.pull(range(1, 40));
    await grid();
    readFrom(5);
    scroll(0);
    panel.show({ cleared: true });
    await waitFor(() => expect(screen.queryByRole('grid')).toBeNull());
    panel.show({ cleared: false, resultId: '20' });
    await panel.pull([101, 102, ...range(1, 40)]);
    await grid();
    expect(scroller().scrollTop).toBe(0);
    expect(inView(101)).toBe(true);
  });
});

describe('a selection the free text hides while pages arrive', () => {
  it('clearing_the_text_shows_its_row_and_a_later_page_does_not_scroll_to_it_again', async () => {
    await left(5, [range(1, 40), range(41, 60)]);
    const panel = mount(view(), { later: ['11'] });
    await panel.pull(range(1, 40), 'c2');
    await grid();
    fireEvent.input(search(), { target: { value: title(2) } });
    panel.show({ held: 30 });
    expect(rowOf(30)).toBeUndefined();
    fireEvent.input(search(), { target: { value: '' } });
    expect(inView(30)).toBe(true);
    readFrom(2);
    await panel.pull(range(41, 60));
    expect(offsetOf(3)).toBe(-10);
  });
});

describe('a table shown larger in between', () => {
  /** Shows the panel once at this size, with nothing done in it, and goes back to the first size. */
  async function shownLarger(source: Source, size: { width?: number; height?: number }) {
    const first = { ...box.dimensions };
    Object.assign(box.dimensions, size);
    (await drawn(source)).unmount();
    Object.assign(box.dimensions, first);
    await drawn(source);
  }

  it.each(TABLES)('a_larger_size_in_between_keeps_the_horizontal_position_at_the_very_top ($table table)', async ({ source, path, hash }) => {
    vi.spyOn(Element.prototype, 'scrollWidth', 'get').mockReturnValue(1_000);
    const panel = await drawn(source);
    scroller().scrollLeft = 200;
    fireEvent.scroll(scroller());
    panel.unmount();

    await shownLarger(source, { width: 1_200 });
    expect(scroller().scrollLeft).toBe(200);
    expect(scroller().scrollTop).toBe(0);
    expect(kept(path, hash)?.place).toMatchObject({ left: 200, top: true });
  });

  it('a_larger_size_in_between_keeps_the_place_of_a_row_without_a_key', async () => {
    vi.spyOn(Element.prototype, 'scrollWidth', 'get').mockReturnValue(1_000);
    const unpaged: Source = { ...view(), kind: { record, view: TABLE_KIND.view as JsonObject } };
    const panel = await drawn(unpaged);
    scroller().scrollLeft = 200;
    readFrom(35);
    panel.unmount();

    await shownLarger(unpaged, { height: 5 * HEIGHT });
    expect(offsetOf(36)).toBe(-10);
    expect(scroller().scrollLeft).toBe(200);
    expect(kept()?.place).toMatchObject({ key: null, index: 35, offset: -10, left: 200 });
  });
});
