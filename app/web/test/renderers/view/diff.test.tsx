import { act, createEvent, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { KindDraw } from '../../../src/panels/dataPanelMachine';
import { KindResultView } from '../../../src/panels/KindResultView';
import { View } from '../../../src/renderers/view/View';
import type { ViewInteraction } from '../../../src/renderers/view/viewInteraction';
import { KIND_HASH, pageContent } from '../../fixtures/paging';

const DIFF = { node: 'diff', patch: '/patch', truncated: '/truncated' };
const LONG_LINE = 'x'.repeat(8_192) + ' end of long line';
const FALLBACK = '<b title="none">No files.</b>';
const withEmpty = { ...DIFF, empty: { node: 'empty', text: FALLBACK } };
const diffHost = '.combine-view__diff-node';
const diffBody = '.combine-view__diff';
const list = { node: 'list', item: DIFF };

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function show(view: unknown, records: readonly unknown[], interaction?: ViewInteraction) {
  return <View view={view} records={records} nowMs={0} zone={0} interaction={interaction} />;
}

function patchPages(leading: string[] = []): string {
  return [
    ...leading,
    '@@ -1,200 +1,200 @@',
    ...Array.from({ length: 200 }, (_, i) => ` context ${i + 1}`),
    LONG_LINE,
    ...Array.from({ length: 199 }, (_, i) => `literal ${i + 1}`),
    'last line',
  ].join('\n');
}

function lines(root: Element): (string | null)[][] {
  return [...root.querySelectorAll('.combine-view__diff-row')].map(
    (row) => [...row.children].map((cell) => cell.textContent),
  );
}

function pageStatus(): string | null {
  return screen.getByRole('status').textContent;
}

it('D1: draws literal file titles, patch lines and empty fallback using only the fixed DOM', () => {
  const title = '<a href="https://example.test/path" id="file">file</a>';
  const metadata = 'diff --git a/file b/<img src="https://example.test/icon">';
  const header = '@@ -4,5 +9,5 @@ <i onclick="label">header</i>';
  const deletion = '-<input value="old">';
  const addition = '+  https://example.test/new  \t';
  const context = [' <b>one</b>', ' href="two"', ' # three', ' **four**'];
  const malformed = '@@ not a hunk <object>';
  const marker = '\\ No newline at end of file';
  const patch = [metadata, header, deletion, addition, ...context, malformed, marker,
    ...Array<string>(191).fill('more')].join('\r\n');
  const view = { node: 'list', item: { node: 'section', title: '/path', collapsible: false, children: [DIFF] } };
  const { container, rerender } = render(show(view, [{ path: title, patch, truncated: true }]));
  expect(screen.getByRole('heading').textContent).toBe(title);
  const outer = container.querySelector(diffHost)!;
  expect(outer.localName).toBe('div');
  expect(outer.getAttributeNames()).toEqual(['class']);
  const body = outer.querySelector(diffBody)!;
  expect(outer.children).toHaveLength(1);
  expect(lines(body).slice(0, 10)).toEqual([
    ['', '', metadata], ['', '', header], ['4', '', deletion], ['', '9', addition],
    ...context.map((text, i) => [String(5 + i), String(10 + i), text]),
    ['', '', malformed], ['', '', marker],
  ]);
  expect([...body.querySelector('.combine-view__diff-headings')!.children].map((el) => el.textContent))
    .toEqual(['Old', 'New', 'Patch']);
  expect(body.querySelector('.combine-view__diff-truncated')?.textContent).toBe('Patch truncated');
  expect(container.querySelector('a,img,input,i,b,object,[href],[id],[onclick],[tabindex="1"]')).toBeNull();

  const tagByClass = new Map([
    ['diff', 'div'], ['diff-truncated', 'p'], ['diff-headings', 'div'], ['diff-heading', 'span'],
    ['diff-gutter', 'span'], ['diff-body', 'div'], ['diff-row', 'div'], ['diff-code', 'code'],
    ['diff-unchanged', 'details'], ['diff-summary', 'summary'], ['diff-pager', 'div'],
    ['diff-button', 'button'], ['diff-status', 'span'],
  ]);
  const rowKinds = ['hunk', 'context', 'addition', 'deletion', 'literal'].map((kind) => `combine-view__diff-${kind}`);
  for (const element of [body, ...body.querySelectorAll('*')]) {
    const [base, ...extra] = element.classList;
    expect(base).toMatch(/^combine-view__/);
    expect(tagByClass.get(base!.slice('combine-view__'.length))).toBe(element.localName);
    if (base === 'combine-view__diff-row') {
      expect(extra).toHaveLength(1);
      expect(rowKinds).toContain(extra[0]);
    } else {
      expect(extra).toEqual([]);
    }
    expect(element.getAttributeNames().filter((name) => name !== 'class').sort()).toEqual(
      element.localName === 'button' ? ['aria-disabled', 'type']
        : base === 'combine-view__diff-status' ? ['role'] : [],
    );
    if (element.localName === 'button') {
      expect(element.getAttribute('type')).toBe('button');
      expect(element.getAttribute('aria-disabled')).toBe(element.textContent === 'Previous' ? 'true' : 'false');
    }
  }
  expect(pageStatus()).toBe('Page 1 of 2');

  rerender(show(withEmpty, []));
  expect(container.firstElementChild?.textContent).toBe(FALLBACK);
  expect(container.querySelector('b,[title]')).toBeNull();
  expect(container.querySelector(diffHost)).toBeNull();
});

it('D2: leaves three context lines visible and uses native disclosure for a full run of four', () => {
  const short = [' one', ' two', ' three'];
  const long = [' four', ' five', ' six', ' seven  '];
  const patch = ['@@ -1,3 +7,3 @@', ...short, '@@ -10,4 +20,4 @@', ...long].join('\n');
  const { container } = render(show(DIFF, [{ patch }]));
  const body = container.querySelector('.combine-view__diff-body')!;
  expect(lines(body).slice(1, 4)).toEqual(short.map((text, i) => [String(i + 1), String(i + 7), text]));
  expect(body.querySelectorAll(':scope > .combine-view__diff-context')).toHaveLength(3);
  const summary = screen.getByText('4 unchanged lines');
  expect(summary.localName).toBe('summary');
  const details = summary.closest('details')!;
  expect(details.open).toBe(false);
  expect(details.hasAttribute('open')).toBe(false);
  act(() => summary.focus());
  expect(document.activeElement).toBe(summary);
  expect(fireEvent.keyDown(summary, { key: 'Enter' })).toBe(true);
  expect(fireEvent.keyDown(summary, { key: ' ' })).toBe(true);
  // jsdom performs the native toggle on click, not on the activation keystroke.
  expect(fireEvent.click(summary)).toBe(true);
  expect(details.open).toBe(true);
  expect(lines(details)).toEqual(long.map((text, i) => [String(i + 10), String(i + 20), text]));
  expect(body.querySelector('[aria-expanded]')).toBeNull();
});

it('D3: pages every physical line with bounded DOM and keeps the focused paging button', () => {
  const { container } = render(show(DIFF, [{ patch: patchPages(), truncated: true }]));
  const host = container.querySelector(diffBody)!;
  const next = screen.getByRole('button', { name: 'Next' });
  const previous = screen.getByRole('button', { name: 'Previous' });
  const status = screen.getByRole('status');
  const check = (label: string, count: number) => {
    expect(screen.getByRole('status')).toBe(status);
    expect(pageStatus()).toBe(label);
    expect(lines(host)).toHaveLength(count);
    expect(host.querySelectorAll('*').length + 1).toBeLessThanOrEqual(1_211);
  };
  check('Page 1 of 3', 200);
  const first = screen.getByText('199 unchanged lines');
  expect(first.closest('details')?.open).toBe(false);
  expect(lines(first.closest('details')!).at(-1)).toEqual(['199', '199', ' context 199']);
  fireEvent.click(first);
  expect(previous.getAttribute('aria-disabled')).toBe('true');
  expect(next.getAttribute('aria-disabled')).toBe('false');
  fireEvent.click(previous);
  expect(screen.getByText('199 unchanged lines')).toBe(first);
  expect(first.closest('details')?.open).toBe(true);

  act(() => next.focus());
  fireEvent.click(next);
  check('Page 2 of 3', 200);
  expect(document.activeElement).toBe(next);
  expect(screen.getByRole('button', { name: 'Previous' })).toBe(previous);
  const middle = screen.getByText('1 unchanged line').closest('details')!;
  expect(middle.open).toBe(false);
  expect(lines(middle)).toEqual([['200', '200', ' context 200']]);
  expect(lines(host)[1]).toEqual(['', '', LONG_LINE]);
  expect(previous.getAttribute('aria-disabled')).toBe('false');
  expect(next.getAttribute('aria-disabled')).toBe('false');

  fireEvent.click(next);
  check('Page 3 of 3', 2);
  expect(document.activeElement).toBe(next);
  expect(next.getAttribute('aria-disabled')).toBe('true');
  expect(lines(host)).toEqual([['', '', 'literal 199'], ['', '', 'last line']]);
  fireEvent.click(next);
  check('Page 3 of 3', 2);
  fireEvent.click(previous);
  fireEvent.click(previous);
  check('Page 1 of 3', 200);
  expect(screen.getByText('199 unchanged lines').closest('details')?.open).toBe(false);
});

it.each([
  { file: true, page: false },
  { file: false, page: true },
])('D4: KindResultView draws the file flag ($file), not the result page flag ($page)', ({ file, page }) => {
  const pageResult = pageContent('1', [{
    path: 'src/main.ts', status: 'Modified', binary: false,
    additions: 1, deletions: 0, patch: '@@ -0,0 +1 @@\n+added', truncated: file,
  }], null, page);
  const draw: KindDraw = {
    token: 1,
    kind: { hash: KIND_HASH, definition: { record: 'combine/diff@1', view: DIFF } },
    content: { ...pageResult, descriptor: { ...pageResult.descriptor, recordType: 'combine/diff@1' } },
  };
  render(
    <KindResultView draw={draw} preparing={false} visible greyed={false}
      openUrlPort={{ openUrl: vi.fn() }} onPrepared={vi.fn()} />,
  );
  expect(screen.getByText('+added').textContent).toBe('+added');
  expect(screen.queryByText('Patch truncated') !== null).toBe(file);
});

it('D4: draws an empty file with its explicit marker, but not with an omitted flag pointer or no records', () => {
  const records = [{ patch: '', binary: true, truncated: true }];
  const { container, rerender } = render(show(withEmpty, records));
  expect(screen.getByText('Patch truncated').localName).toBe('p');
  expect(screen.getByText('No patch text.').localName).toBe('p');
  expect(container.querySelector('code')).toBeNull();
  rerender(show({ node: 'diff', patch: '/patch' }, records));
  expect(screen.getByText('No patch text.')).toBeTruthy();
  expect(screen.queryByText('Patch truncated')).toBeNull();
  rerender(show(withEmpty, []));
  expect(screen.getByText(FALLBACK).className).toBe('combine-view__empty');
  expect(screen.queryByText('No patch text.')).toBeNull();
  expect(screen.queryByText('Patch truncated')).toBeNull();
});

it('D5: adopts native diff controls without selecting, and type-ahead uses only authored text', () => {
  const select = [{ type: 'select', value: '/id' }];
  const rowOn = { click: select, double_click: select, context_menu: select, key: { F2: select } };
  const actions = {
    ...rowOn,
    key: { F2: [{ type: 'copy', value: '/label' }], Enter: select, Space: select },
    appear: { do: [{ type: 'refresh' }] },
    disappear: { do: [{ type: 'refresh' }] },
  };
  const view = {
    node: 'list', on: rowOn,
    item: { node: 'stack', children: [{ ...DIFF, on: actions }, { node: 'text', value: '/label' }] },
  };
  const records = [
    { id: 1, label: 'Alpha', patch: 'first row' },
    { id: 2, label: 'Beta', patch: patchPages(['Zebra appears only in the patch']) },
  ];
  const send = vi.fn();
  const interaction = { enabled: () => true, send, selection: { pointer: '/id', held: 1, canClear: () => true } };
  const { container, unmount } = render(show(view, records, interaction));
  const [first, second] = screen.getAllByRole('listitem') as [HTMLElement, HTMLElement];
  const host = second.querySelector<HTMLElement>(diffHost)!;
  expect(host.tabIndex).toBe(0);
  expect(first.getAttribute('aria-current')).toBe('true');
  act(() => host.focus());
  fireEvent.keyDown(host, { key: 'F2' });
  expect(send.mock.calls).toEqual([[{
    kind: 'actions', trigger: { kind: 'key', key: 'F2' }, actions: [{ type: 'copy', value: 'Beta' }],
  }]]);
  send.mockClear();

  const summary = within(second).getByText('198 unchanged lines');
  const next = within(second).getByRole('button', { name: 'Next' });
  const bubbled = vi.fn();
  for (const type of ['click', 'dblclick', 'contextmenu', 'keydown']) container.addEventListener(type, bubbled);
  for (const control of [summary, next]) {
    act(() => first.focus());
    expect([first.tabIndex, second.tabIndex]).toEqual([0, -1]);
    act(() => control.focus());
    expect(document.activeElement).toBe(control);
    expect([first.tabIndex, second.tabIndex]).toEqual([-1, 0]);
    expect(first.getAttribute('aria-current')).toBe('true');
    expect(second.hasAttribute('aria-current')).toBe(false);
    expect(send).not.toHaveBeenCalled();
    expect(fireEvent.keyDown(control, { key: 'Tab' })).toBe(true);
    expect(fireEvent.keyDown(control, { key: 'Enter' })).toBe(true);
    expect(fireEvent.keyDown(control, { key: ' ' })).toBe(true);
    fireEvent.keyDown(control, { key: 'F2' });
    fireEvent.doubleClick(control);
    fireEvent.contextMenu(control);
    fireEvent.click(control);
    expect(bubbled).not.toHaveBeenCalled();
    expect(send).not.toHaveBeenCalled();
    expect(fireEvent.keyDown(control, { key: 'Escape' })).toBe(true);
    expect(bubbled).toHaveBeenCalledTimes(1);
    bubbled.mockClear();
    expect(send).not.toHaveBeenCalled();
    if (control === summary) expect(summary.closest('details')?.open).toBe(true);
    else expect(pageStatus()).toBe('Page 2 of 3');
  }

  act(() => second.focus());
  fireEvent.keyDown(second, { key: 'Escape' });
  expect(send.mock.calls).toEqual([[{ kind: 'clear_selection', trigger: { kind: 'key', key: 'Escape' } }]]);
  send.mockClear();

  fireEvent.click(within(second).getByText('Beta'));
  expect(send.mock.calls).toEqual([[{
    kind: 'actions', trigger: { kind: 'click' }, actions: [{ type: 'select', value: '/1/id' }],
  }]]);
  send.mockClear();

  act(() => first.focus());
  const type = (key: string, timeStamp: number) => {
    const event = createEvent.keyDown(first, { key });
    Object.defineProperty(event, 'timeStamp', { value: timeStamp });
    fireEvent(first, event);
  };
  // Return to page one so the patch-only candidate is mounted and visible.
  fireEvent.click(within(second).getByRole('button', { name: 'Previous' }));
  expect(within(second).getByText('Zebra appears only in the patch')).toBeTruthy();
  type('z', 100);
  expect(document.activeElement).toBe(first);
  type('b', 601);
  expect(document.activeElement).toBe(second);
  expect(send).not.toHaveBeenCalled();
  unmount();
  expect(send).not.toHaveBeenCalled();
});

function listSizes() {
  let notify!: ResizeObserverCallback;
  const observed = new Set<Element>();
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: ResizeObserverCallback) { notify = callback; }
    observe(element: Element) { observed.add(element); }
    unobserve(element: Element) { observed.delete(element); }
    disconnect() { observed.clear(); }
  });
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(500);
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(640);
  return {
    resize(row: HTMLElement, height: number) {
      expect(observed.has(row)).toBe(true);
      vi.spyOn(row, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 640, height));
      act(() => notify([], {} as ResizeObserver));
    },
  };
}

it('D6b: measures disclosure and page height, invalidates changed inputs, and keeps unchanged local state', () => {
  const sizing = listSizes();
  const original = patchPages(['first']);
  const edited = patchPages(['First']);
  expect(edited.length).toBe(original.length);
  const draw = (patch: string, truncated: boolean, other = 'following') =>
    show(list, [{ patch, truncated }, { patch: other }]);
  const { rerender } = render(draw(original, false));
  const [row, following] = screen.getAllByRole('listitem') as [HTMLElement, HTMLElement];
  const measure = (height: number) => {
    sizing.resize(row, height);
    expect(following.style.top).toBe(`${height}px`);
  };
  measure(70);
  const firstSummary = within(row).getByText('198 unchanged lines');
  fireEvent.click(firstSummary);
  expect(firstSummary.closest('details')?.open).toBe(true);
  expect(following.style.top).toBe('70px');
  measure(310);
  const next = within(row).getByRole('button', { name: 'Next' });
  fireEvent.click(next);
  expect(following.style.top).toBe('310px');
  measure(190);

  const secondSummary = within(row).getByText('2 unchanged lines');
  fireEvent.click(secondSummary);
  expect(secondSummary.closest('details')?.open).toBe(true);
  act(() => next.focus());
  rerender(draw(original, false, 'unrelated refresh'));
  expect(pageStatus()).toBe('Page 2 of 3');
  expect(within(row).getByText('2 unchanged lines')).toBe(secondSummary);
  expect(secondSummary.closest('details')?.open).toBe(true);
  expect(document.activeElement).toBe(next);
  expect(following.style.top).toBe('190px');

  // An unreadable box leaves the old height cached until the next observer delivery.
  // A changed geometry key must fall back to the estimate rather than reusing that height.
  vi.mocked(row.getBoundingClientRect).mockReturnValue(new DOMRect());
  rerender(draw(edited, false));
  expect(screen.getByText('First')).toBeTruthy();
  expect(following.style.top).toBe('28px');
  expect(pageStatus()).toBe('Page 1 of 3');
  expect(within(row).getByText('198 unchanged lines').closest('details')?.open).toBe(false);
  fireEvent.click(within(row).getByRole('button', { name: 'Next' }));
  fireEvent.click(within(row).getByText('2 unchanged lines'));
  measure(225);

  vi.mocked(row.getBoundingClientRect).mockReturnValue(new DOMRect());
  rerender(draw(edited, true));
  expect(within(row).getByText('Patch truncated')).toBeTruthy();
  expect(following.style.top).toBe('28px');
  expect(pageStatus()).toBe('Page 1 of 3');
  expect(within(row).getByText('198 unchanged lines').closest('details')?.open).toBe(false);
});

it('D6b: the mounted list recovers focus to the adopted row when refresh removes its summary', () => {
  const { rerender } = render(show(list, [{ patch: 'other row' }, { patch: patchPages() }]));
  const [first, second] = screen.getAllByRole('listitem') as [HTMLElement, HTMLElement];
  const summary = within(second).getByText('199 unchanged lines');
  act(() => first.focus());
  act(() => summary.focus());
  expect(document.activeElement).toBe(summary);
  expect([first.tabIndex, second.tabIndex]).toEqual([-1, 0]);
  rerender(show(list, [{ patch: 'other row' }, { patch: 'changed, no disclosure' }]));
  expect(summary.isConnected).toBe(false);
  expect(within(second).getByText('changed, no disclosure')).toBeTruthy();
  expect(screen.getAllByRole('listitem')[1]).toBe(second);
  expect(document.activeElement).toBe(second);
});

it('D6b: an identical keyed View remount starts back at page one with closed disclosures', () => {
  const records = [{ patch: patchPages() }];
  const draw = (token: number) => <View key={token} view={list} records={records} nowMs={0} zone={0} />;
  const { rerender } = render(draw(1));
  const first = screen.getByText('199 unchanged lines');
  fireEvent.click(first);
  fireEvent.click(screen.getByRole('button', { name: 'Next' }));
  const next = screen.getByText('1 unchanged line');
  fireEvent.click(next);
  expect(next.closest('details')?.open).toBe(true);
  expect(pageStatus()).toBe('Page 2 of 3');
  rerender(draw(2));
  expect(pageStatus()).toBe('Page 1 of 3');
  const remounted = screen.getByText('199 unchanged lines');
  expect(remounted).not.toBe(first);
  expect(remounted.closest('details')?.open).toBe(false);
});
