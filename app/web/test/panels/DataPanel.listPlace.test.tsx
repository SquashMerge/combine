import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { PanelRequestError, type PanelEntry } from '../../src/model/panels';
import type { JsonObject } from '../../src/model/records';
import { DataPanel, type DataPanelProps, type ViewSelectionChange } from '../../src/panels/DataPanel';
import { forgetPanelView, PanelSites } from '../../src/panels/panelViewMemory';
import {
  KIND_HASH, PANEL, SPACE, issue, pageContent, pagedAnnouncement, pagedSummary,
} from '../fixtures/paging';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { geometry, HEIGHT, ROW } from '../support/viewGeometry';
import { restoreViewRow } from '../../src/renderers/view/viewEvents';

const HOST = 'host-1' as HostId;
const record = { type: 'object', properties: { id: { type: 'integer' }, title: { type: 'string' } } };
const SELECTION = { sets: 'selected', value: '/id' };
const PAGED_KIND: JsonObject = {
  record,
  paging: { mode: 'append', key: '/id' },
  selection: SELECTION,
  view: { node: 'list', item: { node: 'text', value: '/title' } },
};
const UNPAGED_KIND: JsonObject = { record, selection: SELECTION, view: PAGED_KIND.view as JsonObject };

const title = (n: number) => `Issue ${n}`;
const range = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => from + i);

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

function mount(first: Shown = {}, kind = PAGED_KIND) {
  const port = new MemoryPanelPort();
  let saved: unknown;
  let shown: Shown = { resultId: '10', later: [], session: 1, connected: true, ...first };
  const requestSelection = vi.fn((_request: ViewSelectionChange) => 'accepted' as const);
  const props = (): DataPanelProps => {
    const { resultId = '10', later = [], session = 1, connected = true, held, resent, cleared, storedView } = shown;
    const summary = pagedSummary(resultId, later);
    const entry: PanelEntry = { kind: 'listed', summary: {
      ...summary,
      plugin: { ...summary.plugin!, announcement: cleared === true ? null : pagedAnnouncement(resultId, later) },
    } };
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

  return {
    port,
    requestSelection,
    unmount: () => rendered.unmount(),
    /** What was last given to the space state. */
    saved: () => saved,
    show(next: Shown) {
      shown = { ...shown, ...next };
      rendered.rerender(<DataPanel {...props()} />);
    },
    section: () => rendered.container.querySelector('section.data-panel') as HTMLElement,
    /** Answers the next pull with these rows, and the kind it asks for. */
    async pull(numbers: readonly number[], cursor: string | null = null) {
      await waitFor(() => expect(port.resultSends.length).toBeGreaterThan(results));
      const send = port.resultSends[results]!;
      results += 1;
      await act(async () => send.resolve(pageContent(send.resultId, numbers.map((n) => issue(n)), cursor)));
      while (port.kindSends.length > kinds) {
        const pending = port.kindSends[kinds]!;
        kinds += 1;
        await act(async () => pending.resolve(kind));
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

const list = () => screen.getByTestId<HTMLDivElement>('view-list');
const drawnList = () => screen.findByTestId('view-list');
const rows = () => within(list()).getAllByRole('listitem');
const rowOf = (n: number) => rows().find((row) => row.textContent === title(n));
/** How far below the viewport's top this row starts; undefined when it isn't mounted. */
const offsetOf = (n: number) => {
  const row = rowOf(n);
  return row === undefined ? undefined : parseFloat(row.style.top) - list().scrollTop;
};
const inView = (n: number) => {
  const offset = offsetOf(n);
  return offset !== undefined && offset > -ROW && offset < HEIGHT;
};
const scroll = (top: number) => {
  list().scrollTop = top;
  fireEvent.scroll(list());
};
/** Scrolls so the row at `position` starts 10 px above the viewport. */
const readFrom = (position: number) => scroll(position * ROW + 10);
/** The scroll that shows the end of this many rows. */
const end = (count: number, height = HEIGHT) => count * ROW - height;

/** What the panel holds for the list, as a new mount of it would read it. */
const kept = () => new PanelSites(HOST, SPACE, PANEL, () => undefined).site(KIND_HASH, '').read();
const keptKey = () => kept()?.place?.key;

let box: ReturnType<typeof geometry>;
let rowHeight = ROW;
beforeEach(() => {
  rowHeight = ROW;
  box = geometry({ size: () => rowHeight });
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
  const panel = mount({ ...first, later: pages.slice(1).map((_, i) => String(11 + i)) });
  for (const [i, page] of pages.entries()) await panel.pull(page, i === pages.length - 1 ? null : `c${i + 2}`);
  await drawnList();
  readFrom(position);
  panel.unmount();
}

/** Back on a panel read at row 30, which is on a listed page not pulled yet. */
async function waiting(first: Shown = {}) {
  await left(29, [range(1, 20), range(21, 60)]);
  const panel = mount({ later: ['11'], ...first });
  await panel.pull(range(1, 20), 'c2');
  await drawnList();
  return panel;
}

/** A panel of two listed pages, drawn whole and read at row 30. */
async function readOnTheSecondPage(first: Shown = {}) {
  const panel = mount({ later: ['11'], ...first });
  await panel.pull(range(1, 20), 'c2');
  await panel.pull(range(21, 60));
  await drawnList();
  readFrom(29);
  return panel;
}

describe('a list comes back as it was left', () => {
  it('paged_list_returns_after_a_remount', async () => {
    await left(12, [range(1, 40)]);

    const back = mount();
    await back.pull(range(101, 105).concat(range(1, 40)));
    await drawnList();
    expect(offsetOf(13)).toBe(-10);
  });

  it('returns_to_its_row_with_rows_taller_than_estimated', async () => {
    rowHeight = 40;
    const panel = mount();
    await panel.pull(range(1, 40));
    await drawnList();
    // The rows mounted at the top are measured; the ones farther down still have estimates.
    scroll(12 * 40);
    scroll(parseFloat(rowOf(13)!.style.top) + 10);
    expect(offsetOf(13)).toBe(-10);
    panel.unmount();

    const back = mount();
    await back.pull(range(1, 40));
    await drawnList();
    expect(offsetOf(13)).toBe(-10);
    expect(keptKey()).toBe('13');
  });

  it('unpaged_list_returns_by_index', async () => {
    const panel = mount({}, UNPAGED_KIND);
    await panel.pull(range(1, 40));
    await drawnList();
    readFrom(12);
    expect(kept()?.place).toMatchObject({ key: null, index: 12, offset: -10 });
    panel.unmount();

    const back = mount({}, UNPAGED_KIND);
    await back.pull(range(101, 140));
    await drawnList();
    expect(offsetOf(113)).toBe(-10);
  });

  it('keeps_the_place_after_a_reconnect', async () => {
    const panel = mount();
    await panel.pull(range(1, 40));
    await drawnList();
    readFrom(20);
    const before = list();

    panel.show({ connected: false });
    panel.show({ connected: true, session: 2, resultId: '20' });
    await panel.pull(range(101, 105).concat(range(1, 40)));
    await waitFor(() => expect(list()).not.toBe(before));
    expect(offsetOf(21)).toBe(-10);
  });

  it('a_place_reached_by_key_is_kept', async () => {
    const panel = mount();
    await panel.pull(range(1, 40));
    await drawnList();
    act(() => rows()[0]!.focus());
    fireEvent.keyDown(rows()[0]!, { key: 'End' });
    const top = list().scrollTop;
    expect(top).toBe(end(40));
    panel.unmount();

    const back = mount();
    await back.pull(range(1, 40));
    await drawnList();
    expect(list().scrollTop).toBe(top);
  });

  it('waits_and_lands_when_the_page_arrives', async () => {
    const panel = await waiting();
    expect(list().scrollTop).toBe(0);
    expect(keptKey()).toBe('30');

    await panel.pull(range(21, 60));
    expect(offsetOf(30)).toBe(-10);
  });

  it('starts_at_the_top_keeps_the_place_and_requests_no_page', async () => {
    await left(29, [range(1, 20), range(21, 60)]);
    // The daemon restarted: only the first page is listed, and there is more to load.
    const back = mount();
    await back.pull(range(1, 20), 'c2');
    await drawnList();
    expect(list().scrollTop).toBe(0);
    expect(keptKey()).toBe('30');
    expect(back.port.pageRequests).toHaveLength(0);
    expect(back.port.resultSends).toHaveLength(1);
  });

  it('a_row_pushed_off_the_first_page_keeps_its_place', async () => {
    await left(14);
    const back = mount();
    await back.pull(range(101, 105).concat(range(1, 14)), 'c2');
    await drawnList();
    expect(list().scrollTop).toBe(0);
    expect(keptKey()).toBe('15');
  });

  it('a_failed_page_keeps_the_place', async () => {
    const panel = await waiting();
    await panel.fail();
    expect(panel.section().textContent).toContain('no longer kept');
    expect(list().scrollTop).toBe(0);
    expect(keptKey()).toBe('30');
  });

  it('a_refresh_does_not_end_the_wait', async () => {
    const panel = await waiting();
    const old = list();

    panel.show({ resultId: '20', later: ['21'] });
    // The older draw's later page, which doesn't reach the row, and then the newer draw.
    await panel.pull(range(21, 25), 'c3');
    expect(list().scrollTop).toBe(0);
    await panel.pull(range(1, 20), 'c2');
    await panel.pull(range(21, 60));
    await waitFor(() => expect(list()).not.toBe(old));
    expect(offsetOf(30)).toBe(-10);
  });

  it('a_refresh_in_place_takes_the_nearest_row_without_waiting', async () => {
    const panel = mount();
    await panel.pull(range(1, 20), 'c2');
    await drawnList();
    readFrom(10);

    panel.show({ resultId: '20' });
    await panel.pull(range(1, 10).concat(range(12, 20)), 'c2');
    await waitFor(() => expect(rowOf(11)).toBeUndefined());
    expect(offsetOf(12)).toBe(-10);
    expect(keptKey()).toBe('12');
  });

  it('load_more_lands_the_waiting_place', async () => {
    await left(29, [range(1, 20), range(21, 60)]);
    const panel = mount();
    await panel.pull(range(1, 20), 'c2');
    await drawnList();
    expect(list().scrollTop).toBe(0);

    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    await act(async () => panel.port.pageRequests[0]!.resolve({ outcome: 'published', resultId: '11' as DecimalU64 }));
    panel.show({ later: ['11'] });
    await panel.pull(range(21, 60));
    expect(offsetOf(30)).toBe(-10);
  });

  it('a_resize_while_waiting_saves_nothing', async () => {
    const panel = await readOnTheSecondPage();
    const before = kept()?.place;

    // Disconnected: the later page is gone, and the browser shortens the scroll.
    panel.show({ connected: false });
    scroll(end(20));
    box.dimensions.height = 300;
    list().scrollTop = end(20, 300);
    box.notify();
    fireEvent.scroll(list());
    resize(80);
    expect(kept()?.place).toEqual(before);
  });

  it('falls_back_to_the_nearest_row', async () => {
    await left(10);
    const back = mount();
    await back.pull(range(1, 10).concat(range(12, 20)));
    await drawnList();
    expect(offsetOf(12)).toBe(-10);
    expect(keptKey()).toBe('12');
  });

  it('fewer_rows_clamp', async () => {
    const panel = mount();
    await panel.pull(range(1, 20));
    await drawnList();
    readFrom(10);

    panel.show({ resultId: '20' });
    await panel.pull(range(1, 5));
    await waitFor(() => expect(rows()).toHaveLength(5));
    expect(list().scrollTop).toBe(end(5));
    expect(Number(keptKey())).toBeLessThanOrEqual(5);
  });

  it('no_rows_keeps_the_place', async () => {
    const panel = mount();
    await panel.pull(range(1, 20));
    await drawnList();
    readFrom(10);
    const before = kept()?.place;

    panel.show({ resultId: '20' });
    await panel.pull([]);
    await waitFor(() => expect(screen.queryByText(title(11))).toBeNull());
    expect(kept()?.place).toEqual(before);

    panel.show({ resultId: '30' });
    await panel.pull(range(1, 20));
    await waitFor(() => expect(offsetOf(11)).toBe(-10));
  });

  it('a_disconnect_does_not_clamp_the_place', async () => {
    const panel = await readOnTheSecondPage();

    panel.show({ connected: false });
    scroll(end(20));
    expect(keptKey()).toBe('30');

    panel.show({ connected: true, session: 2, resultId: '20', later: ['21'] });
    await panel.pull(range(1, 20), 'c2');
    await panel.pull(range(21, 60));
    await waitFor(() => expect(offsetOf(30)).toBe(-10));
  });

  it.each([3, 35])('a_disconnect_with_a_selected_row_keeps_the_place (row %i)', async (held) => {
    const panel = await readOnTheSecondPage({ held });

    panel.show({ connected: false });
    scroll(end(20));
    expect(keptKey()).toBe('30');

    panel.show({ connected: true, session: 2, resultId: '20', later: ['21'], resent: true });
    await panel.pull(range(1, 20), 'c2');
    await panel.pull(range(21, 60));
    await waitFor(() => expect(offsetOf(30)).toBe(-10));
    expect(keptKey()).toBe('30');
  });

  it('a_cleared_panel_returns_to_its_place', async () => {
    const panel = await readOnTheSecondPage();

    panel.show({ cleared: true });
    await waitFor(() => expect(screen.queryByTestId('view-list')).toBeNull());
    panel.show({ cleared: false, resultId: '20', later: ['21'] });
    await panel.pull(range(1, 20), 'c2');
    await drawnList();
    expect(keptKey()).toBe('30');
    await panel.pull(range(21, 60));
    expect(offsetOf(30)).toBe(-10);
  });

  it('zero_height_writes_nothing_and_settles_when_shown', async () => {
    const panel = mount();
    await panel.pull(range(1, 40));
    await drawnList();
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
    const panel = mount();
    await panel.pull(range(1, 20));
    await drawnList();
    scroll(end(20));
    const before = kept()?.place;
    panel.unmount();

    box.dimensions.height = 300;
    const tall = mount();
    await tall.pull(range(1, 20));
    await drawnList();
    expect(list().scrollTop).toBe(end(20, 300));
    fireEvent.scroll(list());
    expect(kept()?.place).toMatchObject({ key: before?.key, offset: before?.offset });
    tall.unmount();

    box.dimensions.height = HEIGHT;
    const back = mount();
    await back.pull(range(1, 20));
    await drawnList();
    expect(list().scrollTop).toBe(end(20));
  });

  it('a_list_already_at_its_row_is_not_back_until_the_last_page', async () => {
    await left(10, [range(1, 20), range(21, 40)]);
    const back = mount({ later: ['11'], held: 35 });
    await back.pull(range(1, 20), 'c2');
    await drawnList();
    expect(offsetOf(11)).toBe(-10);

    // The page that brings the held row, and ends the wait, reveals nothing.
    await back.pull(range(21, 40));
    expect(offsetOf(11)).toBe(-10);
    expect(inView(35)).toBe(false);
  });

  it('focus_given_back_to_a_row_counts', async () => {
    const panel = mount({ held: 15 });
    await panel.pull(range(1, 20));
    await drawnList();
    expect(kept()?.moved ?? false).toBe(false);

    act(() => { expect(restoreViewRow(list(), 15, () => true, () => undefined)).toBe(true); });
    expect(kept()).toMatchObject({ moved: true, place: { key: '15' } });
  });

  // The user's row is stored while pages are still arriving, before the browser springs back.
  it('a_bounce_past_an_end_is_not_a_place', async () => {
    await waiting();
    scroll(-20);
    expect(kept()?.place).toMatchObject({ index: 0, offset: 0 });

    scroll(end(20));
    const atEnd = kept()?.place;
    scroll(end(20) + 20);
    expect(kept()?.place).toEqual(atEnd);
  });
});

const ACTS: [act: string, run: (panel: Panel) => void][] = [
  ['scroll', () => scroll(2 * ROW)],
  ['key', () => {
    act(() => rows()[0]!.focus());
    fireEvent.keyDown(rows()[0]!, { key: 'End' });
  }],
  ['click', () => fireEvent.click(rows()[2]!)],
  ['selection', (panel) => panel.show({ held: 5 })],
];

describe('a list nobody moved, after a new session', () => {
  const rowsAbove = () => range(101, 105).concat(range(1, 40));

  it.each(['with the old rows still drawn', 'after nothing was drawn'])('starts_at_the_top (%s)', async (when) => {
    const panel = mount();
    await panel.pull(range(1, 40));
    await drawnList();
    const before = list();

    panel.show({ connected: false });
    panel.show({ connected: true, session: 2, resultId: '20', cleared: when === 'after nothing was drawn' });
    panel.show({ cleared: false });
    await panel.pull(rowsAbove());
    await waitFor(() => expect(screen.getByTestId('view-list')).not.toBe(before));

    expect(list().scrollTop).toBe(0);
  });

  it('starts_at_the_top_though_the_old_draw_wrote_since', async () => {
    // The held row, revealed at the end, is not selected again in the new session.
    const panel = mount({ held: 40 });
    await panel.pull(range(1, 40));
    await drawnList();
    expect(list().scrollTop).toBe(end(40));
    const before = list();

    panel.show({ connected: false, held: undefined });
    panel.show({ connected: true, session: 2, resultId: '20' });
    // The old list is still on screen: a taller window moves it, and it records that.
    resize(HEIGHT + ROW);
    await panel.pull(rowsAbove());
    await waitFor(() => expect(list()).not.toBe(before));

    expect(list().scrollTop).toBe(0);
  });

  it('reveals_the_held_row_from_the_top', async () => {
    const panel = mount({ held: 15 });
    await panel.pull(range(1, 40));
    await drawnList();
    const before = list();

    panel.show({ connected: false });
    panel.show({ connected: true, session: 2, resultId: '20', resent: true });
    await panel.pull(rowsAbove());
    await waitFor(() => expect(list()).not.toBe(before));

    // Just far enough down to show it, as a new list does.
    expect(offsetOf(15)).toBe(HEIGHT - ROW);
  });

  it('keeps_its_first_row_after_a_reconnect_to_the_same_session', async () => {
    const panel = mount();
    await panel.pull(range(1, 40));
    await drawnList();
    const before = list();

    panel.show({ connected: false });
    panel.show({ connected: true, resultId: '20' });
    await panel.pull(rowsAbove());
    await waitFor(() => expect(list()).not.toBe(before));

    expect(offsetOf(1)).toBe(0);
  });
});

describe('the user and the selection', () => {
  it.each(ACTS)('the_user_wins_after_%s', async (_, run) => {
    const panel = await waiting();
    run(panel);
    const top = list().scrollTop;
    const place = kept()?.place;
    expect(place?.key).not.toBe('30');

    await panel.pull(range(21, 60));
    expect(list().scrollTop).toBe(top);
    expect(keptKey()).toBe(place?.key);
  });

  it.each(['Enter', 'Escape'])('a_row_key_that_moves_nothing_counts (%s)', async (key) => {
    const panel = mount();
    await panel.pull(range(1, 20));
    await drawnList();
    expect(kept()?.moved ?? false).toBe(false);
    act(() => rows()[0]!.focus());
    fireEvent.keyDown(rows()[0]!, { key });
    expect(kept()?.moved).toBe(true);
  });

  it('a_scroll_read_before_its_event_is_the_users', async () => {
    const panel = await waiting();
    list().scrollTop = 2 * ROW;
    await panel.pull(range(21, 60));
    fireEvent.scroll(list());
    expect(list().scrollTop).toBe(2 * ROW);
    expect(keptKey()).toBe('3');
  });

  it('a_restore_moves_no_focus_and_sends_no_selection', async () => {
    await left(10);
    const elsewhere = document.body.appendChild(document.createElement('button'));
    elsewhere.focus();
    const back = mount({ held: 2 });
    await back.pull(range(1, 20));
    await drawnList();
    expect(offsetOf(11)).toBe(-10);
    expect(document.activeElement).toBe(elsewhere);
    // The panel's own note of the newer result is the only request.
    expect(back.requestSelection.mock.calls.flat()).toEqual([expect.objectContaining({ reason: 'refresh' })]);
    elsewhere.remove();
  });

  it('the_place_wins_over_the_held_row', async () => {
    await left(10);
    const back = mount({ held: 2 });
    await back.pull(range(1, 20));
    await drawnList();
    expect(offsetOf(11)).toBe(-10);
    back.unmount();
    forgetPanelView(HOST, SPACE, PANEL);

    // Still waiting for its row, with the held row loaded: at the first height, and as a page
    // arrives that doesn't bring it.
    await left(49, [range(1, 20), range(21, 40), range(41, 60)]);
    const waits = mount({ later: ['11', '12'], held: 15 });
    await waits.pull(range(1, 20), 'c2');
    await drawnList();
    expect(list().scrollTop).toBe(0);
    await waits.pull(range(21, 40), 'c3');
    expect(list().scrollTop).toBe(0);
    await waits.pull(range(41, 60));
    expect(offsetOf(50)).toBe(-10);
  });

  it('a_resent_selection_does_not_scroll', async () => {
    const panel = await waiting();
    panel.show({ held: 2, resent: true });
    expect(list().scrollTop).toBe(0);
    await panel.pull(range(21, 60));
    expect(offsetOf(30)).toBe(-10);
    panel.unmount();

    // Back already, and nothing else changes as the value arrives.
    const back = mount({ later: ['11'] });
    await back.pull(range(1, 20), 'c2');
    await back.pull(range(21, 60));
    await drawnList();
    back.show({ held: 2, resent: true });
    expect(offsetOf(30)).toBe(-10);
    // The same value again is no new selection.
    back.show({ held: 2, resent: false });
    expect(offsetOf(30)).toBe(-10);
  });

  it('a_later_selection_reveals', async () => {
    await left(10);
    const back = mount();
    await back.pull(range(1, 20));
    await drawnList();
    back.show({ held: 2 });
    expect(inView(2)).toBe(true);
    expect(keptKey()).toBe('2');
  });

  it('a_new_selection_is_revealed_when_its_page_arrives', async () => {
    await left(4, [range(1, 20), range(21, 60)]);
    const back = mount({ later: ['11'] });
    await back.pull(range(1, 20), 'c2');
    await drawnList();
    back.show({ held: 35 });
    expect(offsetOf(5)).toBe(-10);

    await back.pull(range(21, 60));
    expect(inView(35)).toBe(true);
    expect(keptKey()).toBe('35');
  });

  it('a_newer_draw_forgets_a_selection_not_revealed_yet', async () => {
    await left(4, [range(1, 20), range(21, 60)]);
    const back = mount({ later: ['11'] });
    await back.pull(range(1, 20), 'c2');
    await drawnList();
    back.show({ held: 35 });
    const old = list();

    back.show({ resultId: '20', later: ['21'] });
    // The older draw's later page, and then the newer draw.
    await back.pull(range(61, 62));
    await back.pull(range(1, 20), 'c2');
    await back.pull(range(21, 60));
    await waitFor(() => expect(list()).not.toBe(old));
    expect(offsetOf(5)).toBe(-10);
    expect(keptKey()).toBe('5');
  });

  it('an_untouched_panel_reveals_the_held_row', async () => {
    const panel = mount({ held: 15 });
    await panel.pull(range(1, 20));
    await drawnList();
    expect(inView(15)).toBe(true);
  });

  it.each(['first load', 'Load more'])('a_first_scroll_while_a_page_arrives_reveals_as_today (%s)', async (when) => {
    const panel = mount({ held: 35, later: when === 'first load' ? ['11'] : [] });
    await panel.pull(range(1, 20), 'c2');
    await drawnList();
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
    const panel = mount();
    await panel.pull(range(1, 20));
    await drawnList();
    scroll(2 * ROW);
    panel.show({ held: 15, resent: true });
    expect(inView(15)).toBe(true);
  });
});

describe('an unpaged list', () => {
  it.each(['as first drawn', 'once it came back'])('an_unpaged_list_keeps_its_position_on_a_newer_draw (%s)', async (when) => {
    let panel = mount({}, UNPAGED_KIND);
    await panel.pull(range(1, 40));
    await drawnList();
    readFrom(10);
    if (when === 'once it came back') {
      panel.unmount();
      panel = mount({}, UNPAGED_KIND);
      await panel.pull(range(1, 40));
      await drawnList();
      expect(offsetOf(11)).toBe(-10);
    }
    const before = list();

    panel.show({ resultId: '20' });
    await panel.pull(range(1, 40));
    await waitFor(() => expect(list()).not.toBe(before));

    expect(offsetOf(11)).toBe(-10);
    expect(kept()?.place).toMatchObject({ key: null, index: 10, offset: -10 });
  });

  it('one_nobody_moved_starts_a_newer_draw_as_a_new_one', async () => {
    const panel = mount({ held: 30 }, UNPAGED_KIND);
    await panel.pull(range(1, 20));
    const before = await drawnList();
    expect(before.scrollTop).toBe(0);
    panel.show({ resultId: '20' });
    await panel.pull(range(1, 40));
    await waitFor(() => expect(list()).not.toBe(before));
    expect(inView(30)).toBe(true);
  });
});

describe('a list read at the very top shows the newest rows when it comes back', () => {
  const newest = [...range(101, 103), ...range(1, 40)];
  const KINDS = [{ list: 'paged', kind: PAGED_KIND }, { list: 'unpaged', kind: UNPAGED_KIND }];

  /** Read at the very top, having scrolled away and back. */
  async function atTop(kind: JsonObject, first: Shown = {}) {
    const panel = mount(first, kind);
    await panel.pull(range(1, 40));
    await drawnList();
    readFrom(12);
    scroll(0);
    return panel;
  }

  it.each(KINDS)('a_list_at_the_very_top_returns_to_the_top ($list)', async ({ kind }) => {
    (await atTop(kind)).unmount();
    const back = mount({}, kind);
    await back.pull(newest);
    await drawnList();
    expect(list().scrollTop).toBe(0);
    expect(offsetOf(101)).toBe(0);
  });

  it.each(KINDS)('a_list_at_the_very_top_returns_to_the_top_after_a_new_session ($list)', async ({ kind }) => {
    const panel = await atTop(kind);
    const before = list();
    panel.show({ connected: false });
    panel.show({ connected: true, session: 2, resultId: '20' });
    await panel.pull(newest);
    await waitFor(() => expect(list()).not.toBe(before));
    expect(list().scrollTop).toBe(0);
    expect(offsetOf(101)).toBe(0);
  });

  it('a_list_at_the_top_keeps_its_row_on_a_refresh_in_place', async () => {
    const panel = await atTop(PAGED_KIND);
    const before = list();
    panel.show({ resultId: '20' });
    await panel.pull(newest);
    await waitFor(() => expect(list()).not.toBe(before));
    expect(offsetOf(1)).toBe(0);
  });

  it('a_list_returned_to_the_top_stays_there_on_the_next_return', async () => {
    (await atTop(PAGED_KIND)).unmount();
    const second = mount();
    await second.pull(newest);
    await drawnList();
    second.unmount();
    const third = mount();
    await third.pull([201, ...newest]);
    await drawnList();
    expect(list().scrollTop).toBe(0);
    expect(offsetOf(201)).toBe(0);
  });
});

describe('a list at the very top through a refresh in place', () => {
  it('a_new_selection_revealed_after_the_refresh_is_where_the_panel_is_left', async () => {
    const panel = mount();
    await panel.pull(range(1, 40));
    await drawnList();
    readFrom(12);
    scroll(0);
    const before = list();
    panel.show({ resultId: '20' });
    await panel.pull([101, ...range(1, 40)]);
    await waitFor(() => expect(list()).not.toBe(before));
    panel.show({ held: 30 });
    expect(inView(30)).toBe(true);
    const top = list().scrollTop;
    panel.unmount();

    const back = mount();
    await back.pull([101, ...range(1, 40)]);
    await drawnList();
    expect(list().scrollTop).toBe(top);
  });
});

describe('a list at the very top and a selection a later page brings', () => {
  /** At the very top, a row of a page not loaded yet is selected, and then the page arrives. */
  async function selected(resent: boolean) {
    const panel = mount({ storedView: null });
    await panel.pull(range(1, 20), 'c2');
    await drawnList();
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
    const back = mount({ storedView });
    await back.pull([101, ...range(1, 40)]);
    await drawnList();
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
    expect(list().scrollTop).toBe(0);
  });
});

describe('a list shown larger in between', () => {
  it('a_larger_size_in_between_keeps_the_place_of_a_row_without_a_key', async () => {
    /** A new mount of the panel, at this height. */
    const shownAt = async (height: number) => {
      box.dimensions.height = height;
      const panel = mount({}, UNPAGED_KIND);
      await panel.pull(range(1, 40));
      await drawnList();
      return panel;
    };
    const panel = await shownAt(HEIGHT);
    readFrom(35);
    panel.unmount();

    (await shownAt(5 * HEIGHT)).unmount();
    await shownAt(HEIGHT);
    expect(offsetOf(36)).toBe(-10);
    expect(kept()?.place).toMatchObject({ key: null, index: 35, offset: -10 });
  });
});

describe('a table in the rows of a snapshot', () => {
  it('is another one once the next page puts another record in its row', async () => {
    const kind: JsonObject = {
      record: { type: 'object', properties: {
        id: { type: 'integer' },
        entries: { type: 'array', items: { type: 'object', properties: { name: { type: 'string' } } } },
      } },
      paging: { mode: 'snapshot', key: '/id' },
      view: { node: 'list', item: { node: 'table', items: '/entries',
        columns: [{ label: 'Name', cell: { node: 'text', value: '/name' }, sort: '/name' }] } },
    };
    const page = (numbers: readonly number[]) =>
      numbers.map((id) => ({ id, entries: [{ name: `${id} one` }, { name: `${id} two` }] }));
    const boxes = () => screen.getAllByRole<HTMLInputElement>('searchbox', { name: 'Filter rows' });
    const type = (at: number, value: string) => fireEvent.input(boxes()[at]!, { target: { value } });
    const queryOf = (id: number) => new PanelSites(HOST, SPACE, PANEL, () => undefined)
      .site(KIND_HASH, `/items/${JSON.stringify(String(id))}/item`).read()?.query;
    const { port, show } = mount({}, kind);
    const answer = async (at: number, numbers: readonly number[], cursor: string | null) => {
      await waitFor(() => expect(port.resultSends.length).toBeGreaterThan(at));
      const send = port.resultSends[at]!;
      await act(async () => send.resolve(pageContent(send.resultId, page(numbers), cursor)));
    };
    await answer(0, [1, 2], 'c2');
    await act(async () => port.kindSends[0]!.resolve(kind));
    await waitFor(() => expect(boxes()).toHaveLength(2));
    const drawn = list();
    type(0, 'one');
    expect(queryOf(1)).toBe('one');

    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    await act(async () => port.pageRequests[0]!.resolve({ outcome: 'published', resultId: '11' as DecimalU64 }));
    show({ later: ['11'] });
    await answer(1, [3, 2], null);
    // The same list, its first row now another record's.
    expect(list()).toBe(drawn);
    await waitFor(() => expect(screen.queryByText('3 two')).not.toBeNull());
    expect(boxes().map((each) => each.value)).toEqual(['', '']);
    type(0, 'two');
    expect([queryOf(1), queryOf(3)]).toEqual(['one', 'two']);
  });
});
