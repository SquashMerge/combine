import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelEntry, PanelResultContent } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
import { showActiveRecord } from '../../src/panels/RecordSheet';
import { file, foldButton, header, layOut, lineAt, settle } from '../support/diffPanel';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const HOST = 'host-1' as HostId;
const HASH = 'a1'.repeat(32);
const TEXT = { node: 'text', value: '/title' };
const LIST = { node: 'list', item: TEXT };
const TABLE = { node: 'table', columns: [
  { label: 'Title', cell: TEXT, sort: '/title' }, { label: 'Size', cell: { node: 'text', value: '/size' }, sort: '/size' },
] };
const DETAIL = { node: 'stack', children: [
  TEXT, { node: 'link', label: '/url', url: '/url' }, { node: 'list', items: '/comments', item: { node: 'text', value: '/body' } },
] };
const DIFFS = { node: 'list', item: { node: 'diff', patch: '/patch', path: '/path' } };

const items = (...ids: number[]): JsonObject[] => ids.map((id) => ({ key: `k${id}`, title: `Item ${id}`, size: 9 - id, hidden: `secret ${id}` }));
const DETAILS: JsonObject = { title: 'One', url: 'https://example.com/', comments: [{ body: 'first' }, { body: 'second' }], extra: 1 };

let sized: ReturnType<typeof layOut>;
let written: string[];
let clipboard: () => Promise<void>;
beforeEach(() => {
  sized = layOut({ width: 700 });
  vi.stubGlobal('navigator', Object.create(navigator, {
    platform: { value: 'MacIntel' }, clipboard: { value: { writeText: (text: string) => { written.push(text); return clipboard(); } } },
  }));
  written = [];
  clipboard = () => Promise.resolve();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  forgetPanelView(HOST, '/work', 'p');
});

interface Options {
  type?: string;
  paging?: boolean;
  props?: Partial<DataPanelProps>;
}

async function mount(view: JsonObject, records: JsonObject[], { type = 'acme/item@1', paging = false, props = {} }: Options = {}) {
  const port = new MemoryPanelPort();
  const openUrlPort = new MemoryOpenUrlPort();
  const entry = (id: string, recordType = type, hash = HASH): PanelEntry => ({
    kind: 'listed',
    summary: {
      id: 'p', title: null, renderer: 'records', revision: '1' as DecimalU64, state: 'validated', error: null, createdBy: null,
      lifetime: 'persistent',
      plugin: {
        reference: 'acme@1/items', kind: { id: 'acme/items', hash }, refresh: { policy: 'manual', intervalSecs: null }, manifestHash: 'm',
        announcement: {
          resultId: id as DecimalU64, generation: '1' as DecimalU64, descriptorHash: 'h', recordType, bytes: 9, records: 1,
          errors: 0, recordsCapped: false, asOfMs: 1, finishedMs: 1, mark: 'current',
        },
      },
    },
  });
  const content = (id: string, list: JsonObject[], recordType = type, hash = HASH): PanelResultContent => ({
    space: '/work', panel: 'p', resultId: id as DecimalU64, descriptorHash: 'h', kindHash: hash,
    descriptor: parseDescriptor({ record_type: recordType })!, result: parseResult({ records: list, page: { next_cursor: null, truncated: false } })!,
    appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
  });
  const element = (over: Partial<DataPanelProps>) => (
    <main>
      <textarea aria-label="Elsewhere" />
      <DataPanel hostId={HOST} space="/work" panelId="p" focused={false} session={1} connected now={() => 0} port={port}
        openUrlPort={openUrlPort} entry={entry('1')} {...props} {...over} />
    </main>
  );
  const drawn = render(element({}));
  await waitFor(() => expect(port.resultSends).toHaveLength(1));
  await act(async () => port.resultSends[0]!.resolve(content('1', records)));
  await waitFor(() => expect(port.kindSends).toHaveLength(1));
  await act(async () => port.kindSends[0]!.resolve({ view, ...(paging ? { paging: { mode: 'snapshot', key: '/id' } } : {}) }));
  await waitFor(() => expect(screen.getByTestId('kind-result-view').dataset.viewPhase).toBe('drawn'));
  settle(sized);
  let id = 1;
  /** A newer result comes. */
  const refresh = async (list: JsonObject[], recordType = type) => {
    id += 1;
    const sends = port.resultSends.length;
    drawn.rerender(element({ entry: entry(String(id), recordType) }));
    await waitFor(() => expect(port.resultSends).toHaveLength(sends + 1));
    await act(async () => port.resultSends.at(-1)!.resolve(content(String(id), list, recordType)));
    settle(sized);
  };
  return { port, openUrlPort, refresh, props: (over: Partial<DataPanelProps>) => drawn.rerender(element(over)), unmount: drawn.unmount };
}

const section = () => document.querySelector<HTMLElement>('.data-panel')!;
const row = (at: string) => section().querySelector<HTMLElement>(`[data-view-at="${at}"]`)!;
const sheet = () => screen.queryByTestId('record-sheet');
/** The value the sheet shows for a field of its record, null when it is closed. */
const shows = (name: string): string | null => {
  const at = [...sheet()?.querySelectorAll('.record-sheet-body dt') ?? []].find((each) => each.textContent === name);
  return at?.nextElementSibling?.textContent ?? null;
};
const press = (key: string, more: KeyboardEventInit = {}, on: Element = document.activeElement!) => fireEvent.keyDown(on, { key, ...more });
const showFields = (on?: Element, more: KeyboardEventInit = {}) => press('i', { metaKey: true, ...more }, on);
const focus = (element: HTMLElement) => act(() => element.focus());
const button = (name: string) => within(sheet()!).getByRole('button', { name });

it('closes with the × of a panel’s tab, after the copy button in the Tab order', async () => {
  await mount(LIST, items(1, 2));
  focus(row('/1'));
  showFields();
  const close = button('Close');
  expect([close.textContent, close.className, close.title]).toEqual(['×', 'popup-close', 'Close']);
  expect(within(sheet()!).getAllByRole('button').slice(0, 2).map((each) => each.textContent)).toEqual(['Copy as JSON', '×']);
});

describe('7, 8, 9: Cmd+I', () => {
  it('shows the row’s record without taking the focus, and closes it again', async () => {
    await mount(LIST, items(1, 2, 3));
    focus(row('/1'));
    expect(showFields()).toBe(false);
    expect([shows('hidden'), sheet()!.getAttribute('aria-label'), document.activeElement]).toEqual(['secret 2', 'Item 2', row('/1')]);
    expect(showFields()).toBe(false);
    expect([sheet(), document.activeElement]).toEqual([null, row('/1')]);
  });

  it('takes the record of a table’s row however it is sorted and filtered', async () => {
    await mount(TABLE, items(1, 2, 3));
    fireEvent.click(screen.getByRole('columnheader', { name: /^Size/ }));
    fireEvent.input(screen.getAllByRole('searchbox')[0] ?? section().querySelector('input')!, { target: { value: 'Item' } });
    const first = [...section().querySelectorAll<HTMLElement>('[data-position="0"]')].at(-1)!;
    expect(first.textContent).toContain('Item 3');
    focus(first);
    showFields();
    expect(shows('hidden')).toBe('secret 3');
  });

  it('takes a file’s header and a line of its diff', async () => {
    await mount(DIFFS, [file(0), file(1)], { type: 'combine/diff@1' });
    showFields(foldButton(1));
    expect([shows('path'), shows('patch')]).toEqual(['src/file-1.ts', '1,011 bytes of text']);
    press('Escape');
    showFields(lineAt(0, 3)!);
    expect(shows('path')).toBe('src/file-0.ts');
  });

  it('shows the only record there is from anywhere in the panel, and of a list inside it', async () => {
    await mount(DETAIL, [DETAILS]);
    showFields(section());
    expect(shows('extra')).toBe('1');
    press('Escape', {}, section());
    showFields(row('/0/comments/1'));
    expect([shows('title'), shows('extra')]).toEqual(['One', '1']);
  });

  it('does nothing beside the rows of a list, in an empty panel and outside the panel', async () => {
    const { refresh } = await mount(LIST, items(1, 2));
    expect(showFields(section())).toBe(true);
    // As from a terminal, a text box or the Tracker's list: none of them is in a data panel.
    expect([showFields(screen.getByLabelText('Elsewhere')), showFields(document.body)]).toEqual([true, true]);
    await refresh([]);
    expect(showFields(section())).toBe(true);
    expect(sheet()).toBeNull();
  });

  it('leaves a text box and a dialog inside the panel alone', async () => {
    await mount(TABLE, items(1));
    const field = section().querySelector('input')!;
    focus(field);
    expect(showFields()).toBe(true);
    showFields(section());
    press('Escape', {}, field);
    expect(sheet()).not.toBeNull();
    const dialog = section().appendChild(document.createElement('div'));
    dialog.setAttribute('role', 'dialog');
    expect([showFields(dialog), press('Escape', {}, dialog)]).toEqual([true, true]);
    dialog.remove();
  });

  it('is Cmd alone and one press, on any keyboard layout, and Ctrl elsewhere', async () => {
    await mount(LIST, items(1, 2));
    focus(row('/0'));
    for (const more of [{ shiftKey: true }, { altKey: true }, { ctrlKey: true }, { metaKey: false, ctrlKey: true }]) {
      expect(showFields(undefined, more)).toBe(true);
    }
    expect([showFields(undefined, { repeat: true }), sheet()]).toEqual([false, null]);
    press('ш', { metaKey: true, code: 'KeyI' });
    expect(sheet()).not.toBeNull();
    press('Escape');
    vi.stubGlobal('navigator', Object.create(navigator, { platform: { value: 'Linux x86_64' } }));
    expect([showFields(), sheet()]).toEqual([true, null]);
    showFields(undefined, { metaKey: false, ctrlKey: true });
    expect(sheet()).not.toBeNull();
  });

  it('is the View’s when the View uses it', async () => {
    await mount({ ...LIST, item: { ...TEXT, on: { key: { 'Meta+i': [{ type: 'copy', value: '/title' }] } } } }, items(1, 2));
    showFields(row('/0').querySelector('.combine-view__text')!);
    expect(sheet()).toBeNull();
  });
});

describe('10: right-click', () => {
  const menu = () => screen.queryByRole('menu');
  const item = (name: string) => within(menu()!).getByRole('menuitem', { name });

  it('on a row offers its fields and its JSON', async () => {
    await mount(LIST, items(1, 2));
    focus(row('/0'));
    expect(fireEvent.contextMenu(row('/1'), { button: 2, clientX: 30, clientY: 40 })).toBe(false);
    expect([document.activeElement, menu()!.style.left, menu()!.style.top]).toEqual([item('Show all fields'), '30px', '40px']);
    press('ArrowDown');
    expect(document.activeElement).toBe(item('Copy as JSON'));
    // What is left of a double click presses nothing.
    fireEvent.click(item('Copy as JSON'), { detail: 2 });
    expect(written).toEqual([]);
    await act(async () => { fireEvent.click(item('Copy as JSON'), { detail: 1 }); });
    expect([written.map((text) => JSON.parse(text)), menu(), document.activeElement]).toEqual([[items(2)[0]], null, row('/1')]);
    fireEvent.contextMenu(row('/1'), { button: 2 });
    fireEvent.click(item('Show all fields'));
    expect([shows('hidden'), menu()]).toEqual(['secret 2', null]);
  });

  it('says why nothing was copied', async () => {
    await mount(LIST, items(1));
    clipboard = () => Promise.reject(new Error('not allowed'));
    fireEvent.contextMenu(row('/0'), { button: 2 });
    await act(async () => { fireEvent.click(item('Copy as JSON')); });
    expect(screen.getByRole('alert').textContent).toBe("Couldn't copy: not allowed");
  });

  it('closes on Escape, a press elsewhere and a scroll, and only it', async () => {
    await mount(LIST, items(1, 2));
    focus(row('/0'));
    showFields();
    for (const leave of [() => press('Escape'), () => fireEvent.pointerDown(document.body), () => fireEvent.scroll(section())]) {
      fireEvent.contextMenu(row('/1'));
      expect(menu()).not.toBeNull();
      leave();
      expect([menu(), sheet() === null]).toEqual([null, false]);
    }
    expect(document.activeElement).toBe(row('/1'));
  });

  it('is the webview’s on a link, selected text and a diff’s code, and beside the rows', async () => {
    const detail = await mount(DETAIL, [DETAILS]);
    for (const at of [section(), section().querySelector('[role="link"]')!]) expect(fireEvent.contextMenu(at)).toBe(true);
    const comment = row('/0/comments/0');
    getSelection()!.selectAllChildren(comment);
    fireEvent.mouseDown(comment, { button: 2 });
    expect(fireEvent.contextMenu(comment)).toBe(true);
    // The webview selects the word under the pointer itself, after the press.
    getSelection()!.removeAllRanges();
    fireEvent.mouseDown(comment, { button: 2 });
    getSelection()!.selectAllChildren(comment);
    expect([fireEvent.contextMenu(comment), getSelection()!.isCollapsed]).toEqual([false, true]);
    detail.unmount();
    forgetPanelView(HOST, '/work', 'p');
    await mount(DIFFS, [file(0)], { type: 'combine/diff@1' });
    const viewed = within(header(0)).getByRole('button', { name: 'Viewed' });
    expect([lineAt(0, 3)!, viewed].map((at) => fireEvent.contextMenu(at))).toEqual([true, true]);
    // The header is a button, and its status and counts are in it.
    expect([foldButton(0).lastElementChild!, header(0)].map((at) => fireEvent.contextMenu(at))).toEqual([false, false]);
  });

  it('is the View’s when the View uses it', async () => {
    await mount({ ...LIST, item: { ...TEXT, on: { context_menu: [{ type: 'copy', value: '/title' }] } } }, items(1));
    fireEvent.contextMenu(row('/0').querySelector('.combine-view__text')!);
    expect(menu()).toBeNull();
  });

  it('a double click is one press, whose second half reaches nothing underneath', async () => {
    await mount(LIST, items(1, 2, 3));
    const clicked = vi.fn();
    section().addEventListener('click', clicked);
    /** The second half lands on what is there once the first has closed the menu or the sheet. */
    const double = async (on: HTMLElement) => {
      await act(async () => { fireEvent.mouseDown(on, { detail: 1 }); fireEvent.click(on, { detail: 1 }); });
      expect(fireEvent.mouseDown(row('/2'), { detail: 2 })).toBe(false);
      fireEvent.click(row('/2'), { detail: 2 });
    };
    fireEvent.contextMenu(row('/1'), { button: 2 });
    await double(item('Show all fields'));
    expect(shows('hidden')).toBe('secret 2');
    await double(button('Close'));
    fireEvent.contextMenu(row('/1'), { button: 2 });
    await double(item('Copy as JSON'));
    expect([sheet(), menu(), clicked.mock.calls.length]).toEqual([null, null, 0]);
    fireEvent.mouseDown(row('/2'), { detail: 1 });
    fireEvent.click(row('/2'), { detail: 1 });
    expect(clicked).toHaveBeenCalledTimes(1);
  });

  it('by key judges the selection as it is then, and opens at the row', async () => {
    await mount(LIST, items(1, 2));
    const at = row('/1');
    focus(at);
    vi.spyOn(at, 'getBoundingClientRect').mockReturnValue(new DOMRect(50, 200, 300, 28));
    const byKey = () => {
      press('F10', { shiftKey: true }, at);
      return fireEvent.contextMenu(at, { button: 0, clientX: 0, clientY: 0 });
    };
    // A press on selected text, whose selection is gone since.
    getSelection()!.selectAllChildren(at);
    fireEvent.mouseDown(at, { button: 2 });
    expect(fireEvent.contextMenu(at, { button: 2 })).toBe(true);
    getSelection()!.removeAllRanges();
    expect([byKey(), menu()!.style.left, menu()!.style.top]).toEqual([false, '78px', '228px']);
    // No click of a mouse is waited for.
    const clicked = vi.fn();
    at.addEventListener('click', clicked);
    press('Escape');
    fireEvent.click(at, { ctrlKey: true });
    expect(clicked).toHaveBeenCalledTimes(1);
    // Text selected by dragging stays, with the webview's menu for it.
    fireEvent.mouseDown(at, { button: 0 });
    getSelection()!.selectAllChildren(at);
    expect([byKey(), menu(), getSelection()!.isCollapsed]).toEqual([true, null, false]);
    // So does it after a right press whose menu something else took.
    getSelection()!.removeAllRanges();
    fireEvent.mouseDown(at, { button: 2 });
    getSelection()!.selectAllChildren(at);
    expect(byKey()).toBe(true);
  });

  it('with Ctrl isn’t a click on the row as well', async () => {
    await mount(LIST, items(1, 2));
    const clicked = vi.fn();
    row('/0').addEventListener('click', clicked);
    fireEvent.contextMenu(row('/0'), { button: 0, ctrlKey: true });
    fireEvent.click(row('/0'), { ctrlKey: true });
    fireEvent.click(row('/0'));
    expect(clicked).toHaveBeenCalledTimes(1);
    // Nor is the menu's own press taken for it, when that click never came.
    fireEvent.contextMenu(row('/0'), { button: 0, ctrlKey: true });
    fireEvent.click(item('Show all fields'));
    expect(shows('hidden')).toBe('secret 1');
  });
});

describe('12: following', () => {
  it('shows the row the user goes to, and the focus stays in the list', async () => {
    await mount(LIST, items(1, 2, 3));
    focus(row('/0'));
    showFields();
    press('ArrowDown');
    expect([shows('hidden'), document.activeElement]).toEqual(['secret 2', row('/1')]);
    press('End');
    expect(shows('hidden')).toBe('secret 3');
    focus(row('/0'));
    expect(shows('hidden')).toBe('secret 1');
  });

  it('11: a click and Enter do what they do without it', async () => {
    const { refresh } = await mount({ ...LIST, on: { click: [{ type: 'copy', value: '/title' }] } }, items(1, 2));
    focus(row('/0'));
    showFields();
    fireEvent.click(row('/1'));
    expect([written, shows('hidden')]).toEqual([['Item 2'], 'secret 2']);
    press('Enter', {}, row('/1'));
    expect([written, shows('hidden')]).toEqual([['Item 2', 'Item 2'], 'secret 2']);
    await refresh(items(3));
    focus(row('/0'));
    expect(shows('hidden')).toBe('secret 2');
    fireEvent.click(row('/0'));
    expect([written.at(-1), shows('hidden')]).toEqual(['Item 3', 'secret 3']);
  });

  it('another record starts at its top with nothing opened', async () => {
    const long = (id: number) => ({ key: `k${id}`, title: 'x', text: 'a'.repeat(3_000) });
    await mount(LIST, [long(1), long(2)]);
    focus(row('/0'));
    showFields();
    fireEvent.click(button('Show all (3 KB)'));
    sheet()!.querySelector('.record-sheet-body')!.scrollTop = 50;
    press('ArrowDown');
    expect([sheet()!.querySelector('.record-sheet-body')!.scrollTop, button('Show all (3 KB)').textContent]).toEqual([0, 'Show all (3 KB)']);
  });
});

describe('13: Escape', () => {
  it('closes the sheet and does nothing else, from the row, the sheet and nowhere', async () => {
    await mount(LIST, items(1, 2));
    const heard = vi.fn();
    row('/0').addEventListener('keydown', heard);
    focus(row('/0'));
    showFields();
    heard.mockClear();
    expect([press('Escape'), sheet(), heard.mock.calls.length]).toEqual([false, null, 0]);
    press('Escape');
    expect(heard).toHaveBeenCalledTimes(1);

    showFields();
    focus(button('Copy as JSON'));
    press('Escape');
    expect([sheet(), document.activeElement]).toEqual([null, row('/0')]);

    showFields();
    act(() => row('/0').blur());
    press('Escape', { isComposing: true }, document.body);
    expect(sheet()).not.toBeNull();
    press('Escape', {}, document.body);
    expect(sheet()).toBeNull();
  });

  it('elsewhere in the window, and under a dialog, is not the sheet’s', async () => {
    await mount(LIST, items(1, 2));
    focus(row('/0'));
    showFields();
    expect(press('Escape', {}, screen.getByLabelText('Elsewhere'))).toBe(true);
    const dialog = document.body.appendChild(document.createElement('div'));
    dialog.setAttribute('role', 'dialog');
    expect(press('Escape', {}, document.body)).toBe(true);
    dialog.remove();
    expect(sheet()).not.toBeNull();
  });

  it('Close and Cmd+I inside the sheet give the focus back, to a line of a diff as well', async () => {
    await mount(DIFFS, [file(0), file(1)], { type: 'combine/diff@1' });
    focus(foldButton(1));
    showFields();
    focus(button('Close'));
    fireEvent.click(button('Close'));
    expect([sheet(), document.activeElement]).toEqual([null, foldButton(1)]);
    showFields();
    focus(button('Close'));
    showFields();
    expect([sheet(), document.activeElement]).toEqual([null, foldButton(1)]);
  });
});

describe('14: newer records', () => {
  it.each([['paged', true], ['unpaged', false]])('%s: the record is found, gone and back', async (_name, paging) => {
    // Paged, the panel's key is a field nothing else would go by.
    const items = (...ids: number[]) => ids.map((id): JsonObject => ({ [paging ? 'id' : 'key']: `k${id}`, title: 'x', hidden: `secret ${id}` }));
    const { refresh } = await mount(LIST, items(1, 2, 3), { paging });
    focus(row('/1'));
    showFields();
    const body = sheet()!.querySelector('.record-sheet-body')!;
    body.scrollTop = 30;
    // It moved and changed.
    await refresh([...items(4, 5), { ...items(2)[0]!, hidden: 'new' }]);
    expect([shows('hidden'), sheet()!.querySelector('.record-sheet-body') === body, body.scrollTop]).toEqual(['new', true, 30]);
    await refresh(items(4, 5));
    expect([shows('hidden'), within(sheet()!).getByRole('status').textContent]).toEqual(['new', 'This record is no longer in the panel.']);
    await refresh(items(4, 2));
    expect([shows('hidden'), within(sheet()!).queryByRole('status')]).toEqual(['secret 2', null]);
    await refresh(items(4, 5));
    // Also a click on the row in its place.
    fireEvent.click(row('/1'));
    expect([shows('hidden'), within(sheet()!).queryByRole('status')]).toEqual(['secret 5', null]);
  });

  it('without anything of its own to tell it by, only an equal record in the same place is the same', async () => {
    const plain = (...titles: string[]) => titles.map((title) => ({ title }));
    const { refresh } = await mount(LIST, plain('a', 'b'));
    focus(row('/1'));
    showFields();
    await refresh(plain('c', 'b'));
    expect(within(sheet()!).queryByRole('status')).toBeNull();
    await refresh(plain('b', 'c'));
    expect(within(sheet()!).queryByRole('status')).not.toBeNull();
  });

  it('two records of one path are told by their place', async () => {
    const { refresh } = await mount(LIST, [{ path: 'a', title: '1' }, { path: 'a', title: '2' }]);
    focus(row('/1'));
    showFields();
    await refresh([{ path: 'a', title: '3' }, { path: 'a', title: '2' }]);
    expect([shows('title'), within(sheet()!).queryByRole('status')]).toEqual(['2', null]);
  });

  it('what was opened stays open, and the focus stays in the sheet', async () => {
    const record = (n: number) => ({ key: 'k', title: 'x', text: `${n}${'a'.repeat(3_000)}` });
    const { refresh } = await mount(LIST, [record(1)]);
    focus(row('/0'));
    showFields();
    fireEvent.click(button('Show all (3 KB)'));
    focus(button('Show less'));
    await refresh([record(2)]);
    expect([shows('text')!.startsWith('2aa'), document.activeElement]).toEqual([true, button('Show less')]);
  });

  it('15: nothing that comes opens it or moves the focus', async () => {
    const { refresh } = await mount(LIST, items(1, 2));
    focus(screen.getByLabelText('Elsewhere'));
    await refresh(items(1, 3));
    expect([sheet(), document.activeElement]).toEqual([null, screen.getByLabelText('Elsewhere')]);
    act(() => showActiveRecord(section()));
    await refresh(items(3));
    expect(document.activeElement).toBe(screen.getByLabelText('Elsewhere'));
  });
});

describe('16: where it is', () => {
  /** The panel's box; the row with the focus is at `line`. */
  let at: { width: number; line: number; height: number };
  const place = (width: number, line: number, height = 28) => { at = { width, line, height }; };
  beforeEach(() => {
    const rect = vi.mocked(HTMLElement.prototype.getBoundingClientRect).getMockImplementation()!;
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
      if (this.matches('.data-panel')) return new DOMRect(0, 100, at.width, 400);
      if (this.matches('.data-panel-content')) return new DOMRect(0, 130, at.width, 370);
      return this.matches('[data-view-at]') ? new DOMRect(0, at.line, at.width, at.height) : rect.call(this);
    });
    place(700, 140);
  });
  const layer = () => document.querySelector<HTMLElement>('.record-sheet-layer')!;

  it('right from 640 px, else below or above the row, under the panel’s own lines', async () => {
    await mount(LIST, items(1, 2));
    const seen = (width: number, line: number) => {
      place(width, line);
      focus(row('/0'));
      showFields();
      expect(layer().style.getPropertyValue('--sheet-room')).toBe('370px');
      const at = [layer().dataset.placed];
      showFields();
      return at;
    };
    expect([seen(640, 400), seen(639, 140), seen(639, 400), seen(639, 299), seen(639, 303)].map(([at]) => at)).toEqual(
      ['right', 'bottom', 'top', 'bottom', 'top'],
    );
  });

  it('covers the smaller part of a tall row, and not the first line of a very tall one', async () => {
    await mount(LIST, items(1, 2));
    // The middle of the content is at 315.
    for (const [line, height, placed] of [[260, 96, 'bottom'], [280, 96, 'top'], [240, 300, 'bottom']] as const) {
      place(500, line, height);
      focus(row('/0'));
      showFields();
      expect(layer().dataset.placed).toBe(placed);
      showFields();
    }
  });

  it('leaves the active row in sight, asked for by the palette with the focus beside the rows', async () => {
    await mount(TABLE, items(1, 2));
    focus(row('/0'));
    focus(section().querySelector('input')!);
    for (const [line, placed] of [[420, 'top'], [140, 'bottom']] as const) {
      place(500, line);
      act(() => { showActiveRecord(section()); });
      expect([shows('hidden'), layer().dataset.placed]).toEqual(['secret 1', placed]);
      press('Escape', {}, sheet()!);
    }
  });

  it('moves out of the way of the next row, and with the panel’s width', async () => {
    await mount(LIST, items(1, 2));
    place(400, 140);
    focus(row('/0'));
    showFields();
    expect(layer().dataset.placed).toBe('bottom');
    place(400, 420);
    press('ArrowDown');
    expect(layer().dataset.placed).toBe('top');
    place(900, 420);
    settle(sized);
    expect(layer().dataset.placed).toBe('right');
  });

  it('comes right after the panel, so Tab goes from the content into it', async () => {
    await mount(LIST, items(1, 2));
    focus(row('/0'));
    showFields();
    expect([section().nextElementSibling, within(section()).queryByTestId('record-sheet')]).toEqual([layer(), null]);
    expect(sheet()!.querySelector<HTMLElement>('.record-sheet-body')!.tabIndex).toBe(0);
  });
});

describe('17, 18: the panel', () => {
  it.each([
    ['shows another type', async ({ refresh }: Awaited<ReturnType<typeof mount>>) => refresh(items(1), 'acme/other@1')],
    ['is gone', async ({ props }: Awaited<ReturnType<typeof mount>>) => props({ entry: { kind: 'missing' } })],
  ])('%s: the sheet closes and the focus isn’t lost', async (_name, change) => {
    const panel = await mount(LIST, items(1, 2));
    focus(row('/0'));
    showFields();
    focus(button('Close'));
    await change(panel);
    expect([sheet(), section().contains(document.activeElement)]).toEqual([null, true]);
    await panel.refresh(items(1, 2));
    expect(sheet()).toBeNull();
  });

  it('offline it opens, copies the whole record and opens links', async () => {
    const record = { key: 'k', title: 'x', url: 'https://example.com/a', deep: { a: { b: { c: { d: 1 } } } }, long: 'a'.repeat(3_000) };
    const { props, openUrlPort } = await mount(LIST, [record]);
    props({ connected: false });
    focus(row('/0'));
    showFields();
    fireEvent.click(within(sheet()!).getByRole('link'));
    expect(openUrlPort.urls).toEqual(['https://example.com/a']);
    await act(async () => { fireEvent.click(button('Copy as JSON'), { detail: 1 }); });
    expect([written, within(sheet()!).getByText('Copied')]).toEqual([[JSON.stringify(record, null, 2)], expect.anything()]);
  });

  it('is asked for by the panel’s element, for the row that is active', async () => {
    await mount(LIST, items(1, 2, 3));
    focus(row('/1'));
    focus(screen.getByLabelText('Elsewhere'));
    act(() => showActiveRecord(section()));
    expect(shows('hidden')).toBe('secret 2');
    act(() => showActiveRecord(null));
  });

  it('is asked for an active row that is scrolled out of sight, and says when there is none', async () => {
    for (const view of [LIST, TABLE]) {
      const panel = await mount(view, items(...Array.from({ length: 400 }, (_, at) => at)));
      focus(row('/1'));
      focus(screen.getByLabelText('Elsewhere'));
      const scroller = section().querySelector<HTMLElement>('[data-testid="view-list"], .records-scroller')!;
      scroller.scrollTop = 6_000;
      fireEvent.scroll(scroller);
      act(() => { expect(showActiveRecord(section())).toBe(true); });
      expect(shows('hidden')).toBe('secret 1');
      press('Escape', {}, sheet()!);
      if (view === TABLE) {
        fireEvent.input(section().querySelector('input')!, { target: { value: 'no such row' } });
        await waitFor(() => expect(section().querySelector('[data-view-at]')).toBeNull());
        act(() => { expect(showActiveRecord(section())).toBe(false); });
        expect(sheet()).toBeNull();
      }
      panel.unmount();
      forgetPanelView(HOST, '/work', 'p');
    }
  });

  it('lets a table’s popover go first on Escape, wherever the focus is', async () => {
    await mount(TABLE, items(1, 2));
    for (const place of [() => row('/0'), () => section(), () => null]) {
      focus(row('/0'));
      if (sheet() === null) showFields();
      fireEvent.click(within(section()).getByRole('button', { name: 'Columns' }));
      expect(section().querySelector('.records-popover')).not.toBeNull();
      act(() => (document.activeElement as HTMLElement).blur());
      if (section().querySelector('.records-popover') === null) fireEvent.click(within(section()).getByRole('button', { name: 'Columns' }));
      act(() => (document.activeElement as HTMLElement).blur());
      press('Escape', {}, place() ?? document.body);
      expect([section().querySelector('.records-popover'), sheet() === null]).toEqual([null, false]);
    }
    press('Escape', {}, document.body);
    expect(sheet()).toBeNull();
  });

  it('is asked for the outer row’s record, though a list inside another row has an active row too', async () => {
    const comments = [{ body: 'a' }];
    await mount({ node: 'list', item: { node: 'stack', children: [TEXT, { node: 'list', items: '/comments', item: { node: 'text', value: '/body' } }] } },
      items(1, 2).map((item) => ({ ...item, comments })));
    focus(row('/1'));
    act(() => showActiveRecord(section()));
    expect(shows('hidden')).toBe('secret 2');
  });
});
