import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { PanelRequestError, type PanelEntry } from '../../src/model/panels';
import { emptySite } from '../../src/model/panelView';
import type { JsonObject } from '../../src/model/records';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import { forgetPanelView, forgetPopupDiffs, PanelSites, PopupSites } from '../../src/panels/panelViewMemory';
import type { DiffCard } from '../../src/renderers/view/diffComments';
import { RecordsModal } from '../../src/shell/RecordsModal';
import { KIND_HASH, PANEL, SPACE, pageContent, pagedAnnouncement, pagedSummary } from '../fixtures/paging';
import { reviewed, thread, unplaced } from '../support/reviewThreads';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { diffBox, geometry } from '../support/viewGeometry';

const HOST = 'host-1' as HostId;
const KIND: JsonObject = {
  record: { type: 'object', properties: { path: { type: 'string' }, patch: { type: 'string' } } },
  paging: { mode: 'append', key: '/path' },
  view: { node: 'list', item: { node: 'diff', patch: '/patch', path: '/path' } },
};

const patch = (lines: number, id: string) => [`index ${id} 100644`, `@@ -1,${lines} +1,${lines} @@`,
  ...Array.from({ length: lines }, (_, i) => ` line ${i + 1}`), ''].join('\n');
const file = (index: number, id = 'a1a1a1a..b1b1b1b') => ({ path: `src/file-${index}.ts`, patch: patch(100, id) });
const range = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => file(from + i));

const lineHeight = (row: HTMLElement) => (row.closest('[data-wrap]') === null ? 18 : 36);

function laidOut(row: HTMLElement): number {
  const last = row.querySelector('.combine-view__diff-lines')?.lastElementChild as HTMLElement | null | undefined;
  const box = last == null ? null : diffBox(last, lineHeight);
  return box === null ? 28 : box.top + box.height;
}

let sized: ReturnType<typeof geometry>;
beforeEach(() => {
  sized = geometry({
    width: 640, height: 600, clamp: true, line: lineHeight, size: (_index, row) => laidOut(row),
  });
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  forgetPanelView(HOST, SPACE, PANEL);
  forgetPopupDiffs();
});

interface Shown {
  resultId?: string;
  later?: string[];
  storedView?: unknown;
}

const inTile = (props: DataPanelProps) => <DataPanel {...props} />;
function mount(first: Shown = {}, kind = KIND, more: Partial<DataPanelProps> = {}, drawn = inTile) {
  const port = new MemoryPanelPort();
  let saved: unknown;
  // Null is a stored state with no entry; undefined is one not read yet.
  let shown: Shown = { resultId: '10', later: [], storedView: null, ...first };
  const props = (): DataPanelProps => {
    const { resultId = '10', later = [], storedView } = shown;
    const summary = pagedSummary(resultId, later);
    const entry: PanelEntry = { kind: 'listed', summary: {
      ...summary, plugin: { ...summary.plugin!, announcement: pagedAnnouncement(resultId, later) },
    } };
    return {
      hostId: HOST, space: SPACE, panelId: PANEL, focused: false, session: 1, connected: true, port, entry, storedView,
      onPanelView: (value) => { saved = value; },
      ...more,
    };
  };
  const rendered = render(drawn(props()));
  let results = 0;
  let kinds = 0;

  return {
    unmount: () => rendered.unmount(),
    saved: () => saved as { sites: Record<string, { diff?: unknown; place?: { line?: unknown } }> } | undefined,
    show(next: Shown) {
      shown = { ...shown, ...next };
      rendered.rerender(drawn(props()));
    },
    async pull(records: JsonObject[], cursor: string | null = null) {
      await waitFor(() => expect(port.resultSends.length).toBeGreaterThan(results));
      const send = port.resultSends[results]!;
      results += 1;
      await act(async () => send.resolve(pageContent(send.resultId, records, cursor)));
      while (port.kindSends.length > kinds) {
        const pending = port.kindSends[kinds]!;
        kinds += 1;
        await act(async () => pending.resolve(kind));
      }
      settle();
    },
    async fail() {
      await waitFor(() => expect(port.resultSends.length).toBeGreaterThan(results));
      const send = port.resultSends[results]!;
      results += 1;
      await act(async () => send.reject(new PanelRequestError('result_gone', 'gone')));
    },
  };
}

/** What the panel holds for the list, as a new mount of it would read it. */
const kept = () => new PanelSites(HOST, SPACE, PANEL, () => undefined).site(KIND_HASH, '').read()!;

function settle() {
  for (let pass = 0; pass < 3; pass += 1) sized.notify();
}

const viewport = () => screen.getByTestId<HTMLDivElement>('view-list');
const row = (index: number) =>
  viewport().querySelector<HTMLLIElement>(`:scope > ul > li[data-view-index="${index}"]`)!;
const rowNamed = (index: number) => [...viewport().querySelectorAll<HTMLLIElement>(':scope > ul > li')]
  .find((item) => item.getAttribute('aria-label')!.startsWith(`src/file-${index}.ts`))!;
const header = (index: number) => rowNamed(index).querySelector<HTMLButtonElement>('h3 > button')!;
const expanded = (index: number) => header(index).getAttribute('aria-expanded');
const lineAt = (index: number, n: number) =>
  row(index)?.querySelector<HTMLElement>(`.combine-view__diff-row[data-new-line="${n}"]`) ?? null;
const wrapped = () => screen.getByRole('button', { name: 'Wrap long lines' }).getAttribute('aria-pressed');

function scroll(to: number) {
  viewport().scrollTop = to;
  fireEvent.scroll(viewport());
}

/** Puts line `n` of the row's file just under its stuck header. */
function read(index: number, n: number) {
  for (let pass = 0; pass < 3; pass += 1) {
    const element = lineAt(index, n);
    scroll(element === null
      ? parseFloat(row(index).style.top) + n * 18
      : viewport().scrollTop + element.getBoundingClientRect().top - 28);
    settle();
  }
  expect(lineAt(index, n)!.getBoundingClientRect().top).toBe(28);
}

const offsetOf = (index: number, n: number) => lineAt(index, n)?.getBoundingClientRect().top;

const press = (name: string) => {
  fireEvent.click(screen.getByRole('button', { name }));
  settle();
};
const toggle = (index: number) => {
  fireEvent.click(header(index));
  settle();
};

it('8: keeps wrap stored through the scrolling after it', async () => {
  const panel = mount();
  await panel.pull(range(0, 5));
  press('Wrap long lines');
  read(2, 40);
  scroll(viewport().scrollTop + 36);
  expect(kept().diff).toEqual({ wrap: true });
  expect(kept().place!.line).toMatchObject({ n: 41, side: 'new', id: 'a1a1a1a..b1b1b1b' });
  panel.unmount();
  expect(panel.saved()!.sites['']!.diff).toEqual({ wrap: true });
});

it('9b: keeps a small file\'s fold through a refresh', async () => {
  const panel = mount();
  await panel.pull(range(0, 3));
  toggle(1);
  toggle(1);
  toggle(0);
  expect(kept().diff).toEqual({ folds: [['src/file-0.ts', 0]] });
  panel.show({ resultId: '20' });
  await panel.pull(range(0, 3));
  expect([expanded(0), expanded(1)]).toEqual(['false', 'true']);
});

it('14: folds files loaded after fold all, and keeps the one opened since across a restart', async () => {
  const panel = mount({ later: ['11'] });
  await panel.pull(range(0, 2), 'c2');
  press('Fold all files');
  await panel.pull(range(3, 5));
  expect([expanded(0), expanded(4)]).toEqual(['false', 'false']);
  toggle(4);
  panel.unmount();
  const stored = panel.saved()!;
  expect(stored.sites['']!.diff).toEqual({ all: 'folded', folds: [['src/file-4.ts', 1]] });
  forgetPanelView(HOST, SPACE, PANEL);

  const back = mount({ later: ['11'], storedView: stored });
  await back.pull(range(0, 2), 'c2');
  await back.pull(range(3, 5));
  expect([0, 3, 4, 5].map(expanded)).toEqual(['false', 'false', 'true', 'false']);
});

it.each([
  ['23: keeps the line when a refresh brings the same diff', 'a1a1a1a..b1b1b1b', 28],
  ['24: goes to the top of the file when a refresh brings another diff', 'a1a1a1a..c2c2c2c', undefined],
])('%s', async (_name, id, offset) => {
  const panel = mount();
  await panel.pull(range(0, 5));
  read(2, 40);
  panel.show({ resultId: '20' });
  await panel.pull([file(9), ...range(0, 1), file(2, id), ...range(3, 5)]);
  if (offset === undefined) {
    expect(viewport().scrollTop).toBe(parseFloat(row(3).style.top));
  } else {
    expect(offsetOf(3, 40)).toBe(offset);
  }
});

/** A panel with wrap on, one file folded, read at line 40 of the third file. */
async function readAndLeft() {
  const panel = mount();
  await panel.pull(range(0, 5));
  press('Wrap long lines');
  toggle(0);
  read(2, 40);
  panel.unmount();
  return panel.saved()!;
}

function expectBack() {
  expect(wrapped()).toBe('true');
  expect(expanded(0)).toBe('false');
  expect(offsetOf(2, 40)).toBe(28);
  // The file being read is the active row, and nothing took the focus.
  expect(row(2).tabIndex).toBe(0);
  expect(document.activeElement).toBe(document.body);
}

it('27: brings back the line, wrap and folds after a tab or space switch', async () => {
  await readAndLeft();
  const back = mount();
  await back.pull(range(0, 5));
  expectBack();
});

it('27: brings them back after a restart', async () => {
  const stored = await readAndLeft();
  forgetPanelView(HOST, SPACE, PANEL);
  const back = mount({ storedView: stored });
  await back.pull(range(0, 5));
  expectBack();
});

it('27: brings them back when the stored state arrives after the panel is drawn', async () => {
  const stored = await readAndLeft();
  forgetPanelView(HOST, SPACE, PANEL);
  const back = mount({ storedView: undefined });
  await back.pull(range(0, 5));
  expect(wrapped()).toBe('false');
  back.show({ storedView: stored });
  settle();
  expectBack();
});

it('27: starts a restored file at its top when its diff is another one by then', async () => {
  const stored = await readAndLeft();
  forgetPanelView(HOST, SPACE, PANEL);
  const back = mount({ storedView: stored });
  await back.pull([...range(0, 1), file(2, 'a1a1a1a..c2c2c2c'), ...range(3, 5)]);
  expect(viewport().scrollTop).toBe(parseFloat(row(2).style.top));
});

it('40: folds, wraps and scrolls greyed content after a failed refresh', async () => {
  const panel = mount();
  await panel.pull(range(0, 5));
  panel.show({ resultId: '20' });
  await panel.fail();
  settle();
  act(() => row(0).focus());
  fireEvent.keyDown(row(0), { key: 'ArrowLeft' });
  settle();
  expect(expanded(0)).toBe('false');
  press('Wrap long lines');
  expect(wrapped()).toBe('true');
  read(2, 40);
  expect(kept().place!.line).toMatchObject({ n: 40 });
});

const control = (index: number) => rowNamed(index).querySelector<HTMLButtonElement>('h3 > button[aria-pressed]')!;
const viewed = (index: number) => control(index).getAttribute('aria-pressed') === 'true';
const mark = (index: number) => {
  fireEvent.click(control(index));
  settle();
};

it('13: brings the marks back when the panel shows another pull request and then the first again', async () => {
  const panel = mount();
  await panel.pull(range(0, 3));
  mark(1);
  panel.show({ resultId: '20' });
  await panel.pull(range(6, 8));
  expect([6, 7].map(viewed)).toEqual([false, false]);
  mark(6);
  panel.show({ resultId: '30' });
  await panel.pull(range(0, 3));
  expect([0, 1].map(viewed)).toEqual([false, true]);
  expect([0, 1].map(expanded)).toEqual(['true', 'false']);
});

it('14: brings the marks back after a tab switch, a restart and stored state that arrives late', async () => {
  const panel = mount();
  await panel.pull(range(0, 3));
  mark(1);
  panel.unmount();
  const stored = panel.saved()!;
  expect(stored.sites['']!.diff).toEqual({ viewed: [expect.stringMatching(/^[0-9a-f]{8}$/)] });
  const back = async (first: Shown, late?: Shown) => {
    const again = mount(first);
    await again.pull(range(0, 3));
    if (late !== undefined) {
      expect(viewed(1)).toBe(false);
      again.show(late);
      settle();
    }
    expect([0, 1].map(viewed)).toEqual([false, true]);
    expect([0, 1].map(expanded)).toEqual(['true', 'false']);
    again.unmount();
    forgetPanelView(HOST, SPACE, PANEL);
  };
  await back({});
  await back({ storedView: stored });
  await back({ storedView: undefined }, { storedView: stored });
});

const treeRow = (index: number) => screen.queryAllByRole('treeitem')
  .find((node) => node.getAttribute('aria-label')!.startsWith(`file-${index}.ts`));
const currentNames = () => screen.getAllByRole('treeitem').filter((node) => node.hasAttribute('aria-current'))
  .map((node) => node.getAttribute('aria-label'));
const choose = (index: number) => {
  fireEvent.click(treeRow(index)!);
  settle();
};
const short = (index: number) => ({ path: `src/file-${index}.ts`, patch: patch(5, 'a1a1a1a..b1b1b1b') });

it.each([
  { box: 900, before: null, after: 'shown' }, { box: 1_200, before: 'shown', after: null },
])('29: brings the tree back as it was left after a restart, at $box px', async ({ box, before, after }) => {
  sized.dimensions.box = box;
  const panel = mount();
  await panel.pull(range(0, 3));
  expect(treeRow(0) === undefined ? null : 'shown').toBe(before);
  press('Changed files');
  expect(treeRow(0) === undefined ? null : 'shown').toBe(after);
  panel.unmount();
  const stored = panel.saved()!;
  expect(stored.sites['']!.diff).toEqual({ tree: after ?? 'hidden' });
  for (const first of [{ storedView: stored }, { storedView: undefined }]) {
    forgetPanelView(HOST, SPACE, PANEL);
    const back = mount(first);
    await back.pull(range(0, 3));
    back.show({ storedView: stored });
    settle();
    expect(treeRow(0) === undefined ? null : 'shown').toBe(after);
    back.unmount();
  }
});

it.each([
  ['an unloaded page', false], ['a page still arriving', true],
])('32: shows the file chosen while the list is returning to one on %s, and stays there', async (_name, arriving) => {
  sized.dimensions.box = 1_200;
  const panel = mount({ later: ['11'] });
  await panel.pull(range(0, 2), 'c2');
  await panel.pull(range(3, 5));
  read(4, 40);
  panel.unmount();
  // Its page isn't here: the list waits for it, at the top.
  const back = mount({ later: arriving ? ['11'] : [] });
  // While a page arrives, even a file too short to reach the top yet is the one kept.
  await back.pull([...range(0, 1), arriving ? short(2) : file(2)], 'c2');
  expect(viewport().scrollTop).toBe(0);
  choose(2);
  expect(currentNames()).toEqual(['file-2.ts']);
  expect(kept().place).toMatchObject({ key: JSON.stringify('src/file-2.ts'), offset: 0 });
  back.show({ later: ['11'] });
  await back.pull(range(3, 5));
  expect(treeRow(5)).toBeDefined();
  expect(currentNames()).toEqual(['file-2.ts']);
  expect(rowNamed(2).getBoundingClientRect().top).toBe(0);
});

it('33: comes back at the file chosen in the tree, after a tab switch and a restart', async () => {
  sized.dimensions.box = 1_200;
  const records = [...range(0, 4), short(5)];
  for (const [index, top] of [[3, true], [5, false]] as const) {
    const panel = mount();
    await panel.pull(records);
    choose(index);
    panel.unmount();
    const stored = panel.saved()!;
    for (const restart of [false, true]) {
      if (restart) forgetPanelView(HOST, SPACE, PANEL);
      const back = mount({ storedView: restart ? stored : null });
      await back.pull(records);
      expect(currentNames(), `file ${index}, restart ${restart}`).toEqual([`file-${index}.ts`]);
      if (top) expect(rowNamed(index).getBoundingClientRect().top).toBe(0);
      expect(rowNamed(index).tabIndex).toBe(0);
      back.unmount();
    }
    forgetPanelView(HOST, SPACE, PANEL);
  }
});

const focused = () => document.activeElement as HTMLElement;
const focus = (element: HTMLElement) => act(() => element.focus());

/** Another result, with a file added before the others. */
async function refresh(panel: ReturnType<typeof mount>, resultId: string, records: JsonObject[]) {
  panel.show({ resultId });
  await panel.pull(records);
}

it('42: keeps the focus on the file, or on what is in it, through a refresh', async () => {
  const panel = mount();
  await panel.pull(range(0, 5));
  focus(row(1));
  await refresh(panel, '20', [file(9), ...range(0, 5)]);
  expect(focused()).toBe(rowNamed(1));
  expect(rowNamed(1).tabIndex).toBe(0);
  focus(rowNamed(1).querySelector<HTMLElement>('[role="region"]')!);
  await refresh(panel, '30', range(0, 5));
  expect(focused()).toBe(rowNamed(1).querySelector('[role="region"]'));
});

it.each([0, 1])('42: keeps the focus on its line of file %i through a refresh, in sight or not, and scrolls nothing', async (at) => {
  const panel = mount();
  await panel.pull(range(0, 12));
  read(at, 40);
  focus(lineAt(at, 45)!);
  await refresh(panel, '20', range(0, 12));
  expect(focused()).toBe(lineAt(at, 45));
  expect(offsetOf(at, 40)).toBe(28);
  // Read on, far from the focused line.
  read(8, 30);
  expect(focused()).toBe(lineAt(at, 45));
  await refresh(panel, '30', range(0, 12));
  expect(focused()).toBe(lineAt(at, 45));
  expect(offsetOf(8, 30)).toBe(28);
  expect(rowNamed(at).tabIndex).toBe(0);
  fireEvent.keyDown(focused(), { key: 'ArrowDown' });
  settle();
  expect(focused()).toBe(lineAt(at, 46));
});

it.each([
  ['the file whose lines changed', [file(0), file(1, 'a1a1a1a..c2c2c2c'), file(2)], 'src/file-1.ts'],
  ['a file still there when its own is gone', [file(0), file(2)], 'src/file-'],
])('42: puts the focus on %s after a refresh', async (_name, records, label) => {
  const panel = mount();
  await panel.pull(range(0, 2));
  read(1, 5);
  focus(lineAt(1, 5)!);
  await refresh(panel, '20', records);
  expect(focused().matches('li')).toBe(true);
  expect(focused().getAttribute('aria-label')).toContain(label);
});

it('42: keeps the focus on a file of a later page', async () => {
  const panel = mount({ later: ['11'] });
  await panel.pull(range(0, 2), 'c2');
  await panel.pull(range(3, 5));
  focus(rowNamed(4));
  panel.show({ resultId: '20', later: ['21'] });
  await panel.pull(range(0, 2), 'c3');
  await panel.pull(range(3, 5));
  expect(focused()).toBe(rowNamed(4));
});

it('42: takes no focus the list did not have, nor any after the panel was away', async () => {
  const field = document.body.appendChild(document.createElement('input'));
  const panel = mount();
  await panel.pull(range(0, 5));
  await refresh(panel, '20', range(0, 5));
  expect(focused()).toBe(document.body);
  focus(field);
  await refresh(panel, '30', range(0, 5));
  expect(focused()).toBe(field);
  focus(row(1));
  panel.unmount();
  const back = mount({ resultId: '30' });
  await back.pull(range(0, 5));
  expect(focused()).toBe(document.body);
  field.remove();
});

it('42: keeps the focus on its row of the tree through a refresh', async () => {
  sized.dimensions.box = 1_200;
  const panel = mount();
  await panel.pull(range(0, 5));
  focus(treeRow(3)!);
  await refresh(panel, '20', [file(9), ...range(0, 5)]);
  expect(focused()).toBe(treeRow(3));
});

it('42: gives the focus of a tree that is gone to the file being read, far down the list', async () => {
  sized.dimensions.box = 1_200;
  const panel = mount();
  await panel.pull(range(0, 30));
  choose(20);
  read(20, 40);
  focus(treeRow(20)!);
  // Too narrow for the tree by the time the newer draw measures it.
  sized.dimensions.box = 700;
  await refresh(panel, '20', range(0, 30));
  expect(screen.queryAllByRole('treeitem')).toEqual([]);
  expect(focused()).toBe(rowNamed(20));
});

it('38: takes the threads away when a refresh has none, and keeps the user’s own comments and marks', async () => {
  const kind = { ...KIND, view: { node: 'list', item: { node: 'diff', patch: '/patch', path: '/path', threads: '/threads' } } };
  const card: DiffCard = {
    id: '1' as DecimalU64, text: 'Mine.', label: 'Not sent', said: null, note: null, buttons: [], finished: false, waiting: false,
    anchor: { type: 'diff', path: 'src/file-0.ts', side: 'new', section: 0, start: 3, end: 3, blob: 'b1b1b1b',
      lines: [{ text: 'line 3', changed: false, cut: false }], subject: null, lost: false },
  };
  const panel = mount({}, kind, { privateView: true, popupSites: new PopupSites(), comments: { subject: null, picked: null, pick: () => {}, cards: [card] } });
  const withThreads = [reviewed(file(0), [thread('a', 3), unplaced('b', { outdated: true })], { total: 2, loaded: 2 }), file(1)];
  await panel.pull(withThreads as unknown as JsonObject[]);
  mark(1);
  const drawn = () => [...document.querySelectorAll<HTMLElement>('[data-thread], [data-comment]')].map((each) => each.dataset.thread ?? each.textContent);
  expect(drawn()).toEqual(['b', 'a', expect.stringContaining('Mine.')]);
  panel.show({ resultId: '20' });
  await panel.pull(range(0, 1));
  expect(drawn()).toEqual([expect.stringContaining('Mine.')]);
  expect(screen.queryByRole('button', { name: /^Reviews/ })).toBeNull();
  expect([0, 1].map(viewed)).toEqual([false, true]);
});

const inModal = ({ hostId, space, session, connected, port, entry, storedView, onPanelView }: DataPanelProps) => (
  <RecordsModal hostId={hostId} space={space} panel={(entry as Extract<PanelEntry, { kind: 'listed' }>).summary} waiting={0}
    session={session} connected={connected} port={port as MemoryPanelPort} busy={false} pinBlocked={null} onClose={vi.fn()} onPin={vi.fn()}
    storedView={storedView} {...(onPanelView === undefined ? {} : { onPanelView })} />
);

it.each([['a tile', inTile], ['the records modal', inModal]])('#529: keeps wrap, folds, the tree and the line through a refresh in %s', async (_name, drawn) => {
  sized.dimensions.box = 1_300;
  const panel = mount({}, KIND, {}, drawn);
  await panel.pull(range(0, 5));
  const tree = () => screen.queryByRole('tree', { name: 'Changed files' });
  expect(tree()).not.toBeNull();
  press('Changed files');
  press('Wrap long lines');
  toggle(0);
  read(2, 40);
  const before = viewport();
  await refresh(panel, '20', range(0, 5));
  expect(viewport()).not.toBe(before);
  expect([wrapped(), tree(), offsetOf(2, 40), expanded(0)]).toEqual(['true', null, 28, 'false']);
});

it('#529: brings a paged diff in a popup back to a line of a later page, with the folds there', async () => {
  const popupSites = new PopupSites();
  const panel = mount({ later: ['11'] }, KIND, { privateView: true, popupSites });
  await panel.pull(range(0, 2), 'c2');
  await panel.pull(range(3, 5));
  toggle(3);
  read(4, 40);
  const before = viewport();
  panel.show({ resultId: '20', later: ['21'] });
  await panel.pull(range(0, 2), 'c3');
  await panel.pull(range(3, 5));
  expect(viewport()).not.toBe(before);
  expect([offsetOf(4, 40), expanded(3), expanded(5)]).toEqual([28, 'false', 'true']);
  // Another tab and back draws the first page before the later one.
  panel.unmount();
  const back = mount({ resultId: '20', later: ['21'] }, KIND, { privateView: true, popupSites });
  await back.pull(range(0, 2), 'c3');
  await back.pull(range(3, 5));
  expect([offsetOf(4, 40), expanded(3)]).toEqual([28, 'false']);
});

it('#529: forgets the oldest folds of files that are gone in a list whose rows a snapshot replaces', async () => {
  const popupSites = new PopupSites();
  const old = Array.from({ length: 200 }, (_, i): [string, number] => [`src/file-${i}.ts`, 0]);
  popupSites.panel(HOST, SPACE, PANEL).site(KIND_HASH, '').write({ ...emptySite(), diff: { folds: old } }, null);
  const panel = mount({}, { ...KIND, paging: { mode: 'snapshot', key: '/path' } }, { privateView: true, popupSites });
  await panel.pull([file(300)], 'c1');
  const list = viewport();
  toggle(300);
  const later: string[] = [];
  const next = async (records: JsonObject[]) => {
    later.push(String(11 + later.length));
    panel.show({ later: [...later] });
    await panel.pull(records, `c${later.length + 1}`);
  };
  for (const index of [301, 302]) {
    await next([file(index)]);
    toggle(index);
  }
  await next([file(0), file(1), file(2), file(300)]);
  expect(viewport()).toBe(list);
  expect([0, 1, 2, 300].map(expanded)).toEqual(['true', 'true', 'false', 'false']);
});
